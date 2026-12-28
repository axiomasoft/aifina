//! Persist a calculated organization-wide snapshot and serve its immutable wire projection.
pub mod cockpit;
pub mod completeness;
mod day_composition;
mod inputs;
mod terms;

use super::helpers::{
    Row, encode, encode_value, field, full_scope, invalid, optional_row, parsed, scope,
};
use crate::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, query::CashGapForecastReadQuery,
    query::WorkCalendar, tax_piggy_bank::ScheduledOutflow,
};
use aifina_core::{BusinessDate, Money, PaymentId, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::{DualDbSqlTx, QueryRequest};
use serde_json::{Value, json};

/// Command generating a new immutable treasury snapshot.
pub const GENERATE: &str = "treasury.cash_gap_forecast.generate";
/// Read the most recent snapshot for an exact date, currency and horizon.
pub const VIEW: &str = "treasury.cash_gap_forecast";

/// Jurisdiction-specific calendar and tax-obligation adjustments for cash-gap forecasting.
pub trait ForecastTaxRules: Sync {
    /// Jurisdiction code these rules and the forecast inputs are written for.
    fn jurisdiction(&self) -> &'static str;
    /// Classify a production calendar day kind (`WORKING` vs non-working).
    fn is_working(&self, day_kind: &str) -> Result<bool, ProblemDetails>;
    /// Compute remaining unpaid tax obligation after reserved credits.
    fn outstanding_tax(
        &self,
        obligation: Money,
        reserved_minor: i64,
    ) -> Result<Money, ProblemDetails>;
    /// Verify that a scheduled tax outflow falls on a valid payment workday within the horizon.
    fn verify_due(
        &self,
        calendar: &WorkCalendar,
        first: BusinessDate,
        end: BusinessDate,
        row: &ScheduledOutflow,
    ) -> Result<(), ProblemDetails>;
}

fn validate(raw: &str) -> Result<CashGapForecastQuery, ProblemDetails> {
    let query = serde_json::from_str(raw).map_err(invalid)?;
    QueryRequest::try_from(&query)?;
    Ok(query)
}

fn authorized(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    full_scope(ctx)?;
    if !ctx.read_sensitive {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Forecast includes sensitive organization-wide cash flows",
        )
        .with_status(403));
    }
    Ok(())
}

fn number(row: &Row, key: &str) -> Result<i64, ProblemDetails> {
    parsed(row, key)
}

/// Generate and persist an immutable cash-gap forecast snapshot.
pub async fn generate(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    let q = validate(raw)?;
    let inputs = inputs::load(db, ctx, &q, bank_ledger_account, rules).await?;
    let result = CashGapForecastEngine::project(&ctx.org_id, &q, &inputs)?;
    let id = PaymentId::generate();
    let [low, median, high] = result
        .first_gap_days
        .map(|day| day.map(|d| d.to_string()).unwrap_or_default());
    let saved = db
        .execute(
            "INSERT INTO trs_cash_forecast_snap
            (org_id,id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,
             min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,first_gap_p10_day,
             first_gap_p50_day,first_gap_p90_day,daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULLIF($11,''),NULLIF($12,''),NULLIF($13,''),$14,$15,$16,$17)",
            vec![
                ctx.org_id.as_str().into(),
                id.as_str().into(),
                q.as_of_day.to_string().into(),
                i64::from(q.horizon_days).into(),
                q.currency.as_str().into(),
                result.free_cash_b0.minor.into(),
                result.ens_upcoming_reserve.minor.into(),
                result.min_balance.p10.minor.into(),
                result.min_balance.p50.minor.into(),
                result.min_balance.p90.minor.into(),
                low.into(),
                median.into(),
                high.into(),
                encode(&result.daily_series)?.into(),
                result.narrative_summary_ru.into(),
                encode(&result.drilldown_trace)?.into(),
                encode(&result.gap_cover_plan)?.into(),
            ],
        )
        .await?;
    if saved != 1 {
        return Err(invalid("Forecast snapshot not stored"));
    }
    encode_value(&json!({"aggregateId":id}))
}

