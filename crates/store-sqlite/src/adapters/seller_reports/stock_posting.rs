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
    restored: &mut BTreeMap<String, (i64, i64)>,
) -> Result<i64> {
    let (org, ret_qty) = (
        ctx.org_id.as_str(),
        line.qty_micro
            .0
            .checked_abs()
            .ok_or_else(|| invalid("return quantity overflow").with_status(422))?,
    );
    require(ret_qty > 0, "return quantity must be non-zero")?;
    let src = one(
        db,
        "SELECT CAST(c.take_qty_micro AS TEXT) AS tq,CAST(c.cost_minor AS TEXT) AS cost,
         l.item_id,l.item_variant_id,l.warehouse_id,l.custody,l.account_id,l.currency,l.method,l.orig_acquisition_date,
         sale.id AS sale_id,sale.economic_facts_jcs
         FROM inv_cost_consumption c JOIN inv_cost_lot_state l ON l.org_id=c.org_id AND l.id=c.lot_id
         JOIN mkt_seller_report_line sale ON sale.org_id=c.org_id AND sale.origin_consumption_id=c.id AND sale.op_kind='SALE'
         JOIN mkt_seller_report r ON r.org_id=sale.org_id AND r.id=sale.report_id AND r.posting_status='POSTED'
         JOIN mkt_seller_report pending ON pending.org_id=r.org_id AND pending.seller_cabinet_id=r.seller_cabinet_id
         WHERE c.org_id=$1 AND c.id=$2 AND pending.id=$3 AND pending.currency=r.currency AND l.currency=r.currency",
        bind![org, cid.as_str(),h["id"].as_str()],
    )
    .await?;
    let (take_qty, orig_cost): (i64, i64) = (field(&src, "tq")?, field(&src, "cost")?);
    let sale: ReportLine = serde_json::from_str(&src["economic_facts_jcs"]).map_err(invalid)?;
    if line
        .origin_line_id
        .as_ref()
        .is_some_and(|id| id.as_str() != src["sale_id"])
        || line.sale_economic_date != sale.economic_date
        || line.vat_rate_code != sale.vat_rate_code
        || line.buyer_segment != sale.buyer_segment
        || (sale.tax_regime_at_sale.is_some() && sale.tax_regime_at_sale != line.tax_regime_at_sale)
    {
        return Err(invalid("return conflicts with original sale").with_status(422));
    }
    let trace = format!("BUYER_RETURN:{cid}");
    // One receipt per restoration. Joining all sibling lines by document multiplies the cost.
    let totals = match restored.entry(cid.to_string()) {
        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
        std::collections::btree_map::Entry::Vacant(e) => {
            let prior=one(db,"SELECT CAST(COALESCE(SUM(s.orig_qty_micro),0) AS TEXT) AS qty,
            CAST(COALESCE(SUM(s.orig_cost_minor),0) AS TEXT) AS cost
            FROM inv_cost_lot_state s JOIN inv_stock_movement m ON m.org_id=s.org_id AND m.id=s.movement_id
            WHERE s.org_id=$1 AND s.trace_ref=$2 AND m.qty_micro>0 AND EXISTS (
              SELECT 1 FROM mkt_seller_report r WHERE r.org_id=m.org_id AND r.document_id=m.basis_id AND r.posting_status='POSTED')",
            bind![org,trace.as_str()]).await?;
            e.insert((field(&prior, "qty")?, field(&prior, "cost")?))
        }
    };
    let next_qty = add(totals.0, ret_qty)?;
    if next_qty > take_qty {
        return Err(invalid(format!(
            "return exceeds original take for `{}`",
            line.fingerprint
        ))
        .with_status(422));
    }
    let remaining = orig_cost
        .checked_sub(totals.1)
        .filter(|v| *v >= 0)
        .ok_or_else(|| invalid("invalid restored cost"))?;
    let cost = if next_qty == take_qty {
        remaining
    } else {
        let share = aifina_core::div_rounded(
            i128::from(orig_cost) * i128::from(ret_qty),
            i128::from(take_qty),
            aifina_core::RoundingMode::HalfUp,
        )
        .map_err(invalid)?;
        i64::try_from(share).map_err(invalid)?.min(remaining)
    };
    *totals = (next_qty, add(totals.1, cost)?);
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
        trace: Some(trace),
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
    if lines.iter().any(|(_, line)| line.operation == "RETURN") {
        db.lock(org, "inventory.stock").await?;
    }
    let mut restored = BTreeMap::new();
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
            let id = cid.ok_or_else(|| invalid("unconfirmed return origin").with_status(422))?;
            out.return_cost_minor = add(
                out.return_cost_minor,
                restore_return(db, ctx, h, line_id, line, &id, &mut restored).await?,
            )?;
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

// Apply only movements belonging to a newly posted report. A return refers to the
// original consumption, never the freshly received layer or the current VAT rate.
pub(super) async fn recognize_lots(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    h: &Row,
    now: i64,
) -> Result<()> {
    use crate::engines::usn::Installed;
    let org = ctx.org_id.as_str();
    // A quantity within the take can still over-refund the original invoice.
    // Count the signed, persisted deltas once per fingerprint, including this report.
    let excess=db.rows("SELECT l.origin_consumption_id
        FROM mkt_seller_report_line l
        JOIN mkt_seller_report r ON r.org_id=l.org_id AND r.id=l.report_id
        JOIN tax_event e ON e.org_id=r.org_id AND e.source_doc_id=r.document_id AND e.event_status='COMMITTED'
        JOIN tax_ledger_entry t ON t.org_id=e.org_id AND t.event_id=e.id
            AND (t.metadata_json ->> 'fingerprint')=l.line_fingerprint_blake3
            AND (t.metadata_json ->> 'base_kind')=l.op_kind
        WHERE l.org_id=$1 AND l.op_kind IN ('SALE','RETURN') AND l.origin_consumption_id IN (
            SELECT origin_consumption_id FROM mkt_seller_report_line WHERE org_id=$1 AND report_id=$2 AND op_kind='RETURN')
        GROUP BY l.origin_consumption_id
        HAVING SUM(t.sign*t.base_amount_minor)<0 OR SUM(t.sign*t.tax_amount_minor)<0",
        bind![org,h["id"].as_str()]).await?;
    if !excess.is_empty() {
        return Err(invalid("return exceeds original gross or tax").with_status(422));
    }
    let moves=db.rows("SELECT s.root_lot_id AS root,s.item_variant_id,
        CAST(CASE WHEN l.op_kind='RETURN' THEN l.qty_micro ELSE c.take_qty_micro END AS TEXT) AS qty,l.op_kind
        FROM mkt_seller_report_line l
        JOIN inv_cost_consumption first_take ON first_take.org_id=l.org_id AND first_take.id=l.origin_consumption_id
        JOIN inv_cost_consumption c ON c.org_id=l.org_id AND c.movement_id=first_take.movement_id
        JOIN inv_cost_lot_state s ON s.org_id=c.org_id AND s.id=c.lot_id
        JOIN ru_usn_kudir_lot_lattice k ON k.org_id=s.org_id AND k.root_cost_lot_id=s.root_lot_id
        WHERE l.org_id=$1 AND l.report_id=$2 AND (l.op_kind='SALE' OR (l.op_kind='RETURN' AND c.id=first_take.id))",
        bind![org,h["id"].as_str()]).await?;
    if moves.is_empty() {
        return Ok(());
    }
    let event=one(db,"SELECT e.id,e.filing_unit_id,i.id AS pack_id,i.manifest_jcs,i.pack_data_jcs
        FROM tax_event e JOIN tax_filing_unit u ON u.org_id=e.org_id AND u.id=e.filing_unit_id
        JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id
        JOIN tax_pack_install i ON i.org_id=r.org_id AND i.id=r.pack_install_id AND i.tenant_id=e.tenant_id
        WHERE e.org_id=$1 AND e.tenant_id=$2 AND e.source_doc_id=$3 AND e.event_status='COMMITTED' AND e.source_doc_type='SELLER_REPORT'",
        bind![org,ctx.tenant_id.as_str(),h["document_id"].as_str()]).await?;
    let unit = event["filing_unit_id"].as_str();
    let pack = Installed::read(&event)?;
    let ccy: CurrencyCode = field(h, "currency")?;
    let date: BusinessDate = field(h, "period_end")?;
    let mut changes = BTreeMap::new();
    for row in &moves {
        let mut qty: i64 = field(row, "qty")?;
        if row["op_kind"] == "RETURN" {
            qty = qty
                .checked_abs()
                .and_then(i64::checked_neg)
                .ok_or_else(|| invalid("return overflow"))?;
        }
        let entry = changes
            .entry(row["root"].as_str())
            .or_insert((0, row["item_variant_id"].as_str()));
        require(entry.1 == row["item_variant_id"], "inconsistent lot item")?;
        entry.0 = add(entry.0, qty)?;
    }
    db.lock(org, unit).await?;
    for (root, (qty, variant)) in changes {
        db.lock(org, root).await?;
        let state = one(
            db,
            include_str!("../../engines/usn/sql/lot_state.sql"),
            bind![org, root],
        )
        .await?;
        require(
            state["filing_unit_id"] == unit
                && state["item_variant_id"] == variant
                && state["currency_code"] == h["currency"]
                && state["expense_category"] == "GOODS_RESALE",
            "incompatible seller lot",
        )?;
        let sold = add(field(&state, "sold")?, qty)?;
        let mut recognized_net: i64 = field(&state, "recognized_net")?;
        let mut recognized_vat: i64 = field(&state, "recognized_vat")?;
        let m = |k| field(&state, k).map(|v| WireMoney::new(v, ccy));
        let input = json!({"category":"GOODS_RESALE","root_cost_lot_id":root,"event_date":date,
            "is_received_in_stock":state.contains_key("received_on"),"qty_rec_micro":state["qty"],
            "sold_qty_cum_micro":QtyMicro(sold),"written_off_qty_micro":state["shortage"],
            "cost_net":m("net")?,"input_vat":m("vat")?,"paid_cum":m("paid")?,
            "recognized_net":m("recognized_net")?,"recognized_vat":m("recognized_vat")?,
            "vat_kudir_mode":state["vat_kudir_mode"]});
        let raw = pack
            .run_deltas(
                db,
                &aifina_tax_host::CountryPackHost,
                ctx,
                now,
                "RU_USN_KUDIR_LATTICE",
                json!({"rows":[input]}),
            )
            .await?;
        #[derive(Deserialize)]
        struct Delta {
            metadata: String,
        }
        #[derive(Deserialize)]
        struct Expense {
            category: String,
            root_cost_lot_id: String,
            operation_date: BusinessDate,
            expense_gr5: Money,
            recognized: Money,
        }
        for d in serde_json::from_str::<Vec<Delta>>(&raw).map_err(invalid)? {
            let expense: Expense = serde_json::from_str(&d.metadata).map_err(invalid)?;
            let target = match expense.category.as_str() {
                "GOODS_COST_PP23" => &mut recognized_net,
                "INPUT_VAT_PP8" => &mut recognized_vat,
                _ => return Err(invalid("unexpected seller expense")),
            };
            let amount = expense.expense_gr5.minor;
            require(
                expense.operation_date == date
                    && expense.root_cost_lot_id == root
                    && expense.expense_gr5.currency == ccy
                    && expense.recognized.currency == ccy
                    && add(*target, amount)? == expense.recognized.minor,
                "invalid seller expense evidence",
            )?;
            *target = expense.recognized.minor;
            db.execute("INSERT INTO ru_usn_kudir_entry(org_id,id,filing_unit_id,lot_lattice_id,tax_event_id,source_entry_id,currency_code,book_section,tax_year,quarter_no,operation_date,primary_doc_ref_text,operation_content,entry_category,income_gr4_minor,expense_gr5_minor,ytd_income_minor)
              VALUES($1,$2,$3,$4,$5,$6,$7,'SEC1_USN',$8,$9,$10,$11,'SELLER_REPORT',$12,0,$13,0)",
              bind![org,aifina_core::TaxId::generate().to_string(),unit,state["id"].as_str(),event["id"].as_str(),h["journal_entry_id"].as_str(),h["currency"].as_str(),i64::from(date.inner().year()),i64::from((date.inner().month()-1)/3+1),h["period_end"].as_str(),h["document_id"].as_str(),expense.category,amount]).await?;
        }
        let count=db.execute("UPDATE ru_usn_kudir_lot_lattice SET lattice_rev=lattice_rev+1,sold_qty_cum_micro=$4,recognized_net_cum_minor=$5,recognized_vat_cum_minor=$6 WHERE org_id=$1 AND id=$2 AND lattice_rev=$3",
            bind![org,state["id"].as_str(),field::<i64>(&state,"rev")?,sold,recognized_net,recognized_vat]).await?;
        if count != 1 {
            return Err(invalid("stale seller lot").with_status(409));
        }
    }
    Ok(())
}
