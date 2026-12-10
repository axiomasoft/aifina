//! Reconcile under the organization lock held by either command writer.
use super::{
    hitl::invalid,
    stock::{Execution, Posted, StockWriter, problem},
    stock_reconciliation_rows::{self as rows, Result},
    stock_storage::*,
};
use aifina_config_trade::{TradePolicy, stocktake::*, unbilled::*};
use aifina_core::*;
use aifina_stock::{
    shortage::{ShortCover, ShortPosition},
    *,
};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Effects {
    pub short: Option<ShortPosition>,
    covers: Vec<ShortCover>,
    pub pool: Option<Pool>,
}
impl Effects {
    pub(super) async fn receive(
        &mut self,
        db: &mut impl TaxStorePort,
        locked: &LockedItem,
        p: &Pool,
        m: Method,
        receipt: Receipt,
    ) -> Result<PostingPlan> {
        let open = rows::shorts(db, p).await?;
        let (plan, covers) = locked
            .receive_covering(p, m, receipt, &open)
            .map_err(problem)?;
        self.covers = covers;
        self.pool = Some(p.clone());
        Ok(plan)
    }
    pub(super) async fn persist(
        self,
        db: &mut impl StockWriter,
        run: &Execution<'_>,
        plan: &PostingPlan,
        policy: &TradePolicy,
        key: &str,
    ) -> Result<i64> {
        let Some(p) = self.pool else { return Ok(0) };
        let org = run.ctx.org_id.as_str();
        let movement = &plan.movements[0];
        let basis = movement.basis.as_str();
        let mut excluded = 0;
        let order = key == "inventory.receive"
            && policy.order_based
            && plan.created[0].origin.opening_lot.is_none();
        let sale =
            key == "inventory.issue" && (policy.order_based || policy.short_unit_cost.is_some());
        if order || sale || !self.covers.is_empty() {
            let doc = rows::ground(db, &run.ctx.org_id, &movement.basis).await?;
            if doc.currency != p.currency {
                return Err(invalid("document currency differs from pool"));
            }
            let code = rows::account(db, &p).await?;
            let stock = (code.as_str(), INVENTORY);
            if order {
                let lot = &plan.created[0];
                let amount = lot.origin.initial.cost;
                let ordered=one(db,"SELECT CAST(amount_minor AS TEXT) AS net FROM doc_line WHERE org_id=$1 AND document_id=$2 AND product_ref=$3 AND CAST(qty_scaled11 AS TEXT)=$4",vec![org.into(),basis.into(),p.position.variant.as_str().into(),(i128::from(movement.qty.0)*100000).to_string().into()]).await?;
                if field::<i64>(&ordered, "net")? != amount.minor {
                    return Err(invalid("receipt differs from order line"));
                }
                doc.post(db, run, [stock, UNBILLED], amount, doc.date, "receipt")
                    .await?;
                db.execute("INSERT INTO inv_unbilled_receipt_link(org_id,id,order_id,cost_lot_id,account_id,currency,provisional_minor) VALUES($1,$2,$3,$4,$5,$6,$7)",vec![org.into(),new_id("lnk")?.as_str().into(),basis.into(),lot.id.as_str().into(),p.account.as_str().into(),p.currency.as_str().into(),amount.minor.into()]).await?;
            }
            if sale {
                let provision = self
                    .short
                    .as_ref()
                    .map_or(Money::zero(p.currency), |s| s.provisional);
                let amount = released(plan, provision)?;
                doc.post(db, run, [SOLD, stock], amount, doc.date, "sale")
                    .await?;
            }
            if let Some(s) = self.short {
                excluded = s.qty.0;
                db.execute("INSERT INTO inv_short_position(org_id,item_id,item_variant_id,warehouse_id,custody,id,account_id,currency,basis_id,sale_economic_date,open_qty_micro,open_provisional_minor,status)
                    SELECT org_id,item_id,item_variant_id,warehouse_id,custody,$3,$4,$5,basis_id,$6,$7,$8,'OPEN' FROM inv_stock_movement WHERE org_id=$1 AND id=$2",
                    vec![org.into(),movement.id.as_str().into(),s.id.as_str().into(),p.account.as_str().into(),p.currency.as_str().into(),doc.date.to_string().into(),s.qty.0.into(),s.provisional.minor.into()]).await?;
            }
            for c in self.covers {
                let s = c.remaining;
                excluded = excluded
                    .checked_sub(c.actual.qty.0)
                    .ok_or_else(|| invalid("cover overflow"))?;
                let entry = doc
                    .post(
                        db,
                        run,
                        [SOLD, stock],
                        c.delta,
                        s.sale_economic_date,
                        s.id.as_str(),
                    )
                    .await?;
                db.execute("UPDATE inv_short_position SET open_qty_micro=$3,open_provisional_minor=$4,status=CASE WHEN $3=0 THEN 'COVERED' ELSE 'OPEN' END WHERE org_id=$1 AND id=$2",vec![org.into(),s.id.as_str().into(),s.qty.0.into(),s.provisional.minor.into()]).await?;
                db.execute("INSERT INTO inv_short_position_cover(org_id,item_id,item_variant_id,warehouse_id,custody,id,account_id,currency,short_position_id,cost_lot_id,root_lot_id,qty_micro,actual_minor,released_minor,delta_minor,posting_entry_id)
                    SELECT org_id,item_id,item_variant_id,warehouse_id,custody,$3,account_id,currency,id,$4,$5,$6,$7,$8,$9,NULLIF($10,'') FROM inv_short_position WHERE org_id=$1 AND id=$2",
                    vec![org.into(),s.id.as_str().into(),new_id("cov")?.as_str().into(),c.lot.as_str().into(),c.root.as_str().into(),c.actual.qty.0.into(),c.actual.cost.minor.into(),c.released.minor.into(),c.delta.minor.into(),entry.as_ref().map_or("",JournalEntryId::as_str).into()]).await?;
                db.execute(
                    COVER_EXPENSE,
                    vec![
                        org.into(),
                        c.root.as_str().into(),
                        new_id("tax")?.as_str().into(),
                        run.ctx.tenant_id.as_str().into(),
                        doc.date.to_string().into(),
                        run.now.into(),
                    ],
                )
                .await?;
            }
        }
        Ok(excluded)
    }
}

