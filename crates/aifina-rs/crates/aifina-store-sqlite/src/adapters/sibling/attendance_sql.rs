//! Dated payroll policy, identity and T-13 projections on the admitted connection.
use super::{attendance::*, identity};
use aifina_bridges::sibling::{
    Placement,
    attendance::{AttendanceBatch, Payload},
    deal::invalid,
    denied,
};
use aifina_core::{
    BusinessDate, PrefixedUlid, TenantCtx, canonicalize_jcs_string, domain::temporal::TemporalSlice,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_pack_ru_connector::payroll_attendance::PayrollAccount;
use aifina_tax::ports::TaxStorePort;
use serde_json::{Value, json};
use std::collections::BTreeMap;

async fn identity(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    kind: &str,
    key: &str,
    date: BusinessDate,
) -> Result<PrefixedUlid> {
    let at = date.to_utc_midnight_ms().map_err(invalid)?;
    let sql = format!(
        "WITH links(id,external_id,internal_id,start,stop,alias,merged) AS ({}) SELECT id,external_id,internal_id,CAST(start AS TEXT) AS start,CAST(stop AS TEXT) AS stop,alias,CAST(merged AS TEXT) AS merged FROM links",
        identity::LINK_SQL
    );
    let mut links = Vec::new();
    let org = ctx.org_id.as_str();
    let system = super::external_system();
    let args = bind![org, kind, key, at, system.as_str(), ctx.tenant_id.as_str()];
    for r in db.rows(&sql, args).await? {
        let optional_time = |col: &str| r.get(col).map(|v| v.parse()).transpose().map_err(invalid);
        links.push((
            r["id"].clone(),
            r["external_id"].clone(),
            r["internal_id"].clone(),
            r["start"].parse().map_err(invalid)?,
            optional_time("stop")?,
            r.get("alias").cloned(),
            optional_time("merged")?,
        ));
    }
    let scope = Placement {
        external_system: system,
        org_id: ctx.org_id.clone(),
        tenant_id: ctx.tenant_id.clone(),
        account_id: String::new(),
        company_id: String::new(),
        principals: Vec::new(),
    };
    identity::resolve(&scope, links, kind, key, at)
        .map_err(|_| invalid("unresolved dated attendance identity"))
}
fn visible(ctx: &TenantCtx, dir: &str, secret: bool) -> Result<()> {
    if (ctx.visible_direction_ids == "*" || ctx.visible_direction_ids.split(',').any(|d| d == dir))
        && (!secret || ctx.read_sensitive)
    {
        Ok(())
    } else {
        Err(denied())
    }
}
/// Resolve the organization's effective book and payroll role mapping.
pub async fn account(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    book: BookScope,
    dir: Option<&str>,
    role: &str,
    slice: TemporalSlice,
) -> Result<PayrollAccount> {
    let rows=db.rows("SELECT policy_jcs FROM fin_statutory_policy_version WHERE org_id=$1 AND valid_from<=$2 AND recorded_at<=$3 ORDER BY valid_from DESC,recorded_at DESC,id DESC LIMIT 1",bind![ctx.org_id.as_str(),slice.valid_on.to_string(),slice.known_at_ms]).await?;
    let policy: Value = serde_json::from_str(
        &rows
            .first()
            .ok_or_else(|| invalid("missing payroll policy"))?["policy_jcs"],
    )
    .map_err(invalid)?;
    let binding = &policy["payrollAccounts"][book.as_str()][role];
    let direction_id = if let Some(key) = dir {
        let id = identity(db, ctx, "direction", key, slice.valid_on).await?;
        visible(ctx, id.as_str(), false)?;
        (role == "expense").then_some(id)
    } else {
        None
    };
    Ok(PayrollAccount {
        code: binding["code"]
            .as_str()
            .ok_or_else(|| invalid("missing payroll account role"))?
            .into(),
        article_id: binding["articleId"]
            .as_str()
            .map(PrefixedUlid::parse)
            .transpose()
            .map_err(invalid)?,
        direction_id,
    })
}
/// Select the precomputed window deadline published by the active signed RU pack.
pub async fn deadline(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    payout: BusinessDate,
    window: &str,
) -> Result<(PrefixedUlid, BusinessDate)> {
    let rows=db.rows("SELECT pack_data_jcs FROM tax_pack_install WHERE tenant_id=$1 AND org_id=$2 AND status='ACTIVE' AND pack_code LIKE 'pack.ru.%'",bind![ctx.tenant_id.as_str(),ctx.org_id.as_str()]).await?;
    let mut found = None;
    let key = format!("{}-{window}", payout.inner().year());
    for r in rows {
        let pack: Value = serde_json::from_str(&r["pack_data_jcs"]).map_err(invalid)?;
        if let Some(rule) = pack["catalog_attrs"]["payroll_deadlines"].get(&key) {
            if found.is_some() {
                return Err(invalid("ambiguous payroll deadline"));
            }
            found = Some(
                serde_json::from_value(json!([rule["rule_version_id"], rule["due_on"]]))
                    .map_err(invalid)?,
            );
        }
    }
    found.ok_or_else(|| invalid("missing active payout deadline"))
}
/// Write versioned rows or personal retro inputs. The latest applied inbox selects the open snapshot.
pub(super) async fn timesheet(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    batch: &AttendanceBatch,
    inbox: &str,
    prior: Option<&BTreeMap<String, String>>,
    closed: bool,
    now: i64,
) -> Result<String> {
    let Payload::Timesheet(shifts) = &batch.payload else {
        return Err(invalid("expected T-13 shifts"));
    };
    let org = ctx.org_id.as_str();
    let mut people = BTreeMap::new();
    if let Some(prior) = prior {
        let rows=db.rows("SELECT DISTINCT employment_id,direction_id,CASE WHEN is_sensitive THEN '1' ELSE '0' END AS secret FROM pay_timesheet_t13 WHERE org_id=$1 AND inbox_id=$2 UNION SELECT employment_id,direction_id,CASE WHEN is_sensitive THEN '1' ELSE '0' END FROM pay_retro_recalc_queue WHERE org_id=$1 AND inbox_id=$2",bind![org,prior["id"].as_str()]).await?;
        for r in rows {
            let secret = r["secret"] == "1";
            visible(ctx, &r["direction_id"], secret)?;
            people.insert(
                r["employment_id"].clone(),
                (r["direction_id"].clone(), secret, Vec::new()),
            );
        }
        let stored: Value = serde_json::from_str(&prior["result_json"]).map_err(invalid)?;
        if stored["snapshotRef"] != reference(&people)? {
            return Err(denied());
        }
        if !closed {
            people.clear();
        }
    }
    let mut dates = std::collections::BTreeSet::new();
    for chunk in shifts.chunks(500) {
        for s in chunk {
            let emp = identity(db, ctx, "employment", &s.employment_ext_ref, s.work_date)
                .await?
                .to_string();
            if !dates.insert((emp.clone(), s.work_date)) {
                return Err(invalid("duplicate attendance day"));
            }
            let rows=db.rows("SELECT direction_id,CASE WHEN is_executive_secret THEN '1' ELSE '0' END AS secret FROM hr_employment WHERE org_id=$1 AND id=$2 AND hired_on<=$3 AND (terminated_on IS NULL OR terminated_on>=$3)",bind![org,emp.as_str(),s.work_date.to_string()]).await?;
            let row = rows
                .first()
                .ok_or_else(|| invalid("employment inactive on work date"))?;
            let (dir, secret) = (row["direction_id"].as_str(), row["secret"] == "1");
            visible(ctx, dir, secret)?;
            let person = people
                .entry(emp.clone())
                .or_insert_with(|| (dir.into(), secret, Vec::new()));
            person.0 = dir.into();
            person.1 |= secret;
            if closed {
                person.2.push(
                    json!({"workDate":s.work_date,"code":s.code,"hoursScaled2":s.hours_scaled2}),
                );
            } else {
                db.execute("INSERT INTO pay_timesheet_t13(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,work_date,revision_no,code,hours_scaled_2) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",bind![org,new_id()?,inbox,emp,dir,aifina_tax::ports::Param::Bool(secret),s.work_date.to_string(),batch.revision_no,s.code.as_str(),s.hours_scaled2]).await?;
            }
        }
    }
    let snapshot = reference(&people)?;
    if closed {
        for (emp, (dir, secret, rows)) in people {
            db.execute("INSERT INTO pay_retro_recalc_queue(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,affected_period_month,trigger_revision_no,corrected_shifts_jcs,created_at_utc_ms) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",bind![org,new_id()?,inbox,emp,dir,aifina_tax::ports::Param::Bool(secret),batch.period_month.as_str(),batch.revision_no,canonicalize_jcs_string(&rows).map_err(invalid)?,now]).await?;
        }
    }
    Ok(snapshot)
}
fn reference<T>(people: &BTreeMap<String, T>) -> Result<String> {
    aifina_core::jcs_sha256_hex(&people.keys().collect::<Vec<_>>()).map_err(invalid)
}
