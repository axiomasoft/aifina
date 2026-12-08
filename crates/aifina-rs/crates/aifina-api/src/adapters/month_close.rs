//! Thin HTTP adapter for month-close preflight (`GET /api/v1/ledger/periods/{periodId}/preflight`),
//! month-close run (`POST /api/v1/ledger/month-close/run`), and host payroll handler wiring.

use std::sync::Arc;

use aifina_config_payroll::adapters::PayrollHandler;
use aifina_config_payroll::application::hr::HrVaultKeys;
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
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response},
};

/// Derives host-bound HR vault keys deterministically from the host external signing secret.
#[must_use]
pub(crate) fn build_payroll_handler(host_secret: &[u8; 32]) -> Arc<dyn PayrollCommandHandler> {
    let derive = |tag: &[u8]| -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(host_secret);
        h.update(tag);
        h.finalize().into()
    };
    Arc::new(PayrollHandler::new(HrVaultKeys {
        bik_master: derive(b"aifina.payroll.bik_master.v1"),
        operational_dek: derive(b"aifina.payroll.op_dek.v1"),
        statutory_dek: derive(b"aifina.payroll.stat_dek.v1"),
    }))
}

/// Mounts month-close HTTP routes onto `aifina-api`.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/api/v1/ledger/periods/{periodId}/preflight",
            get(handle_preflight),
        )
        .route("/api/v1/ledger/month-close/run", post(handle_run_close))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreflightQuery {
    #[serde(default)]
    book_code: Option<String>,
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

async fn handle_run_close(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    dispatch_idempotent_command(
        state,
        ctx,
        "ledger.month_close.run",
        StatusCode::CREATED,
        Clone::clone,
    )
    .await
}