fn validate_read(raw: &str) -> Result<CashGapForecastReadQuery, ProblemDetails> {
    let query = serde_json::from_str::<CashGapForecastReadQuery>(raw).map_err(invalid)?;
    QueryRequest::try_from(&query)?;
    Ok(query)
}

fn minimum_day_from_series(series: &Value) -> Option<String> {
    let items = series.as_array()?;
    let mut best: Option<(i64, String)> = None;
    for row in items {
        let day = row.get("day").and_then(Value::as_str)?;
        let minor = row
            .pointer("/p50/minor")
            .and_then(Value::as_str)?
            .parse::<i64>()
            .ok()?;
        let replace = match &best {
            None => true,
            Some((best_minor, best_day)) => {
                minor < *best_minor || (minor == *best_minor && day < best_day.as_str())
            }
        };
        if replace {
            best = Some((minor, day.to_owned()));
        }
    }
    best.map(|(_, day)| day)
}

/// Read the latest or pinned persisted forecast snapshot matching `raw`.
pub async fn read(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    let q = validate_read(raw)?;
    let (sql, mut params) = (
        "SELECT id, CAST(free_cash_b0_minor AS TEXT) AS opening, CAST(ens_upcoming_reserve_minor AS TEXT) AS reserve,
         CAST(min_balance_p10_minor AS TEXT) AS low,CAST(min_balance_p50_minor AS TEXT) AS median,
         CAST(min_balance_p90_minor AS TEXT) AS high,first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,
         daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs
         FROM trs_cash_forecast_snap WHERE org_id=$1 AND currency_code=$2 AND as_of_day=$3 AND horizon_days=$4",
        vec![
            ctx.org_id.as_str().into(),
            q.currency.as_str().into(),
            q.as_of_day.to_string().into(),
            i64::from(q.horizon_days).into(),
        ],
    );
    let sql = if let Some(snapshot_id) = q.snapshot_id.as_deref() {
        params.push(snapshot_id.into());
        format!("{sql} AND id=$5 LIMIT 1")
    } else {
        format!("{sql} ORDER BY id DESC LIMIT 1")
    };
    let row = optional_row(db, &sql, params)
        .await?
        .map(|r| r.to_text_map())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.forecast_missing",
                "No forecast for these filters",
            )
            .with_status(404)
        })?;
    let money =
        |key| -> Result<_, ProblemDetails> { Ok(WireMoney::new(number(&row, key)?, q.currency)) };
    let json = |key| serde_json::from_str::<Value>(field(&row, key)?).map_err(invalid);
    let daily_series = json("daily_series_jcs")?;
    let minimum_day = minimum_day_from_series(&daily_series);
    let mut out = json!({
        "id": field(&row, "id")?,
        "orgId": ctx.org_id,
        "permissionsVersion": format!("p{}", ctx.policy_epoch),
        "policyEpoch": ctx.policy_epoch,
        "freshness": format!("{}T23:59:59Z", q.as_of_day),
        "asOfDay": q.as_of_day,
        "horizonDays": q.horizon_days,
        "currency": q.currency,
        "freeCashB0": money("opening")?,
        "ensUpcomingReserve": money("reserve")?,
        "minBalance": {"p10": money("low")?, "p50": money("median")?, "p90": money("high")?},
        "firstGapDays": [row.get("first_gap_p10_day"), row.get("first_gap_p50_day"), row.get("first_gap_p90_day")],
        "dailySeries": daily_series,
        "narrativeSummaryRu": field(&row, "narrative_summary_ru")?,
        "drilldownTrace": json("drilldown_trace_jcs")?,
        "gapCoverPlan": json("gap_cover_plan_jcs")?
    });
    if let (Some(obj), Some(day)) = (out.as_object_mut(), minimum_day) {
        obj.insert("minimumDay".into(), json!(day));
    }
    encode_value(&out)
}

pub use day_composition::{
    DayCompositionQuery, ForecastReadProfile, export_day_composition, read_day_composition,
    read_for_profile,
};

#[cfg(test)]
#[path = "day_composition_tests.rs"]
mod day_composition_tests;
