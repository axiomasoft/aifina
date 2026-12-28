//! HTTP routes for warehouse stock balances, lot movements (`L50a` / `Z216`),
//! and stocktake commission queue/lifecycle (`L58` / `Z224`).
//!
//! Enforces live ability checks (`inventory.stock.read`, `inventory.stocktake.record`,
//! `inventory.stocktake.approve_writeoff`, separate `doc.primary.read` for `canReadSourceBasis`),
//! organization & direction scope isolation, post-read revocation check, idempotent command dispatch,
//! and `private, no-store`.

use std::sync::Arc;

use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_ports::QueryRequest;

pub(crate) const STK_OPEN: &str = "inventory.stocktake.open";
pub(crate) const STK_RECORD: &str = "inventory.stocktake.record";
pub(crate) const STK_RETURN: &str = "inventory.stocktake.return";
pub(crate) const STK_APPROVE: &str = "inventory.stocktake.approve_writeoff";
const STK_GET: &str = "inventory.stocktake.get";
const STK_LIST: &str = "inventory.stocktake.list";
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::{Response, StatusCode};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use super::admin_access::permits_live;
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::{ApiState, dispatch_idempotent_command};
use crate::wire::{jcs_json_response, jcs_problem_response};

fn no_store_headers() -> Vec<(&'static str, String)> {
    vec![("cache-control", "private, no-store".to_owned())]
}

fn denied(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail)
        .with_status(403)
        .with_retryable(false)
}

fn invalid_input(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail)
        .with_status(422)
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

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StocktakesQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub warehouse_id: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

fn check_ability_live(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    ability: &str,
    now: i64,
) -> Result<u64, ProblemDetails> {
    let snap = state
        .authz
        .compile_snapshot_for_ctx(ctx, now)
        .map_err(|_| denied("Assignment expired or revoked"))?;
    if !permits_live(state, ctx, ability, now) {
        return Err(denied(&format!("Missing {ability} ability")));
    }
    Ok(snap.rules_version)
}

fn check_stock_access(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    now: i64,
) -> Result<u64, ProblemDetails> {
    check_ability_live(state, ctx, "inventory.stock.read", now)
}