fn released(plan: &PostingPlan, base: Money) -> Result<Money> {
    plan.consumptions
        .iter()
        .try_fold(base, |a, c| a.checked_add(c.released.cost))
        .map_err(invalid)
}
pub(super) fn conflict(detail: &str) -> ProblemDetails {
    invalid(detail).with_status(409)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Open {
    item_variant_id: PrefixedUlid,
    warehouse_id: PrefixedUlid,
    custody: String,
    commission: Mandate,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Count {
    stocktake_id: PrefixedUlid,
    raw_qty_micro: Option<QtyMicro>,
}
fn parse<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(invalid)
}
const SNAPSHOT:&str="SELECT t.status,CAST(t.commission_members AS TEXT) AS mandate,CAST(t.snapshot_seq AS TEXT) AS snapshot,
    l.item_id,l.warehouse_id,l.item_variant_id,l.custody,CAST(l.book_qty_micro AS TEXT) AS book,CAST(l.raw_qty_micro AS TEXT) AS raw,
    CAST(l.adjusted_qty_micro AS TEXT) AS adjusted,CAST(l.variance_qty_micro AS TEXT) AS variance,m.user_id AS recorder
    FROM inv_stocktake t JOIN inv_stocktake_line l ON l.org_id=t.org_id AND l.stocktake_id=t.id LEFT JOIN core_membership m ON m.org_id=l.org_id AND m.id=l.recorder_membership_id WHERE t.org_id=$1 AND t.id=$2";
async fn open(db: &mut impl StockWriter, run: &Execution<'_>, input: Open) -> Result<Posted> {
    let org = &run.ctx.org_id;
    let item = item(db, org, &input.item_variant_id).await?;
    let p = Position {
        org: org.clone(),
        item,
        variant: input.item_variant_id,
        warehouse: input.warehouse_id,
        custody: custody(&input.custody)?,
    };
    pool(db, p.clone(), input.commission.account_id.clone()).await?;
    method(&input.commission.method)?;
    let quorum = i64::try_from(input.commission.members.len()).map_err(invalid)?;
    if quorum == 0 {
        return Err(invalid("empty stocktake commission"));
    }
    let member_sql = "SELECT id FROM core_membership WHERE org_id=$1 AND id=$2";
    for member in &input.commission.members {
        let ids = [org.as_str(), member.as_str()];
        one(db, member_sql, ids.map(Into::into).into()).await?;
    }
    let id = new_id("stk")?;
    let seq = rows::high(db, org).await?;
    db.execute("INSERT INTO inv_stocktake(org_id,id,snapshot_seq,commission_members,quorum,status) VALUES($1,$2,$3,$4,$5,'OPEN')",vec![org.as_str().into(),id.as_str().into(),seq.into(),canonicalize_jcs_string(&input.commission).map_err(invalid)?.into(),quorum.into()]).await?;
    let mut args = dimensions(&p);
    args.push(id.as_str().into());
    db.execute("INSERT INTO inv_stocktake_line(org_id,item_id,item_variant_id,warehouse_id,custody,stocktake_id,id,book_qty_micro)
        SELECT $1,$2,$3,$4,$5,$6,$6,COALESCE(SUM(qty_micro),0) FROM inv_stock_movement WHERE org_id=$1 AND item_id=$2 AND item_variant_id=$3 AND warehouse_id=$4 AND custody=$5",args).await?;
    Posted::receipt(id)
}
async fn audit(
    db: &mut impl TaxStorePort,
    run: &Execution<'_>,
    id: &PrefixedUlid,
    action: &str,
    reason: &str,
) -> Result<()> {
    let ctx = run.ctx;
    db.execute("INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,correlation_id) VALUES($1,$2,$3,'HUMAN',$4,$5,'stocktake',$6,$7,$8)",vec![ctx.org_id.as_str().into(),new_id("aud")?.as_str().into(),run.now.into(),ctx.actor_id.as_str().into(),action.into(),id.as_str().into(),reason.into(),ctx.correlation_id.as_str().into()]).await?;
    Ok(())
}
pub(super) async fn command(
    db: &mut impl StockWriter,
    run: &Execution<'_>,
    key: &str,
    raw: &str,
) -> Result<Posted> {
    if matches!(key, "inventory.adjust_cost" | "inventory.match_invoice") {
        return rows::adjustment(db, run, key, parse(raw)?).await;
    }
    if key == "inventory.stocktake.open" {
        return open(db, run, parse(raw)?).await;
    }
    let Count {
        stocktake_id: id,
        raw_qty_micro: count,
    } = parse(raw)?;
    if (key == RECORD) != count.is_some() {
        return Err(invalid("count fields differ from command"));
    }
    let ctx = run.ctx;
    if ctx.actor_kind != ActorKind::Human {
        return Err(invalid("human commission required").with_status(403));
    }
    let org = ctx.org_id.as_str();
    let r = one(db, SNAPSHOT, vec![org.into(), id.as_str().into()]).await?;
    if r["status"] != "OPEN" {
        return Err(conflict("stocktake already closed"));
    }
    let mandate: Mandate = parse(&r["mandate"])?;
    let member_sql = "SELECT id FROM core_membership WHERE org_id=$1 AND user_id=$2";
    let ids = [org, ctx.actor_id.as_str()];
    let actor = one(db, member_sql, ids.map(Into::into).into())
        .await
        .map_err(|_| invalid("membership required").with_status(403))?;
    let membership: PrefixedUlid = field(&actor, "id")?;
    let p = Position {
        org: ctx.org_id.clone(),
        item: field(&r, "item_id")?,
        variant: field(&r, "item_variant_id")?,
        warehouse: field(&r, "warehouse_id")?,
        custody: custody(&r["custody"])?,
    };
    if let Some(raw) = count {
        if !mandate.members.contains(&membership) {
            return Err(invalid("actor outside commission").with_status(403));
        }
        if r.contains_key("raw") {
            if field::<i64>(&r, "raw")? != raw.0 {
                return Err(conflict("count already recorded"));
            }
        } else {
            let seq = rows::high(db, &ctx.org_id).await?;
            let snapshot: i64 = field(&r, "snapshot")?;
            let mut params = dimensions(&p);
            params.extend([snapshot.into(), seq.into()]);
            let movements=db.rows("SELECT m.id,m.basis_id,CAST(m.qty_micro AS TEXT) AS qty,CAST(s.seq AS TEXT) AS seq FROM inv_movement_sequence s JOIN inv_stock_movement m ON m.org_id=s.org_id AND m.id=s.movement_id WHERE m.org_id=$1 AND m.item_id=$2 AND m.item_variant_id=$3 AND m.warehouse_id=$4 AND m.custody=$5 AND s.seq>$6 AND s.seq<=$7",params).await?.iter().map(|m|Ok((field(m,"seq")?,Movement{id:field(m,"id")?,basis:field(m,"basis_id")?,qty:QtyMicro(field(m,"qty")?),position:p.clone()}))).collect::<Result<Vec<_>>>()?;
            let variance = aifina_stock::stocktake::reconcile(
                &p,
                snapshot,
                seq,
                raw,
                QtyMicro(field(&r, "book")?),
                movements.iter().map(|(s, m)| (*s, m)),
            )
            .map_err(problem)?;
            db.execute("UPDATE inv_stocktake_line SET scan_seq=$3,raw_qty_micro=$4,adjusted_qty_micro=$5,variance_qty_micro=$6,recorder_membership_id=$7 WHERE org_id=$1 AND stocktake_id=$2",vec![org.into(),id.as_str().into(),seq.into(),raw.0.into(),variance.adjusted.0.into(),variance.variance.0.into(),membership.as_str().into()]).await?;
        }
        audit(db, run, &id, RECORD, membership.as_str()).await?;
        return Posted::receipt(id);
    }
    let recorder = field(&r, "recorder").map_err(|_| conflict("count missing"))?;
    let mode = rows::settings(db, &ctx.org_id).await?.governance;
    if let Some(record) = approval(ctx, &id, recorder, mode, run.now)? {
        audit(db, run, &id, &record.action, &record.reason).await?;
    }
    let attested=db.rows("SELECT DISTINCT reason FROM sys_audit_record WHERE org_id=$1 AND object_id=$2 AND object_type='stocktake' AND action=$3",vec![org.into(),id.as_str().into(),RECORD.into()]).await?;
    if attested.len() != mandate.members.len() {
        return Err(conflict("commission quorum incomplete"));
    }
    let variance: i64 = field(&r, "variance")?;
    if variance > 0 {
        return Err(invalid("surplus requires a receipt"));
    }
    let mut receipt = Posted::receipt(id.clone())?;
    let mut entry = None;
    if variance < 0 {
        let locked = db.lock_item(&ctx.org_id, &p.item).await?;
        let pool = pool(db, p, mandate.account_id).await?;
        let movement = Posting {
            id: new_id("mov")?,
            basis: id.clone(),
        };
        let take = QtyMicro(
            variance
                .checked_neg()
                .ok_or_else(|| invalid("variance overflow"))?,
        );
        let plan = locked
            .issue(&pool, method(&mandate.method)?, take, &movement)
            .map_err(problem)?;
        let amount = released(&plan, Money::zero(pool.currency))?;
        let code = rows::account(db, &pool).await?;
        let date = BusinessDate::from_utc_ms(run.now).map_err(invalid)?;
        let ground = rows::Ground {
            doc: None,
            currency: pool.currency,
            date,
            dims: Dimensions::default(),
        };
        entry = ground
            .post(
                db,
                run,
                [WRITE_OFF, (&code, INVENTORY)],
                amount,
                date,
                "writeoff",
            )
            .await?;
        db.apply(&plan).await?;
        receipt = super::stock::physical(id.clone(), plan, 0)?;
    }
    db.execute("UPDATE inv_stocktake SET status='CLOSED',approver_membership_id=$3,posting_entry_id=NULLIF($4,'') WHERE org_id=$1 AND id=$2",vec![org.into(),id.as_str().into(),membership.as_str().into(),entry.as_ref().map_or("",JournalEntryId::as_str).into()]).await?;
    Ok(receipt)
}
pub(super) async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<aifina_ports::QueryPage> {
    verify_org(db, ctx).await?;
    let id: Count = serde_json::from_value(filters.clone()).map_err(invalid)?;
    let r = one(
        db,
        SNAPSHOT,
        vec![ctx.org_id.as_str().into(), id.stocktake_id.as_str().into()],
    )
    .await?;
    Ok(aifina_ports::QueryPage {
        data: json!({"stocktakeId":id.stocktake_id,"status":r["status"],"bookQtyMicro":r["book"],"rawQtyMicro":r.get("raw"),"adjustedQtyMicro":r.get("adjusted"),"varianceQtyMicro":r.get("variance")}),
        next_cursor: None,
    })
}
