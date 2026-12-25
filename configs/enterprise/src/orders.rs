//! Register maintenance on the order's transaction. No later order is rewritten.
use super::*;
use aifina_core::{BusinessDate, ProblemViolation, QtyScaled11, canonicalize_jcs_string};
use serde::Deserialize;
use std::collections::BTreeMap;

fn invalid_field(field: &str, raw_input: &str, reason: impl std::fmt::Display) -> ProblemDetails {
    let message = format!("invalid value `{raw_input}`: {reason}");
    ProblemDetails::from_code(
        "aifina.enterprise.invalid",
        format!("Invalid Enterprise field `{field}`: {message}"),
    )
    .with_status(422)
    .with_violations(vec![ProblemViolation {
        field: field.to_owned(),
        code: "aifina.enterprise.invalid".to_owned(),
        message,
    }])
}

fn raw_field(v: &Value, field: &str) -> String {
    match &v[field] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn typed_ref<'a>(v: &'a Value, field: &str, prefix: &'static str) -> Result<&'a str> {
    let Some(raw) = v[field].as_str() else {
        return Err(invalid_field(
            field,
            &raw_field(v, field),
            "expected string",
        ));
    };
    PrefixedUlid::parse_with_prefix(prefix, raw)
        .map_err(|err| invalid_field(field, raw, format!("expected prefix `{prefix}_`: {err}")))?;
    Ok(raw)
}

pub(super) fn validate_order_header(v: &Value) -> Result<(&str, &str, BusinessDate)> {
    let id = typed_ref(v, "id", "ord")?;
    let stage = typed_ref(v, "stageId", "csg")?;
    let raw_date = raw_field(v, "economicDate");
    let day = BusinessDate::deserialize(&v["economicDate"])
        .map_err(|err| invalid_field("economicDate", &raw_date, err))?;
    if !(1900..=2999).contains(&day.inner().year()) {
        return Err(invalid_field(
            "economicDate",
            &raw_date,
            "year must be in 1900..=2999",
        ));
    }
    Ok((id, stage, day))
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
        let micro = aifina_ledger::domain::balance::exact_micro(qty)
            .map_err(invalid)?
            .raw();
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
    let (id, stage, day) = validate_order_header(v)?;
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
    use aifina_core::{OrgId, OrgTimeZone, TenantId};
    use aifina_ports::sql::SqlRow;
    use serde_json::json;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    #[derive(Default)]
    struct CountingTx {
        queries: usize,
        executes: usize,
    }

    impl DualDbSqlTx for CountingTx {
        async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<()> {
            Ok(())
        }

        async fn query_rows(&mut self, _sql: &str, _args: Vec<SqlParam>) -> Result<Vec<SqlRow>> {
            self.queries += 1;
            Ok(Vec::new())
        }

        async fn execute(&mut self, _sql: &str, _args: Vec<SqlParam>) -> Result<u64> {
            self.executes += 1;
            Ok(0)
        }

        async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<()> {
            Ok(())
        }
    }

    fn poll_ready_once<F: Future>(fut: F) -> Result<F::Output> {
        let mut fut = pin!(fut);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => Ok(out),
            Poll::Pending => Err(invalid("unexpected pending future")),
        }
    }

    #[test]
    fn h6_validates_typed_refs_and_business_date_without_tz_shift() -> Result<()> {
        let ord = "ord_01J00000000000000000000001";
        let ord_other = "ord_01J00000000000000000000002";
        let stage = "csg_01J00000000000000000000001";

        // Leap year 2028-02-29 is accepted and preserved verbatim.
        let valid = json!({
            "id": ord,
            "stageId": stage,
            "economicDate": "2028-02-29"
        });
        let (got_id, got_stage, got_date) = validate_order_header(&valid)?;
        assert_eq!(got_id, ord);
        assert_eq!(got_stage, stage);
        assert_eq!(got_date.to_string(), "2028-02-29");

        // Non-leap 2027-02-29 is rejected with field path and preserved raw input.
        let bad_date = json!({
            "id": ord,
            "stageId": stage,
            "economicDate": "2027-02-29"
        });
        let err = validate_order_header(&bad_date).err().ok_or_else(missing)?;
        assert_eq!(err.status, 422);
        assert_eq!(err.code, "aifina.enterprise.invalid");
        assert_eq!(err.violations.len(), 1);
        assert_eq!(err.violations[0].field, "economicDate");
        assert!(err.violations[0].message.contains("2027-02-29"));

        // Year out of allowed range preserves field and raw string.
        for out_of_range in ["1899-12-31", "3000-01-01"] {
            let v = json!({ "id": ord, "stageId": stage, "economicDate": out_of_range });
            let e = validate_order_header(&v).err().ok_or_else(missing)?;
            assert_eq!(e.violations[0].field, "economicDate");
            assert!(e.violations[0].message.contains(out_of_range));
        }

        // Timestamp string is rejected instead of coerced to a civil date.
        let ts_input = "2027-12-31T20:30:00Z";
        let ts_err = validate_order_header(&json!({
            "id": ord,
            "stageId": stage,
            "economicDate": ts_input
        }))
        .err()
        .ok_or_else(missing)?;
        assert_eq!(ts_err.status, 422);
        assert_eq!(ts_err.violations[0].field, "economicDate");
        assert!(ts_err.violations[0].message.contains(ts_input));

        // Explicit 2027-12-31 is kept without shifting even though 20:30 UTC is 00:30 +04 next day.
        let dec31 = json!({ "id": ord, "stageId": stage, "economicDate": "2027-12-31" });
        let (_, _, kept_date) = validate_order_header(&dec31)?;
        assert_eq!(kept_date.to_string(), "2027-12-31");
        let tz_plus4 = OrgTimeZone::parse("Europe/Samara").map_err(invalid)?;
        let eod_dec31 = tz_plus4.end_of_day_utc_ms(kept_date).map_err(invalid)?;
        let midnight_dec31 = kept_date.to_utc_midnight_ms().map_err(invalid)?;
        let instant_20_30_utc = midnight_dec31 + (20 * 3_600 + 30 * 60) * 1_000;
        let jan01 = BusinessDate::parse("2028-01-01").map_err(invalid)?;
        let eod_jan01 = tz_plus4.end_of_day_utc_ms(jan01).map_err(invalid)?;
        assert_eq!(
            eod_dec31,
            midnight_dec31 + (19 * 3_600 + 59 * 60 + 59) * 1_000
        );
        assert!(instant_20_30_utc > eod_dec31);
        assert!(instant_20_30_utc <= eod_jan01);
        assert_eq!(kept_date.to_string(), "2027-12-31");

        // Wrong prefix on stageId (order ID in stage field) and on id fails before DB lookup.
        let ctx = TenantCtx {
            tenant_id: TenantId::from_parts(1, 0, 1),
            org_id: OrgId::from_parts(1, 0, 1),
            actor_id: aifina_core::ActorId::from_parts(1, 0, 1),
            actor_kind: ActorKind::Human,
            session_id: aifina_core::SessionId::from_parts(1, 0, 1),
            active_role_id: "role_chief".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: aifina_core::CommandReceiptId::from_parts(1, 0, 1),
            visible_direction_ids: String::new(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: BTreeMap::new(),
        };
        let mut tx = CountingTx::default();
        let bad_stage = json!({
            "id": ord,
            "stageId": ord_other,
            "economicDate": "2028-02-29"
        });
        let stage_err = poll_ready_once(save(&mut tx, &ctx, &bad_stage, false))?
            .err()
            .ok_or_else(missing)?;
        assert_eq!(stage_err.status, 422);
        assert_eq!(stage_err.violations[0].field, "stageId");
        assert!(stage_err.violations[0].message.contains(ord_other));
        assert_eq!(tx.queries, 0);
        assert_eq!(tx.executes, 0);

        let date_err = poll_ready_once(save(&mut tx, &ctx, &bad_date, false))?
            .err()
            .ok_or_else(missing)?;
        assert_eq!(date_err.status, 422);
        assert_eq!(date_err.violations[0].field, "economicDate");
        assert!(date_err.violations[0].message.contains("2027-02-29"));
        assert_eq!(tx.queries, 0);
        assert_eq!(tx.executes, 0);

        let bad_id = json!({
            "id": stage,
            "stageId": stage,
            "economicDate": "2028-02-29"
        });
        let id_err = poll_ready_once(save(&mut tx, &ctx, &bad_id, false))?
            .err()
            .ok_or_else(missing)?;
        assert_eq!(id_err.status, 422);
        assert_eq!(id_err.violations[0].field, "id");
        assert!(id_err.violations[0].message.contains(stage));
        assert_eq!(tx.queries, 0);
        assert_eq!(tx.executes, 0);

        // Retry with valid header passes validation and reaches the scoped period lock query.
        let _ = poll_ready_once(save(&mut tx, &ctx, &valid, false))?;
        assert_eq!(tx.queries, 1);
        assert_eq!(tx.executes, 0);
        Ok(())
    }
}
