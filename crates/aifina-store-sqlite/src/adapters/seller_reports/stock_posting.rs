//! Link marketplace sales, losses, and buyer returns to FIFO/AVCO stock layers.
use super::*;
use crate::adapters::stock;
use crate::adapters::stock_storage::{custody, item, method, new_id, pool};
use aifina_core::{AccountId, CurrencyCode, Money, QtyMicro, StockId};
use aifina_stock::{Balance, Position, Posting, Receipt};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StockLineSpec {
    pub item_variant_id: PrefixedUlid,
    pub warehouse_id: Option<PrefixedUlid>,
    pub account_id: Option<AccountId>,
    pub custody: Option<String>,
    pub method: Option<String>,
    pub origin_consumption_id: Option<PrefixedUlid>,
}

#[derive(Default)]
pub(super) struct StockOutcome {
    pub sale_cogs_minor: i64,
    pub loss_writeoff_minor: i64,
    pub return_cost_minor: i64,
    pub root_consumptions: Vec<(StockId, QtyMicro, i64)>,
}

fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or_else(|| invalid("stock cost overflow"))
}

async fn restore_return(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    h: &Row,
    line_id: &str,
    line: &ReportLine,
    cid: &PrefixedUlid,
) -> Result<i64> {
    let (org, ret_qty) = (ctx.org_id.as_str(), line.qty_micro.0.abs());
    require(ret_qty > 0, "return quantity must be non-zero")?;
    let src = one(
        db,
        "SELECT CAST(c.take_qty_micro AS TEXT) AS tq,CAST(c.cost_minor AS TEXT) AS cost,
         l.item_id,l.item_variant_id,l.warehouse_id,l.custody,l.account_id,l.currency,l.method,l.orig_acquisition_date
         FROM inv_cost_consumption c JOIN inv_cost_lot_state l ON l.org_id=c.org_id AND l.id=c.lot_id
         WHERE c.org_id=$1 AND c.id=$2",
        bind![org, cid.as_str()],
    )
    .await?;
    let (take_qty, orig_cost): (i64, i64) = (field(&src, "tq")?, field(&src, "cost")?);
    let prior = one(
        db,
        "SELECT CAST(COALESCE(SUM(ABS(l.qty_micro)),0) AS TEXT) AS qty FROM mkt_seller_report_line l
         JOIN mkt_seller_report r ON r.org_id=l.org_id AND r.id=l.report_id
         WHERE l.org_id=$1 AND l.origin_consumption_id=$2 AND l.op_kind='RETURN' AND r.posting_status='POSTED'",
        bind![org, cid.as_str()],
    )
    .await?;
    let next_qty = add(field(&prior, "qty")?, ret_qty)?;
    if next_qty > take_qty {
        return Err(invalid(format!(
            "return exceeds original take for `{}`",
            line.fingerprint
        ))
        .with_status(422));
    }
    let cost = if next_qty == take_qty {
        let pc = one(
            db,
            "SELECT CAST(COALESCE(SUM(s.orig_cost_minor),0) AS TEXT) AS cost FROM inv_cost_lot_state s
             JOIN inv_stock_movement m ON m.org_id=s.org_id AND m.id=s.movement_id
             JOIN mkt_seller_report r ON r.org_id=m.org_id AND r.document_id=m.basis_id
             JOIN mkt_seller_report_line l ON l.org_id=r.org_id AND l.report_id=r.id
             WHERE l.org_id=$1 AND l.origin_consumption_id=$2 AND l.op_kind='RETURN' AND r.posting_status='POSTED' AND m.qty_micro>0",
            bind![org, cid.as_str()],
        ).await?;
        orig_cost
            .checked_sub(field(&pc, "cost")?)
            .ok_or_else(|| invalid("return residual underflow"))?
    } else {
        let num = i128::from(orig_cost)
            .checked_mul(i128::from(ret_qty))
            .ok_or_else(|| invalid("return overflow"))?;
        let den = i128::from(take_qty);
        i64::try_from((num + den / 2) / den).map_err(invalid)?
    };
    let (currency, item_id): (CurrencyCode, PrefixedUlid) =
        (field(&src, "currency")?, field(&src, "item_id")?);
    let pos = Position {
        org: ctx.org_id.clone(),
        item: item_id.clone(),
        variant: field(&src, "item_variant_id")?,
        warehouse: field(&src, "warehouse_id")?,
        custody: custody(&src["custody"])?,
    };
    let dst = pool(db, pos, field(&src, "account_id")?).await?;
    let locked = db.lock_item(&ctx.org_id, &item_id).await?;
    let posting = Posting {
        id: new_id("mov")?,
        basis: PrefixedUlid::parse(&h["document_id"]).map_err(invalid)?,
    };
    let balance = Balance {
        qty: QtyMicro(ret_qty),
        cost: Money::new(cost, currency).map_err(invalid)?,
        reserve: Money::zero(currency),
    };
    let receipt = Receipt {
        lot: StockId::generate(),
        posting,
        date: field(&src, "orig_acquisition_date")?,
        trace: Some(format!("BUYER_RETURN:{cid}")),
        opening_lot: None,
        balance,
    };
    let plan = locked
        .receive(&dst, method(&src["method"])?, receipt)
        .map_err(stock::problem)?;
    db.apply(&plan).await?;
    db.execute(
        "UPDATE mkt_seller_report_line SET origin_consumption_id=$3 WHERE org_id=$1 AND id=$2",
        bind![org, line_id, cid.as_str()],
    )
    .await?;
    Ok(cost)
}