async fn execute_stock_query(
    state: Arc<ApiState>,
    pctx: PipelineRequestContext,
    view_key: &str,
    filters: Value,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now_start = current_epoch_secs(&state);
    let epoch_start = match check_stock_access(&state, &pctx.tenant_ctx, now_start) {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };
    let mut ctx = pctx.tenant_ctx.clone();
    ctx.policy_epoch = epoch_start;
    let page = match state
        .semantic_query
        .execute(
            &ctx,
            QueryRequest {
                view_key: view_key.to_owned(),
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

fn bind_stocktake_id(
    pctx: &mut PipelineRequestContext,
    path_id: &str,
) -> Result<(), ProblemDetails> {
    let parsed = PrefixedUlid::parse(path_id)
        .map_err(|_| invalid_input("Invalid stocktakeId path parameter"))?;
    let obj = pctx
        .parsed_body
        .as_object_mut()
        .ok_or_else(|| invalid_input("Expected JSON object body"))?;
    if let Some(existing) = obj.get("stocktakeId").and_then(Value::as_str)
        && existing != parsed.as_str()
    {
        return Err(invalid_input("stocktakeId conflicts with path parameter"));
    }
    obj.insert("stocktakeId".to_owned(), json!(parsed.as_str()));
    Ok(())
}

async fn dispatch_stocktake_command(
    state: Arc<ApiState>,
    mut pctx: PipelineRequestContext,
    ability: &str,
    command_key: &str,
    ok_status: StatusCode,
    path_id: Option<&str>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let now_start = current_epoch_secs(&state);
    let epoch_start = match check_ability_live(&state, &pctx.tenant_ctx, ability, now_start) {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p.with_correlation_id(corr)),
    };
    if let Some(id) = path_id
        && let Err(p) = bind_stocktake_id(&mut pctx, id)
    {
        return jcs_problem_response(&p.with_correlation_id(corr));
    }
    pctx.tenant_ctx.policy_epoch = epoch_start;
    dispatch_idempotent_command(state, pctx, command_key, ok_status, Clone::clone).await
}

async fn handle_balances(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<BalancesQuery>,
) -> Response<Body> {
    let filters = json!({
        "warehouseId": q.warehouse_id.unwrap_or_default(),
        "directionId": q.direction_id.unwrap_or_default(),
        "cursor": q.cursor.unwrap_or_default(),
        "limit": q.limit.unwrap_or(50).clamp(1, 100),
    });
    execute_stock_query(state, pctx, "inventory.balances", filters).await
}

async fn handle_lot_moves(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(lot_id): AxumPath<String>,
    Query(q): Query<LotMovesQuery>,
) -> Response<Body> {
    let now_start = current_epoch_secs(&state);
    let can_read_basis = permits_live(&state, &pctx.tenant_ctx, "doc.primary.read", now_start);
    let filters = json!({
        "lotId": lot_id,
        "warehouseId": q.warehouse_id.unwrap_or_default(),
        "directionId": q.direction_id.unwrap_or_default(),
        "canReadSourceBasis": can_read_basis,
        "cursor": q.cursor.unwrap_or_default(),
        "limit": q.limit.unwrap_or(50).clamp(1, 100),
    });
    execute_stock_query(state, pctx, "inventory.lot.moves", filters).await
}

async fn handle_stocktakes_list(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<StocktakesQuery>,
) -> Response<Body> {
    let filters = json!({
        "status": q.status.unwrap_or_default(),
        "warehouseId": q.warehouse_id.unwrap_or_default(),
        "cursor": q.cursor.unwrap_or_default(),
        "limit": q.limit.unwrap_or(50).clamp(1, 100),
    });
    execute_stock_query(state, pctx, STK_LIST, filters).await
}

async fn handle_stocktake_get(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(stocktake_id): AxumPath<String>,
) -> Response<Body> {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    let parsed = match PrefixedUlid::parse(&stocktake_id) {
        Ok(id) => id,
        Err(_) => {
            return jcs_problem_response(
                &invalid_input("Invalid stocktakeId path parameter").with_correlation_id(corr),
            );
        }
    };
    execute_stock_query(
        state,
        pctx,
        STK_GET,
        json!({"stocktakeId": parsed.as_str()}),
    )
    .await
}

async fn handle_stocktake_open(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    dispatch_stocktake_command(state, pctx, STK_RECORD, STK_OPEN, StatusCode::CREATED, None).await
}

async fn handle_stocktake_record(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(stocktake_id): AxumPath<String>,
) -> Response<Body> {
    dispatch_stocktake_command(
        state,
        pctx,
        STK_RECORD,
        STK_RECORD,
        StatusCode::OK,
        Some(&stocktake_id),
    )
    .await
}

async fn handle_stocktake_return(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(stocktake_id): AxumPath<String>,
) -> Response<Body> {
    dispatch_stocktake_command(
        state,
        pctx,
        STK_APPROVE,
        STK_RETURN,
        StatusCode::OK,
        Some(&stocktake_id),
    )
    .await
}

async fn handle_stocktake_approve(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(stocktake_id): AxumPath<String>,
) -> Response<Body> {
    dispatch_stocktake_command(
        state,
        pctx,
        STK_APPROVE,
        STK_APPROVE,
        StatusCode::OK,
        Some(&stocktake_id),
    )
    .await
}

/// Mounts inventory balances, lot movements, and stocktake queue/lifecycle routes.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/inventory/balances", get(handle_balances))
        .route(
            "/api/v1/inventory/lots/{lotId}/moves",
            get(handle_lot_moves),
        )
        .route(
            "/api/v1/inventory/stocktakes",
            get(handle_stocktakes_list).post(handle_stocktake_open),
        )
        .route(
            "/api/v1/inventory/stocktakes/{stocktakeId}",
            get(handle_stocktake_get),
        )
        .route(
            "/api/v1/inventory/stocktakes/{stocktakeId}/record",
            post(handle_stocktake_record),
        )
        .route(
            "/api/v1/inventory/stocktakes/{stocktakeId}/return",
            post(handle_stocktake_return),
        )
        .route(
            "/api/v1/inventory/stocktakes/{stocktakeId}/approve",
            post(handle_stocktake_approve),
        )
}
