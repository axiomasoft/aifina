//! Read a previously generated forecast with typed URL parameters.
use super::ApiState;
use crate::{middleware::PipelineRequestContext, wire::jcs_problem_response};
use axum::{
    extract::{Extension, Query, State, rejection::QueryRejection},
    http::StatusCode,
    response::Response,
};
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use std::sync::Arc;
use aifina_treasury::{
    adapters::sql::forecast::DayCompositionQuery, forecast::query::CashGapForecastReadQuery,
};

#[utoipa::path(get,path="/api/v1/treasury/forecast",operation_id="get_cash_gap_forecast",tag="treasury",
    params(("asOfDay"=String,Query,description="Closing business date (YYYY-MM-DD)"),
           ("horizonDays"=u8,Query,description="Forecast horizon, 30 or 90 calendar days"),
           ("currency"=String,Query,description="ISO 4217 currency code"),
           ("snapshotId"=Option<String>,Query,description="Optional pinned immutable snapshot ID")),
    responses((status=200,description="Saved daily quantiles, tax reserve, source trace and cover plan with decimal-string money"),
              (status=404,description="No snapshot for the requested filters"),(status=422,description="Invalid forecast filters")))]
pub(crate) async fn read(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    query: Result<Query<CashGapForecastReadQuery>, QueryRejection>,
) -> Response {
    let request = query
        .map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422)
        })
        .and_then(|Query(q)| QueryRequest::try_from(&q));
    let request = match request {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&e),
    };
    crate::routes::personas::execute_query(state, ctx, request).await
}

#[utoipa::path(get,path="/api/v1/treasury/forecast/day-composition",operation_id="get_cash_gap_forecast_day_composition",tag="treasury",
    params(("asOfDay"=String,Query,description="Closing business date (YYYY-MM-DD)"),
           ("horizonDays"=u8,Query,description="Forecast horizon, 30 or 90 calendar days"),
           ("currency"=String,Query,description="ISO 4217 currency code"),
           ("day"=String,Query,description="Target calendar day to expand (YYYY-MM-DD)"),
           ("snapshotId"=Option<String>,Query,description="Pinned snapshot ID (required when offset > 0)"),
           ("expectedOrgId"=Option<String>,Query,description="Optional expected tenant org ID"),
           ("expectedPolicyEpoch"=Option<u64>,Query,description="Optional expected policy epoch"),
           ("expectedScope"=Option<String>,Query,description="Optional expected visibility scope"),
           ("expectedPurpose"=Option<String>,Query,description="Optional expected read purpose (cash_day_composition)"),
           ("expectedScenario"=Option<String>,Query,description="Optional expected scenario (p50)"),
           ("offset"=Option<usize>,Query,description="Zero-based page offset"),
           ("limit"=Option<usize>,Query,description="Page size (1..=500)")),
    responses((status=200,description="Pinned day composition page with reconciliation totals"),
              (status=403,description="Access denied or scope/epoch mismatch"),
              (status=404,description="Snapshot or requested day not found"),
              (status=409,description="Pinned snapshot version changed"),
              (status=422,description="Invalid query or missing snapshotId on continuation")))]
pub(crate) async fn day_composition(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    query: Result<Query<DayCompositionQuery>, QueryRejection>,
) -> Response {
    let request = query
        .map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422)
        })
        .and_then(|Query(q)| QueryRequest::try_from(&q));
    let request = match request {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&e),
    };
    crate::routes::personas::execute_query(state, ctx, request).await
}

#[utoipa::path(post,path="/api/v1/treasury/forecast",operation_id="generate_cash_gap_forecast",tag="treasury",
    params(("Idempotency-Key"=String,Header)),request_body(content=Object,
    description="asOfDay, horizonDays (30 or 90), currency"),
    responses((status=201,description="Immutable forecast snapshot ID"),(status=409,description="Required source data unavailable")))]
pub(crate) async fn generate(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    crate::routes::treasury::command(
        state,
        ctx,
        aifina_treasury::adapters::sql::forecast::GENERATE,
        StatusCode::CREATED,
    )
    .await
}
