//! Thin HTTP adapter for month-close preflight (`GET /api/v1/ledger/periods/{periodId}/preflight`),
//! run history (`GET /api/v1/ledger/month-close/runs`), month-close run
//! (`POST /api/v1/ledger/month-close/run`), and host payroll handler wiring.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use aifina_config_payroll::adapters::PayrollHandler;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use aifina_ports::ports::payroll::PayrollCommandHandler;
use axum::{
    Router,
    body::Body,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response},
};

#[cfg(test)]
#[path = "month_close_tests.rs"]
mod tests;

/// Derives host-bound HR vault keys deterministically from the host external signing secret.
#[must_use]
pub(crate) fn build_payroll_handler(
    host_secret: &[u8; 32],
    egress: Option<Arc<dyn aifina_ports::EgressPort>>,
) -> Arc<dyn PayrollCommandHandler> {
    let handler = PayrollHandler::new(HrVaultKeys::derive_from_host_secret(host_secret));
    match egress {
        Some(port) => Arc::new(handler.with_egress(port)),
        None => Arc::new(handler),
    }
}

/// Mounts month-close HTTP routes onto `aifina-api`.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/api/v1/ledger/periods/{periodId}/preflight",
            get(handle_preflight),
        )
        .route("/api/v1/ledger/month-close/runs", get(handle_list_runs))
        .route("/api/v1/ledger/month-close/run", post(handle_run_close))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreflightQuery {
    #[serde(default)]
    book_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunsQuery {
    #[serde(default)]
    book_code: Option<String>,
    posting_period: String,
    #[serde(default)]
    close_run_id: Option<String>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

async fn handle_list_runs(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Query(q): Query<RunsQuery>,
) -> Response<Body> {
    let book = q.book_code.unwrap_or_else(|| "RSBU".to_owned());
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    match state
        .semantic_query
        .execute(
            &ctx.tenant_ctx,
            QueryRequest {
                view_key: "fin.month_close_run".to_owned(),
                filters: json!({ "bookCode": book, "postingPeriod": q.posting_period }),
                cursor: q.cursor,
                limit,
            },
        )
        .await
    {
        Ok(page) => {
            let data = if let Some(ref target_id) = q.close_run_id {
                let Some(found) = page
                    .data
                    .get("runs")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .find(|item| item.get("id").and_then(Value::as_str) == Some(target_id))
                    })
                    .cloned()
                else {
                    return jcs_problem_response(
                        &ProblemDetails::from_code(
                            "aifina.ledger.close_run_not_found",
                            format!(
                                "month-close run `{target_id}` not found for {book}/{}; active run is never substituted",
                                q.posting_period
                            ),
                        )
                        .with_status(404)
                        .with_correlation_id(ctx.tenant_ctx.correlation_id.to_string()),
                    );
                };
                json!({ "runs": [found] })
            } else {
                page.data
            };
            jcs_json_response(
                StatusCode::OK,
                &SuccessEnvelope {
                    data,
                    meta: ResponseMeta {
                        request_id: ctx.tenant_ctx.correlation_id.to_string(),
                        cmd_receipt_id: None,
                        idempotency_replayed: false,
                        policy_epoch: ctx.tenant_ctx.policy_epoch,
                        next_cursor: page.next_cursor,
                    },
                },
                &[],
            )
        }
        Err(p) => jcs_problem_response(&p),
    }
}

async fn handle_preflight(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(period_id): Path<String>,
    Query(q): Query<PreflightQuery>,
) -> Response<Body> {
    let book = q.book_code.unwrap_or_else(|| "RSBU".to_owned());
    match state
        .semantic_query
        .execute(
            &ctx.tenant_ctx,
            QueryRequest {
                view_key: "fin.month_close_preflight".to_owned(),
                filters: json!({ "bookCode": book, "postingPeriod": period_id }),
                cursor: None,
                limit: 1,
            },
        )
        .await
    {
        Ok(page) => jcs_json_response(
            StatusCode::OK,
            &SuccessEnvelope {
                data: page.data,
                meta: ResponseMeta {
                    request_id: ctx.tenant_ctx.correlation_id.to_string(),
                    cmd_receipt_id: None,
                    idempotency_replayed: false,
                    policy_epoch: ctx.tenant_ctx.policy_epoch,
                    next_cursor: page.next_cursor,
                },
            },
            &[],
        ),
        Err(p) => jcs_problem_response(&p),
    }
}

async fn release_pre_dispatch_claim(state: &Arc<ApiState>, ctx: &PipelineRequestContext) {
    let Some(claim) = ctx.idempotency_claim.as_ref() else {
        return;
    };
    if let Some(router) = &state.placement_router {
        let _ = router
            .release_idempotency_lease_tx1(
                &ctx.tenant_ctx,
                &state.admission_control,
                ctx.held_shared_pod_permit,
                &claim.idempotency_key,
                &claim.lease_token,
            )
            .await;
    } else {
        state.idempotency.release_lease(
            ctx.tenant_ctx.org_id.as_str(),
            &claim.command_key,
            &claim.idempotency_key,
            &claim.lease_token,
        );
    }
}

async fn handle_run_close(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    if !state.month_close_write_enabled.load(Ordering::Acquire) {
        release_pre_dispatch_claim(&state, &ctx).await;
        let read_hint = ctx.idempotency_claim.as_ref().map_or_else(
            || "/api/v1/ledger/month-close/runs".to_owned(),
            |c| format!("/api/v1/actions/{}/result", c.idempotency_key),
        );
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.ledger.close_intake_disabled",
                "month-close write entry is temporarily disabled; read existing outcome by key or run history",
            )
            .with_status(503)
            .with_hint(format!(
                "readPath={read_hint}; history=/api/v1/ledger/month-close/runs"
            ))
            .with_correlation_id(ctx.tenant_ctx.correlation_id.to_string()),
        );
    }
    if ctx.parsed_body.get("schemaVersion").and_then(Value::as_str) == Some("2")
        && let Some(claim) = ctx.idempotency_claim.as_ref()
    {
        let body_intent = ctx
            .parsed_body
            .get("intentKey")
            .and_then(Value::as_str)
            .unwrap_or("");
        if body_intent.is_empty() || body_intent != claim.idempotency_key {
            release_pre_dispatch_claim(&state, &ctx).await;
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.ledger.intent_key_mismatch",
                    "v2 consent snapshot intentKey must match Idempotency-Key header",
                )
                .with_status(422)
                .with_correlation_id(ctx.tenant_ctx.correlation_id.to_string()),
            );
        }
    }
    dispatch_idempotent_command(
        state,
        ctx,
        "ledger.month_close.run",
        StatusCode::CREATED,
        Clone::clone,
    )
    .await
}
