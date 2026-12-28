//! Register maintenance on the order's transaction. No later order is rewritten.
use super::*;
use aifina_sdk_contracts::{BusinessDate, QtyScaled11, exact_qty_micro, validate_economic_date};
use aifina_core::canonicalize_jcs_string;
use serde::Deserialize;
use std::collections::BTreeMap;

/// Parse `economicDate` with transitional support for legacy `economic_date`.
/// Rejects conflicting values across both names before any host query or write.
pub(super) fn parse_economic_date(v: &Value) -> Result<BusinessDate> {
    let raw = match (v.get("economicDate"), v.get("economic_date")) {
        (Some(new_val), Some(old_val)) if new_val != old_val => {
            return Err(ProblemDetails::from_code(
                "aifina.enterprise.invalid",
                "Conflicting date fields: economicDate and economic_date",
            )
            .with_status(422));
        }
        (Some(new_val), _) => new_val,
        (None, Some(old_val)) => old_val,
        (None, None) => return Err(invalid("economicDate")),
    };
    let day = BusinessDate::deserialize(raw).map_err(invalid)?;
    validate_economic_date(day).map_err(invalid)
}

fn quantities(v: &Value) -> Result<BTreeMap<String, i64>> {
    let source = &package::source()?["ir"]["documents"][0]["lineCollections"][0];
    let predicate = cel::Program::compile(
        source["fields"][1]["cel_expr"]
            .as_str()
            .ok_or_else(missing)?,
    )
    .map_err(invalid)?;
    let max = source["maxRows"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(missing)?;
    let lines = v["lines"]
        .as_array()
        .filter(|lines| (1..=max).contains(&lines.len()))
        .ok_or_else(|| invalid("lines"))?;
    let mut items = BTreeMap::new();
    for line in lines {
        let id = key(line, "itemId", "sku")?;
        let qty = QtyScaled11::deserialize(&line["quantity"]).map_err(invalid)?;
        let micro = exact_qty_micro(qty).map_err(invalid)?.raw();
        let mut context = cel::Context::default();
        context.add_variable_from_value("qty_micro", micro);
        if !matches!(predicate.execute(&context), Ok(cel::Value::Bool(true)))
            || items.insert(id.to_owned(), micro).is_some()
        {
            return Err(invalid("quantity or duplicate item"));
        }
    }
    Ok(items)
}

pub(super) async fn save(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    v: &Value,
    pg: bool,
) -> Result<()> {
    let id = key(v, "id", "ord")?;
    let stage = key(v, "stageId", "csg")?;
    let day = parse_economic_date(v)?;
    let date = day.to_string();
    let month = format!("{}-01", &date[..7]);
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let gate = if pg {
        "SELECT lock_status FROM fin_period_lock WHERE org_id=$1 AND period_id=$2 AND book_code='REGISTER' FOR SHARE"
    } else {
        "SELECT lock_status FROM fin_period_lock WHERE org_id=$1 AND period_id=$2 AND book_code='REGISTER'"
    };
    let period = db
        .query_rows(gate, vec![org.into(), SqlParam::from(&date[..7])])
        .await?;
    if !matches!(period.first(),Some(r) if r.text("lock_status")==Ok("OPEN")) {
        return Err(conflict("aifina.enterprise.period_locked"));
    }
    if !exists(db, ctx, "ent_contract_stage", stage).await? {
        return Err(missing());
    }
    let args = || vec![tenant.into(), org.into(), id.into()];
    let previous=db.query_rows("SELECT economic_date,row_version FROM ent_sales_order WHERE tenant_id=$1 AND org_id=$2 AND id=$3",args()).await?;
    let revision = v["expectedRevision"]
        .as_i64()
        .ok_or_else(|| invalid("revision"))?;
    if previous
        .first()
        .map(|row| row.i("row_version"))
        .transpose()?
        .unwrap_or(0)
        != revision
        || previous
            .first()
            .is_some_and(|row| row.text("economic_date") != Ok(&date))
    {
        return Err(conflict("aifina.enterprise.revision"));
    }
    let release = v["release"].as_bool().ok_or_else(|| invalid("release"))?;
    let mut changes = BTreeMap::new();
    for row in db.query_rows("SELECT item_id,qty_micro FROM ent_acc_stock_reserve_mov WHERE tenant_id=$1 AND org_id=$2 AND order_id=$3 AND active",args()).await?{
        changes.insert(row.s("item_id")?,(row.i("qty_micro")?,0));
    }
    for (item, qty) in quantities(v)? {
        changes.entry(item).or_default().1 = if release { -qty } else { qty };
    }
    let mut params = args();
    params.extend([
        SqlParam::from(canonicalize_jcs_string(&v["lines"]).map_err(invalid)?),
        release.into(),
    ]);
    if revision == 0 {
        params.extend([SqlParam::from(stage), date.as_str().into()]);
        db.execute("INSERT INTO ent_sales_order(tenant_id,org_id,id,lines,is_release,stage_id,economic_date) VALUES($1,$2,$3,$4,$5,$6,$7)",params).await?;
    } else {
        params.push(stage.into());
        db.execute("UPDATE ent_sales_order SET lines=$4,is_release=$5,stage_id=$6,row_version=row_version+1 WHERE tenant_id=$1 AND org_id=$2 AND id=$3",params).await?;
    }
    for (item, (old, new)) in changes {
        if old == new {
            continue;
        }
        let delta = new.checked_sub(old).ok_or_else(|| invalid("overflow"))?;
        let item_args = || vec![tenant.into(), org.into(), item.as_str().into()];
        // The running balance before this edit is valid and fits i64. Check both ends of
        // the affected suffix before applying the delta, including a new insertion point.
        let mut pit = item_args();
        pit.extend([SqlParam::from(date.as_str()), id.into()]);
        let bounds = db
            .query_rows(
                "WITH ledger AS (
            SELECT economic_date,order_id,qty_micro FROM ent_acc_stock_reserve_mov
              WHERE tenant_id=$1 AND org_id=$2 AND item_id=$3 AND active
            UNION ALL SELECT $4,$5,0
        ), running AS (
            SELECT economic_date,order_id,SUM(qty_micro) OVER(ORDER BY economic_date,order_id
              RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS balance FROM ledger
        ) SELECT CAST(MIN(balance) AS BIGINT) AS low,CAST(MAX(balance) AS BIGINT) AS high
            FROM running WHERE (economic_date,order_id)>=($4,$5)",
                pit,
            )
            .await?;
        let b = bounds.first().ok_or_else(missing)?;
        if b.i("low")?.checked_add(delta).is_none_or(|x| x < 0) {
            return Err(conflict("aifina.enterprise.block_strict_pit"));
        }
        b.i("high")?
            .checked_add(delta)
            .ok_or_else(|| invalid("overflow"))?;
        if old != 0 {
            let mut p = item_args();
            p.push(id.into());
            db.execute(
                "UPDATE ent_acc_stock_reserve_mov SET active=FALSE,row_version=row_version+1
                WHERE tenant_id=$1 AND org_id=$2 AND item_id=$3 AND order_id=$4 AND active",
                p,
            )
            .await?;
        }
        if new != 0 {
            let mut p = item_args();
            p.extend([SqlParam::from(id), date.as_str().into(), new.into(), arm()?]);
            db.execute("INSERT INTO ent_acc_stock_reserve_mov(tenant_id,org_id,item_id,order_id,economic_date,qty_micro,id,active)
                VALUES($1,$2,$3,$4,$5,$6,$7,TRUE)",p).await?;
        }
        // SQLite isolated views have INSTEAD OF triggers and cannot accept ON CONFLICT.
        // Seed missing buckets from their predecessor, then shift the suffix in one UPDATE.
        let mut seed = item_args();
        seed.extend([
            SqlParam::from(month.as_str()),
            arm()?,
            CURRENT.into(),
            arm()?,
        ]);
        db.execute("INSERT INTO ent_acc_stock_reserve_tot(tenant_id,org_id,item_id,bucket_month,id,qty_micro)
            SELECT $1,$2,$3,b.month_key,b.uid,COALESCE((SELECT qty_micro FROM ent_acc_stock_reserve_tot
              WHERE tenant_id=$1 AND org_id=$2 AND item_id=$3 AND bucket_month<b.month_key
              ORDER BY bucket_month DESC LIMIT 1),0)
            FROM (SELECT $4 AS month_key,$5 AS uid UNION ALL SELECT $6,$7) b
            WHERE NOT EXISTS(SELECT 1 FROM ent_acc_stock_reserve_tot
              WHERE tenant_id=$1 AND org_id=$2 AND item_id=$3 AND bucket_month=b.month_key)",seed).await?;
        let mut shift = item_args();
        shift.extend([SqlParam::from(month.as_str()), delta.into()]);
        db.execute(
            "UPDATE ent_acc_stock_reserve_tot SET qty_micro=qty_micro+$5,row_version=row_version+1
            WHERE tenant_id=$1 AND org_id=$2 AND item_id=$3 AND bucket_month>=$4",
            shift,
        )
        .await?;
    }
    Ok(())
}
fn arm() -> Result<SqlParam> {
    Ok(PrefixedUlid::generate("arm")
        .map_err(invalid)?
        .to_string()
        .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{ActorId, CommandReceiptId, OrgId, SessionId, TenantId};
    use aifina_ports::sql::SqlRow;
    use serde_json::json;
    use std::any::TypeId;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    const ORD: &str = "ord_01J00000000000000000000001";
    const CSG: &str = "csg_01J00000000000000000000001";
    const SKU: &str = "sku_01J00000000000000000000001";

    struct CountingTx {
        queries: usize,
        executes: usize,
    }

    impl DualDbSqlTx for CountingTx {
        async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<()> {
            self.queries += 1;
            Err(conflict("unexpected_verify_org"))
        }

        async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<()> {
            self.executes += 1;
            Err(conflict("unexpected_lock"))
        }

        async fn query_rows(&mut self, _sql: &str, _params: Vec<SqlParam>) -> Result<Vec<SqlRow>> {
            self.queries += 1;
            Err(conflict("unexpected_query"))
        }

        async fn execute(&mut self, _sql: &str, _params: Vec<SqlParam>) -> Result<u64> {
            self.executes += 1;
            Err(conflict("unexpected_execute"))
        }
    }

    fn poll_now<F: Future>(fut: F) -> F::Output {
        let mut fut = pin!(fut);
        let mut cx = Context::from_waker(Waker::noop());
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => out,
            Poll::Pending => panic!("unexpected pending future in pre-DB rejection test"),
        }
    }

    fn sample_ctx() -> TenantCtx {
        TenantCtx {
            tenant_id: TenantId::generate(),
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "sales_manager".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: String::new(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: BTreeMap::new(),
        }
    }

    fn sample_order() -> Value {
        json!({
            "id": ORD,
            "stageId": CSG,
            "economicDate": "2026-06-14",
            "expectedRevision": 0,
            "release": false,
            "lines": [{ "itemId": SKU, "quantity": "1250000000000" }]
        })
    }

    #[test]
    fn economic_date_contract_type_identity_and_descriptor() {
        assert_eq!(
            TypeId::of::<aifina_sdk_contracts::BusinessDate>(),
            TypeId::of::<aifina_core::BusinessDate>()
        );
        assert_eq!(
            TypeId::of::<crate::BusinessDate>(),
            TypeId::of::<aifina_core::BusinessDate>()
        );
        assert_eq!(
            TypeId::of::<aifina_sdk_contracts::QtyScaled11>(),
            TypeId::of::<aifina_core::QtyScaled11>()
        );

        let raw = package::source().expect("embedded enterprise YAML").clone();
        let field = &raw["ir"]["documents"][0]["headerFields"][1];
        assert_eq!(field["key"], ECONOMIC_DATE_DESCRIPTOR.schema_key);
        assert_eq!(field["irUid"], ECONOMIC_DATE_DESCRIPTOR.ir_uid);
        assert_eq!(field["kind"], ECONOMIC_DATE_DESCRIPTOR.kind);
        assert_eq!(ECONOMIC_DATE_DESCRIPTOR.wire_field, "economicDate");
        assert_eq!(
            ECONOMIC_DATE_DESCRIPTOR.timezone_policy,
            "calendar_date_no_tz_shift"
        );
        assert_eq!(ECONOMIC_DATE_DESCRIPTOR.year_min, 1900);
        assert_eq!(ECONOMIC_DATE_DESCRIPTOR.year_max, 2999);

        let payload = sample_order();
        let parsed_host = parse_economic_date(&payload).expect("host parse");
        let legacy_day =
            aifina_core::BusinessDate::deserialize(&payload["economicDate"]).expect("legacy parse");
        let dto = SalesOrderDraftDto::parse_json(&payload.to_string()).expect("contract DTO parse");
        assert_eq!(parsed_host, legacy_day);
        assert_eq!(parsed_host, dto.dto.economic_date);
        assert_eq!(dto.economic_date_canonical, "2026-06-14");
    }

    #[test]
    fn economic_date_rejects_bad_types_tz_shift_and_bounds() {
        for valid in ["1900-01-01", "2024-02-29", "2026-06-14", "2999-12-31"] {
            let day = parse_economic_date(&json!({ "economicDate": valid })).expect("valid date");
            assert_eq!(day.to_string(), valid);
        }
        for bad in [
            json!({}),
            json!({ "economicDate": 20260614 }),
            json!({ "economicDate": true }),
            json!({ "economicDate": null }),
            json!({ "economicDate": "2026-06-14T00:00:00+03:00" }),
            json!({ "economicDate": "2026-06-14T00:00:00Z" }),
            json!({ "economicDate": "1899-12-31" }),
            json!({ "economicDate": "3000-01-01" }),
            json!({ "economicDate": "2023-02-29" }),
        ] {
            let err = parse_economic_date(&bad).expect_err("must reject invalid economicDate");
            assert_eq!(err.status, 422);
            assert_eq!(err.code, "aifina.enterprise.invalid");
        }
    }

    #[test]
    fn economic_date_transitional_read_and_conflict() {
        let legacy_only =
            parse_economic_date(&json!({ "economic_date": "2026-06-14" })).expect("legacy read");
        assert_eq!(legacy_only.to_string(), "2026-06-14");

        let matching = parse_economic_date(&json!({
            "economicDate": "2026-06-14",
            "economic_date": "2026-06-14"
        }))
        .expect("matching pair");
        assert_eq!(matching.to_string(), "2026-06-14");

        for conflicting in [
            json!({ "economicDate": "2026-06-14", "economic_date": "2026-06-15" }),
            json!({ "economicDate": "2026-06-14", "economic_date": 20260614 }),
            json!({ "economicDate": "2026-06-14", "economic_date": null }),
        ] {
            let err = parse_economic_date(&conflicting).expect_err("conflict must fail");
            assert_eq!(err.status, 422);
            assert!(err.detail.contains("economicDate"), "{}", err.detail);
            assert!(err.detail.contains("economic_date"), "{}", err.detail);
        }
    }

    #[test]
    fn quantities_match_contract_exact_micro_and_reject_invalid() {
        let ok = quantities(&sample_order()).expect("valid line quantities");
        assert_eq!(ok.get(SKU).copied(), Some(12_500_000));
        let dto =
            SalesOrderDraftDto::parse_json(&sample_order().to_string()).expect("contract DTO");
        assert_eq!(
            dto.item_qty_micro.get(SKU).map(|q| q.raw()),
            ok.get(SKU).copied()
        );

        for bad_qty in ["100001", "0", "-100000"] {
            let mut order = sample_order();
            order["lines"][0]["quantity"] = json!(bad_qty);
            assert_eq!(quantities(&order).expect_err("bad quantity").status, 422);
        }
        let mut dup = sample_order();
        dup["lines"] = json!([
            { "itemId": SKU, "quantity": "1000000000000" },
            { "itemId": SKU, "quantity": "2000000000000" }
        ]);
        assert_eq!(quantities(&dup).expect_err("duplicate item").status, 422);
    }

    #[test]
    fn save_rejects_conflicting_names_and_repeats_without_db_effects() {
        let ctx = sample_ctx();
        let mut conflict_order = sample_order();
        conflict_order["economic_date"] = json!("2026-06-15");

        let mut tx = CountingTx {
            queries: 0,
            executes: 0,
        };
        for _ in 0..2 {
            let err = poll_now(save(&mut tx, &ctx, &conflict_order, false))
                .expect_err("must reject before DB access");
            assert_eq!(err.status, 422);
            assert!(err.detail.contains("economicDate"), "{}", err.detail);
            assert!(err.detail.contains("economic_date"), "{}", err.detail);
        }
        assert_eq!(tx.queries, 0);
        assert_eq!(tx.executes, 0);
    }
}