pub(super) async fn post_lines(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    h: &Row,
    lines: &[(String, ReportLine)],
    specs: &BTreeMap<String, StockLineSpec>,
    transit_code: &str,
) -> Result<StockOutcome> {
    let (mut out, org) = (StockOutcome::default(), ctx.org_id.as_str());
    let doc_id = PrefixedUlid::parse(&h["document_id"]).map_err(invalid)?;
    for (line_id, line) in lines {
        if line.operation == "RETURN" {
            let explicit = specs
                .get(&line.fingerprint)
                .and_then(|s| s.origin_consumption_id.clone());
            if line.origin_line_id.is_none() && explicit.is_none() {
                return Err(invalid(format!(
                    "historical return `{}` requires confirmed origin",
                    line.fingerprint
                ))
                .with_hint("Link originLineId or originConsumptionId before posting.")
                .with_status(422));
            }
            let cid = match (explicit, &line.origin_line_id) {
                (Some(id), _) => Some(id),
                (None, Some(oid)) => db.rows("SELECT origin_consumption_id FROM mkt_seller_report_line WHERE org_id=$1 AND id=$2", bind![org, oid.as_str()])
                    .await?.first().and_then(|r| r.get("origin_consumption_id")).map(|s| PrefixedUlid::parse(s).map_err(invalid)).transpose()?,
                (None, None) => None,
            };
            if let Some(id) = cid {
                out.return_cost_minor = add(
                    out.return_cost_minor,
                    restore_return(db, ctx, h, line_id, line, &id).await?,
                )?;
            }
            continue;
        }
        let Some(spec) = specs.get(&line.fingerprint) else {
            continue;
        };
        if !matches!(line.operation.as_str(), "SALE" | "LOSS_COMPENSATION") || line.qty_micro.0 <= 0
        {
            continue;
        }
        let wh = match &spec.warehouse_id {
            Some(w) => w.clone(),
            None => PrefixedUlid::parse(
                h.get("fbo_warehouse_id")
                    .or_else(|| h.get("fbs_warehouse_id"))
                    .ok_or_else(|| {
                        invalid(format!("missing warehouse for `{}`", line.fingerprint))
                    })?,
            )
            .map_err(invalid)?,
        };
        let acc = match &spec.account_id {
            Some(a) => a.clone(),
            None => field(&one(db, "SELECT id FROM fin_account WHERE org_id=$1 AND code=$2 AND currency=$3 ORDER BY id LIMIT 1",
                bind![org, transit_code, h["currency"].as_str()]).await?, "id")?,
        };
        let item_id = item(db, &ctx.org_id, &spec.item_variant_id).await?;
        let locked = db.lock_item(&ctx.org_id, &item_id).await?;
        let pos = Position {
            org: ctx.org_id.clone(),
            item: item_id,
            variant: spec.item_variant_id.clone(),
            warehouse: wh,
            custody: custody(spec.custody.as_deref().unwrap_or("IN_TRANSIT_AGENT"))?,
        };
        let src = pool(db, pos, acc).await?;
        let posting = Posting {
            id: new_id("mov")?,
            basis: doc_id.clone(),
        };
        let plan = locked
            .issue(
                &src,
                method(spec.method.as_deref().unwrap_or("FIFO"))?,
                line.qty_micro,
                &posting,
            )
            .map_err(stock::problem)?;
        db.apply(&plan).await?;
        if let Some(row) = db.rows("SELECT id FROM inv_cost_consumption WHERE org_id=$1 AND movement_id=$2 ORDER BY id LIMIT 1",
            bind![org, posting.id.as_str()]).await?.first() {
            db.execute("UPDATE mkt_seller_report_line SET origin_consumption_id=$3 WHERE org_id=$1 AND id=$2",
                bind![org, line_id.as_str(), row["id"].as_str()]).await?;
        }
        let roots: BTreeMap<_, _> = locked
            .lots
            .iter()
            .map(|l| (l.id.clone(), l.origin.root.clone()))
            .collect();
        let mut cost = 0i64;
        for c in &plan.consumptions {
            cost = add(cost, c.released.cost.minor)?;
            if line.operation == "SALE"
                && let Some(root) = roots.get(&c.lot)
            {
                out.root_consumptions
                    .push((root.clone(), c.released.qty, c.released.cost.minor));
            }
        }
        if line.operation == "SALE" {
            out.sale_cogs_minor = add(out.sale_cogs_minor, cost)?;
        } else {
            out.loss_writeoff_minor = add(out.loss_writeoff_minor, cost)?;
        }
    }
    Ok(out)
}
