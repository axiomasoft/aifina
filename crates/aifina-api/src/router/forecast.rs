//! Read a previously generated forecast with typed URL parameters.
use super::ApiState;
use crate::{middleware::PipelineRequestContext, wire::jcs_problem_response};
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use aifina_treasury::forecast::CashGapForecastQuery;
use axum::{
    extract::{Extension, Query, State, rejection::QueryRejection},
    http::StatusCode,
    response::Response,
};
use std::sync::Arc;

#[utoipa::path(get,path="/api/v1/treasury/forecast",operation_id="get_cash_gap_forecast",tag="treasury",
    params(("asOfDay"=String,Query,description="Closing business date (YYYY-MM-DD)"),
           ("horizonDays"=u8,Query,description="Forecast horizon, 30 or 90 calendar days"),
           ("currency"=String,Query,description="ISO 4217 currency code")),
    responses((status=200,description="Saved daily quantiles, tax reserve, source trace and cover plan with decimal-string money"),
              (status=404,description="No snapshot for the requested filters"),(status=422,description="Invalid forecast filters")))]
pub(crate) async fn read(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    query: Result<Query<CashGapForecastQuery>, QueryRejection>,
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
        aifina_store_sqlite::engines::bank::forecast::GENERATE,
        StatusCode::CREATED,
    )
    .await
}
