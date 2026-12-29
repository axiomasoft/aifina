//! Reconcile under the organization lock held by either command writer.
use super::{
    hitl::invalid,
    stock::{Execution, Posted, StockWriter, problem},
    stock_reconciliation_audit as sheet_audit,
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
    #[serde(default)]
    previous_stocktake_id: Option<PrefixedUlid>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReturnInput {
    stocktake_id: PrefixedUlid,
    reason: String,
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
const SNAPSHOT:&str="SELECT t.id AS stocktake_id,t.status,CAST(t.commission_members AS TEXT) AS mandate,CAST(t.snapshot_seq AS TEXT) AS snapshot,CAST(t.quorum AS TEXT) AS quorum,
    t.approver_membership_id,t.posting_entry_id,
    l.item_id,l.warehouse_id,l.item_variant_id,l.custody,l.recorder_membership_id,
    CAST(l.book_qty_micro AS TEXT) AS book,CAST(l.raw_qty_micro AS TEXT) AS raw,
    CAST(l.adjusted_qty_micro AS TEXT) AS adjusted,CAST(l.variance_qty_micro AS TEXT) AS variance,
    m.user_id AS recorder,am.user_id AS approver_user_id
    FROM inv_stocktake t JOIN inv_stocktake_line l ON l.org_id=t.org_id AND l.stocktake_id=t.id LEFT JOIN core_membership m ON m.org_id=l.org_id AND m.id=l.recorder_membership_id LEFT JOIN core_membership am ON am.org_id=t.org_id AND am.id=t.approver_membership_id WHERE t.org_id=$1 AND t.id=$2";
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
    let revision_link = if let Some(prev_id) = input.previous_stocktake_id {
        let prev = one(
            db,
            SNAPSHOT,
            vec![org.as_str().into(), prev_id.as_str().into()],
        )
        .await?;
        if prev["status"] == "CLOSED" {
            return Err(conflict("previous stocktake already closed"));
        }
        let prev_audit = sheet_audit::load_state(db, org.as_str(), prev_id.as_str()).await?;
        if prev_audit.superseded_by.is_some() {
            return Err(conflict("previous stocktake already superseded"));
        }
        let return_reason = prev_audit
            .return_reason
            .clone()
            .ok_or_else(|| conflict("previous stocktake was not returned"))?;
        let prev_mandate: Mandate = parse(&prev["mandate"])?;
        if prev["item_variant_id"] != p.variant.as_str()
            || prev["warehouse_id"] != p.warehouse.as_str()
            || prev["custody"] != input.custody
            || prev_mandate.account_id != input.commission.account_id
            || prev_mandate.method != input.commission.method
        {
            return Err(invalid(
                "revised stocktake position differs from previous version",
            ));
        }
        Some((
            prev_id,
            prev_audit.revision_or_one() + 1,
            return_reason,
            prev_audit.returned_by.unwrap_or_default(),
        ))
    } else {
        None
    };
    let id = new_id("stk")?;
    let seq = rows::high(db, org).await?;
    db.execute("INSERT INTO inv_stocktake(org_id,id,snapshot_seq,commission_members,quorum,status) VALUES($1,$2,$3,$4,$5,'OPEN')",vec![org.as_str().into(),id.as_str().into(),seq.into(),canonicalize_jcs_string(&input.commission).map_err(invalid)?.into(),quorum.into()]).await?;
    let mut args = dimensions(&p);
    args.push(id.as_str().into());
    db.execute("INSERT INTO inv_stocktake_line(org_id,item_id,item_variant_id,warehouse_id,custody,stocktake_id,id,book_qty_micro)
        SELECT $1,$2,$3,$4,$5,$6,$6,COALESCE(SUM(qty_micro),0) FROM inv_stock_movement WHERE org_id=$1 AND item_id=$2 AND item_variant_id=$3 AND warehouse_id=$4 AND custody=$5",args).await?;
    if let Some((prev_id, revision, return_reason, returned_by)) = revision_link {
        let rev_meta = json!({
            "previousStocktakeId": prev_id,
            "revision": revision,
            "returnReason": return_reason,
            "returnedBy": returned_by,
        });
        sheet_audit::audit_entry(
            db,
            run,
            &id,
            sheet_audit::REVISED_FROM,
            prev_id.as_str(),
            Some(&rev_meta),
        )
        .await?;
        let sup_meta = json!({
            "supersededByStocktakeId": id,
            "revision": revision,
        });
        sheet_audit::audit_entry(
            db,
            run,
            &prev_id,
            sheet_audit::SUPERSEDED,
            id.as_str(),
            Some(&sup_meta),
        )
        .await?;
    }
    Posted::receipt(id)
}
async fn audit(
    db: &mut impl TaxStorePort,
    run: &Execution<'_>,
    id: &PrefixedUlid,
    action: &str,
    reason: &str,
) -> Result<()> {
    sheet_audit::audit_entry(db, run, id, action, reason, None).await
}
async fn return_sheet(
    db: &mut impl StockWriter,
    run: &Execution<'_>,
    input: ReturnInput,
) -> Result<Posted> {
    let ctx = run.ctx;
    if ctx.actor_kind != ActorKind::Human {
        return Err(invalid("human reviewer required").with_status(403));
    }
    let reason = input.reason.trim();
    if reason.is_empty() {
        return Err(invalid("return reason required"));
    }
    let org = ctx.org_id.as_str();
    let id = input.stocktake_id;
    let r = one(db, SNAPSHOT, vec![org.into(), id.as_str().into()]).await?;
    if r["status"] != "OPEN" {
        return Err(conflict("stocktake already closed"));
    }
    let actor = one(
        db,
        "SELECT id FROM core_membership WHERE org_id=$1 AND user_id=$2",
        vec![org.into(), ctx.actor_id.as_str().into()],
    )
    .await
    .map_err(|_| invalid("membership required").with_status(403))?;
    let membership: PrefixedUlid = field(&actor, "id")?;
    if !r.contains_key("raw") {
        return Err(conflict("count missing"));
    }
    let state = sheet_audit::load_state(db, org, id.as_str()).await?;
    if state.superseded_by.is_some() {
        return Err(conflict("stocktake superseded by newer revision"));
    }
    if state.return_reason.is_some() {
        return Err(conflict("stocktake already returned"));
    }
    let meta = json!({"membershipId": membership, "reason": reason});
    sheet_audit::audit_entry(db, run, &id, RETURN, reason, Some(&meta)).await?;
    Posted::receipt(id)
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
    if key == OPEN {
        return open(db, run, parse(raw)?).await;
    }
    if key == RETURN {
        return return_sheet(db, run, parse(raw)?).await;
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
    let state = sheet_audit::load_state(db, org, id.as_str()).await?;
    if state.superseded_by.is_some() {
        return Err(conflict("stocktake superseded by newer revision"));
    }
    if state.return_reason.is_some() {
        return Err(conflict("stocktake returned for revision"));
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
    let mut recorders: Vec<String> = state.attested_actors.iter().cloned().collect();
    if let Ok(primary_recorder) = field::<String>(&r, "recorder")
        && !recorders.contains(&primary_recorder)
    {
        recorders.push(primary_recorder);
    }
    if recorders.is_empty() {
        return Err(conflict("count missing"));
    }
    let mode = rows::settings(db, &ctx.org_id).await?.governance;
    if let Some(record) =
        super::stock_reconciliation_audit::approval_all(ctx, &id, &recorders, mode, run.now)?
    {
        audit(db, run, &id, &record.action, &record.reason).await?;
    }
    if state.attested_members.len() != mandate.members.len() {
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
            dims: rows::Dimensions::default(),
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
    let org = ctx.org_id.as_str();
    let r = one(
        db,
        SNAPSHOT,
        vec![org.into(), id.stocktake_id.as_str().into()],
    )
    .await?;
    let state = sheet_audit::load_state(db, org, id.stocktake_id.as_str()).await?;
    Ok(aifina_ports::QueryPage {
        data: sheet_audit::project_view(org, &r, &state)?,
        next_cursor: None,
    })
}

pub(super) async fn list(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<aifina_ports::QueryPage> {
    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let status_filter = filters
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let wh_filter = filters
        .get("warehouseId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let cursor = filters
        .get("cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let limit = filters
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(50)
        .clamp(1, 100) as usize;
    let mut sql = String::from(
        "SELECT t.id AS stocktake_id FROM inv_stocktake t JOIN inv_stocktake_line l ON l.org_id=t.org_id AND l.stocktake_id=t.id WHERE t.org_id=$1",
    );
    let mut params = vec![org.into()];
    if let Some(wh) = wh_filter {
        params.push(wh.into());
        sql.push_str(&format!(" AND l.warehouse_id=${}", params.len()));
    }
    if let Some(cur) = cursor {
        params.push(cur.into());
        sql.push_str(&format!(" AND t.id<${}", params.len()));
    }
    sql.push_str(" ORDER BY t.id DESC");
    let rows = db.rows(&sql, params).await?;
    let mut items = Vec::new();
    let mut has_more = false;
    let mut next_cursor = None;
    for row in rows {
        let sid = &row["stocktake_id"];
        let snap = one(db, SNAPSHOT, vec![org.into(), sid.as_str().into()]).await?;
        let state = sheet_audit::load_state(db, org, sid).await?;
        let view = sheet_audit::project_view(org, &snap, &state)?;
        if let Some(want) = status_filter
            && view["status"].as_str() != Some(want)
        {
            continue;
        }
        if items.len() == limit {
            has_more = true;
            break;
        }
        next_cursor = Some(sid.clone());
        items.push(view);
    }
    let next = has_more.then_some(next_cursor).flatten();
    Ok(aifina_ports::QueryPage {
        data: json!({
            "orgId": org,
            "permissionsVersion": format!("p{}", ctx.policy_epoch),
            "items": items,
            "complete": !has_more,
            "nextCursor": next,
        }),
        next_cursor: next,
    })
}
