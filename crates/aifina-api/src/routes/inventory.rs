//! Read-only HTTP routes for warehouse stock balances and lot movements (`L50a` / `Z216`).
//!
//! Enforces live `inventory.stock.read` (and separate `doc.primary.read` for `canReadSourceBasis`),
//! organization & direction scope isolation, post-read revocation check, and `private, no-store`.

use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::{Response, StatusCode};
use axum::routing::get;
use serde::Deserialize;
use serde_json::json;

use super::admin_access::permits_live;
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

fn no_store_headers() -> Vec<(&'static str, String)> {
    vec![("cache-control", "private, no-store".to_owned())]
}

fn denied(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail)
        .with_status(403)
        .with_retryable(false)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BalancesQuery {
    #[serde(default)]
    pub warehouse_id: Option<String>,
    #[serde(default)]
    pub direction_id: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LotMovesQuery {
    #[serde(default)]
    pub warehouse_id: Option<String>,
    #[serde(default)]
    pub direction_id: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

fn check_stock_access(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    now: i64,
) -> Result<u64, ProblemDetails> {
    let snap = state
        .authz
        .compile_snapshot_for_ctx(ctx, now)
        .map_err(|_| denied("Assignment expired or revoked"))?;
    if !permits_live(state, ctx, "inventory.stock.read", now) {
        return Err(denied("Missing inventory.stock.read ability"));
    }
    Ok(snap.rules_version)
}

async fn handle_balances(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<BalancesQuery>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now_start = current_epoch_secs(&state);
    let epoch_start = match check_stock_access(&state, &pctx.tenant_ctx, now_start) {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };
    let mut ctx = pctx.tenant_ctx.clone();
    ctx.policy_epoch = epoch_start;
    let filters = json!({
        "warehouseId": q.warehouse_id.unwrap_or_default(),
        "directionId": q.direction_id.unwrap_or_default(),
        "cursor": q.cursor.unwrap_or_default(),
        "limit": q.limit.unwrap_or(50).clamp(1, 100),
    });
    let page = match state
        .semantic_query
        .execute(
            &ctx,
            QueryRequest {
                view_key: "inventory.balances".to_owned(),
                filters,
                cursor: None,
                limit: 100,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };
    let now_end = current_epoch_secs(&state);
    match check_stock_access(&state, &pctx.tenant_ctx, now_end) {
        Ok(epoch_end) if epoch_end == epoch_start => {
            jcs_json_response(StatusCode::OK, &page.data, &no_store_headers())
        }
        _ => jcs_problem_response(
            &denied("Assignment changed or revoked during read").with_correlation_id(corr),
        ),
    }
}

async fn handle_lot_moves(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(lot_id): AxumPath<String>,
    Query(q): Query<LotMovesQuery>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now_start = current_epoch_secs(&state);
    let epoch_start = match check_stock_access(&state, &pctx.tenant_ctx, now_start) {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };
    let can_read_basis = permits_live(&state, &pctx.tenant_ctx, "doc.primary.read", now_start);
    let mut ctx = pctx.tenant_ctx.clone();
    ctx.policy_epoch = epoch_start;
    let filters = json!({
        "lotId": lot_id,
        "warehouseId": q.warehouse_id.unwrap_or_default(),
        "directionId": q.direction_id.unwrap_or_default(),
        "canReadSourceBasis": can_read_basis,
        "cursor": q.cursor.unwrap_or_default(),
        "limit": q.limit.unwrap_or(50).clamp(1, 100),
    });
    let page = match state
        .semantic_query
        .execute(
            &ctx,
            QueryRequest {
                view_key: "inventory.lot.moves".to_owned(),
                filters,
                cursor: None,
                limit: 100,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };
    let now_end = current_epoch_secs(&state);
    match check_stock_access(&state, &pctx.tenant_ctx, now_end) {
        Ok(epoch_end) if epoch_end == epoch_start => {
            jcs_json_response(StatusCode::OK, &page.data, &no_store_headers())
        }
        _ => jcs_problem_response(
            &denied("Assignment changed or revoked during read").with_correlation_id(corr),
        ),
    }
}

/// Mounts read-only inventory balance and lot-movement routes.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/inventory/balances", get(handle_balances))
        .route(
            "/api/v1/inventory/lots/{lotId}/moves",
            get(handle_lot_moves),
        )
}
