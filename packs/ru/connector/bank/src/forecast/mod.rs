//! Persist a calculated organization-wide snapshot and serve its immutable wire projection.
pub(crate) mod cockpit;
mod inputs;
mod terms;

use crate::{
    statement::StatementStore,
    storage::{Row, encode, encode_value, full_scope, optional_row, scope},
    treasury_requests::{field, invalid, parsed},
};
use aifina_core::{Money, PaymentId, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::QueryRequest;
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::forecast::{CashGapForecastEngine, CashGapForecastQuery};
use serde_json::{Value, json};

/// Command generating a new immutable treasury snapshot.
pub const GENERATE: &str = "treasury.cash_gap_forecast.generate";
/// Read the most recent snapshot for an exact date, currency and horizon.
pub const VIEW: &str = "treasury.cash_gap_forecast";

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

pub(crate) async fn generate(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    let q = validate(raw)?;
    let inputs = inputs::load(db, ctx, &q).await?;
    let result = CashGapForecastEngine::project(&ctx.org_id, &q, &inputs)?;
    let id = PaymentId::generate();
    let [low, median, high] = result
        .first_gap_days
        .map(|day| day.map(|d| d.to_string()).unwrap_or_default());
    let saved = db.execute(
        "INSERT INTO trs_cash_forecast_snap
        (org_id,id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,
         min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,first_gap_p10_day,
         first_gap_p50_day,first_gap_p90_day,daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULLIF($11,''),NULLIF($12,''),NULLIF($13,''),$14,$15,$16,$17)",
         vec![ctx.org_id.as_str().into(),id.as_str().into(),q.as_of_day.to_string().into(),
            i64::from(q.horizon_days).into(), q.currency.as_str().into(),result.free_cash_b0.minor.into(),
            result.ens_upcoming_reserve.minor.into(),result.min_balance.p10.minor.into(),
            result.min_balance.p50.minor.into(),result.min_balance.p90.minor.into(),
            low.into(),median.into(),high.into(),encode(&result.daily_series)?.into(),
            result.narrative_summary_ru.into(),encode(&result.drilldown_trace)?.into(),encode(&result.gap_cover_plan)?.into()]).await?;
    if saved != 1 {
        return Err(invalid("Forecast snapshot not stored"));
    }
    encode_value(&json!({"aggregateId":id}))
}

pub(crate) async fn read(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    let q = validate(raw)?;
    let row = optional_row(db,
        "SELECT id, CAST(free_cash_b0_minor AS TEXT) AS opening, CAST(ens_upcoming_reserve_minor AS TEXT) AS reserve,
         CAST(min_balance_p10_minor AS TEXT) AS low,CAST(min_balance_p50_minor AS TEXT) AS median,
         CAST(min_balance_p90_minor AS TEXT) AS high,first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,
         daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs
         FROM trs_cash_forecast_snap WHERE org_id=$1 AND currency_code=$2 AND as_of_day=$3 AND horizon_days=$4
         ORDER BY id DESC LIMIT 1",
        vec![ctx.org_id.as_str().into(),q.currency.as_str().into(),q.as_of_day.to_string().into(),i64::from(q.horizon_days).into()]
    ).await?.ok_or_else(|| ProblemDetails::from_code("aifina.treasury.forecast_missing","No forecast for these filters").with_status(404))?;
    let money =
        |key| -> Result<_, ProblemDetails> { Ok(WireMoney::new(number(&row, key)?, q.currency)) };
    let json = |key| {
        serde_json::from_str::<Value>(field(&row, key)?)
            .map_err(aifina_tax::adapters::storage::failure)
    };
    encode_value(&json!({
        "id":field(&row,"id")?, "asOfDay":q.as_of_day, "horizonDays":q.horizon_days,"currency":q.currency,
        "freeCashB0":money("opening")?, "ensUpcomingReserve":money("reserve")?,
        "minBalance":{"p10":money("low")?,"p50":money("median")?,"p90":money("high")?},
        "firstGapDays":[row.get("first_gap_p10_day"),row.get("first_gap_p50_day"),row.get("first_gap_p90_day")],
        "dailySeries":json("daily_series_jcs")?, "narrativeSummaryRu":field(&row,"narrative_summary_ru")?,
        "drilldownTrace":json("drilldown_trace_jcs")?, "gapCoverPlan":json("gap_cover_plan_jcs")?
    }))
}
