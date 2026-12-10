//! Dated accounting facts and activated regional pack used by the posting transaction.
use super::*;
use aifina_core::{CurrencyCode, WireMoney};
use aifina_pack_ru_connector::catering::eligibility::{AnnualEvidence, Policy, Turnover, decide};
use aifina_tax::domain::pack::PackData;
use std::collections::BTreeMap;
type Row = BTreeMap<String, String>;
pub(super) fn one(mut rows: Vec<Row>) -> Result<Row> {
    if rows.len() != 1 {
        return Err(invalid("expected one scoped accounting record"));
    }
    rows.pop().ok_or_else(denied)
}
pub(super) async fn settings(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
    now: i64,
) -> Result<Value> {
    let row=one(db.rows("SELECT p.policy_jcs FROM fin_statutory_policy_version p JOIN core_organization g ON g.id=p.org_id WHERE p.org_id=$1 AND g.tenant_account_id=$2 AND p.valid_from<=$3 AND p.recorded_at<=$4 ORDER BY p.valid_from DESC,p.recorded_at DESC LIMIT 1",bind![ctx.org_id.as_str(),ctx.tenant_id.as_str(),date.to_string(),now]).await?)?;
    let v: Value = serde_json::from_str(&row["policy_jcs"]).map_err(invalid)?;
    Ok(v["catering"].clone())
}
pub(super) async fn pack(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
    region: &str,
) -> Result<(Policy, PackData)> {
    aifina_pack_ru_connector::catering::eligibility::load_release(
        db,
        &ctx.tenant_id,
        &ctx.org_id,
        date,
        region,
    )
    .await?
    .ok_or_else(|| invalid("missing active regional release"))
}
pub(super) async fn assess(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
    config: &Value,
    policy: &Policy,
    now: i64,
) -> Result<bool> {
    let year = i64::from(date.inner().year());
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    db.lock(org, &format!("catering.year.{year}")).await?;
    let period = format!("{}-Y", year - 1);
    let r = one(db
        .rows(
            include_str!("annual.sql"),
            bind![
                org,
                tenant,
                period,
                field(config, "annualSnapshotId")?,
                field(config, "filedRsvId")?
            ],
        )
        .await?)?;
    let totals: Value = serde_json::from_str(&r["annual"]).map_err(invalid)?;
    let rsv: Value = serde_json::from_str(&r["rsv"]).map_err(invalid)?;
    let evidence = AnnualEvidence {
        org: ctx.org_id.clone(),
        year: date.inner().year() - 1,
        region: field(config, "region")?.into(),
        income: serde_json::from_value(totals["income"].clone()).map_err(invalid)?,
        own_net: serde_json::from_value(totals["ownNet"].clone()).map_err(invalid)?,
        wage: serde_json::from_value(rsv["section3AverageWage"].clone()).map_err(invalid)?,
        sources: [r["annual_id"].clone(), r["rsv_id"].clone()],
    };
    let totals = one(db
        .rows(
            include_str!("turnover.sql"),
            bind![org, tenant, year, date.to_string(), policy.usn_limit()],
        )
        .await?)?;
    let money = |k: &str| {
        Ok::<_, ProblemDetails>(WireMoney::new(
            totals[k].parse().map_err(invalid)?,
            CurrencyCode::RUB,
        ))
    };
    let current = Turnover {
        income: money("income")?,
        usn_crossing: totals
            .get("crossing")
            .map(|day| {
                Ok::<_, ProblemDetails>((day.parse().map_err(invalid)?, money("at_crossing")?))
            })
            .transpose()?,
    };
    let d = decide(
        &ctx.org_id,
        date,
        Some(policy),
        Some(&evidence),
        Some(&current),
    )?;
    let eligible = d
        .eligible
        .ok_or_else(|| invalid("indeterminate catering eligibility"))?;
    let [base, regional] = d
        .digests
        .ok_or_else(|| invalid("missing pack provenance"))?;
    let command = if let Some(at) = d.switch {
        let r=one(db.rows("SELECT pack_data_jcs,manifest_jcs FROM tax_pack_install WHERE org_id=$1 AND tenant_id=$2 AND content_sha256=$3",bind![org,tenant,base.as_str()]).await?)?;
        let catalog = aifina_pack_ru_connector::RuVatPackConfig::from_installed_pack_data(
            &r["pack_data_jcs"],
            &r["manifest_jcs"],
        )?;
        let rate = field(config, "switchVatRate")?;
        let tag = catalog
            .kkt_1199
            .iter()
            .find(|t| t.vat_rate_code == rate)
            .ok_or_else(|| invalid("missing fiscal tag"))?;
        json!({"orgId":org,"effectiveDate":at,"tag1199":tag.code,"forceCloseShiftOn":at.checked_add_days(-1).map_err(invalid)?,"forceCloseShiftAtLocalTime":"23:59:55"})
    } else {
        Value::Null
    };
    let optional = |d: Option<BusinessDate>| d.map(|v| v.to_string()).unwrap_or_default();
    let saved = one(db
        .rows(
            include_str!("status.sql"),
            bind![
                ExtensionId::generate().to_string(),
                org,
                tenant,
                year,
                year - 1,
                evidence.region,
                evidence.sources[0].as_str(),
                evidence.sources[1].as_str(),
                evidence.income.minor,
                evidence.own_net.minor,
                evidence.wage.minor,
                base,
                regional,
                if eligible { "ELIGIBLE" } else { "INELIGIBLE" },
                optional(d.valid_through),
                optional(d.forecast),
                optional(d.switch)
            ],
        )
        .await?)?;
    if !command.is_null() {
        db.execute("INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES($1,$2,'catering.tax_delta',$3,'PENDING',$4,$4) ON CONFLICT(event_id) DO NOTHING",bind![saved["id"].as_str(),org,canonicalize_jcs_string(&command).map_err(invalid)?,now]).await?;
    }
    Ok(eligible)
}
