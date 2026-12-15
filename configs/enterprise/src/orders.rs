//! Register maintenance on the order's transaction. No later order is rewritten.
use super::*;
use aifina_core::{BusinessDate, QtyScaled11, canonicalize_jcs_string};
use serde::Deserialize;
use std::collections::BTreeMap;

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
    let id = key(v, "id", "ord")?;
    let stage = key(v, "stageId", "csg")?;
    let day = BusinessDate::deserialize(&v["economicDate"]).map_err(invalid)?;
    let date = day.to_string();
    if !(1900..=2999).contains(&day.inner().year()) {
        return Err(invalid("date"));
    }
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
