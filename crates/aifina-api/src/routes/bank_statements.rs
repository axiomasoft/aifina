//! Bank routes share the native bridge's command and query registry.
pub(crate) mod attempts;
use super::{bank_connections::enqueue, personas::execute_query_view};
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::jcs_problem_response,
};
use aifina_core::{PaymentId, ProblemDetails};
use aifina_treasury::adapters::bank::statement;
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const SYNC: &str = "/api/v1/bank/connections/{conn_id}/sync";
const IMPORT: &str = "/api/v1/bank/statements/import-file";
const LIST: &str = "/api/v1/bank/transactions";
const CATEGORIZE: &str = "/api/v1/bank/transactions/{tx_id}/categorize";
const ARTICLE_REVISE: &str = "/api/v1/bank/transactions/{tx_id}/article";
const MOVEMENTS: &str = "/api/v1/bank/statements/movements";
const DISPUTES: &str = "/api/v1/bank/statements/disputes";
const DISPUTE_GET: &str = "/api/v1/bank/statements/disputes/{dispute_id}";
const DISPUTE_DECIDE: &str = "/api/v1/bank/statements/disputes/{dispute_id}/decide";

pub(crate) fn ability(method: &str, path: &str) -> Option<&'static str> {
    super::scenario::ability(method, path)
        .or_else(|| attempts::ability(method, path))
        .or(match (method, path) {
            ("POST", SYNC | IMPORT | DISPUTES) => Some("bank.statement.import_match"),
            (
                "POST",
                CATEGORIZE | ARTICLE_REVISE | DISPUTE_DECIDE | super::bank_acquiring::RECONCILE,
            ) => Some("bank.statement.post"),
            ("GET", LIST | MOVEMENTS | DISPUTE_GET | super::bank_acquiring::BATCH) => {
                Some("bank.statement.read")
            }
            _ => None,
        })
}
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(SYNC, post(sync))
        .route(IMPORT, post(import_file))
        .route(LIST, get(transactions))
        .route(CATEGORIZE, post(categorize))
        .route(ARTICLE_REVISE, post(revise_article))
        .route(MOVEMENTS, get(movements))
        .route(DISPUTES, post(open_dispute))
        .route(DISPUTE_GET, get(read_dispute))
        .route(DISPUTE_DECIDE, post(decide_dispute))
        .merge(attempts::router())
}

pub(crate) fn bind_path(
    ctx: &mut PipelineRequestContext,
    key: &str,
    id: PaymentId,
) -> Result<(), ProblemDetails> {
    if ctx.parsed_body.is_null() {
        ctx.parsed_body = json!({});
    }
    let body = ctx.parsed_body.as_object_mut().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "expected bank command object",
        )
        .with_status(422)
    })?;
    if body.insert(key.into(), json!(id)).is_some() {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "bank resource ID supplied twice",
        )
        .with_status(422));
    }
    Ok(())
}

#[utoipa::path(post,path="/api/v1/bank/connections/{conn_id}/sync", operation_id="bank_connection_sync",tag="bank",request_body(content=Object,description="account20 and inclusive period {start,end}"),params(("conn_id"=String,Path),("Idempotency-Key"=String,Header)),responses((status=202,description="Statement pull queued")))]
pub(crate) async fn sync(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    if let Err(e) = bind_path(&mut ctx, "connectionId", id) {
        return jcs_problem_response(&e);
    }
    enqueue(state, ctx, statement::SYNC).await
}

#[utoipa::path(post,path="/api/v1/bank/statements/import-file",tag="bank",request_body(content=Object,description="connectionId, format (CLIENT_BANK or CAMT), period {start,end}, fileBase64"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Per-account import receipts and unknown accounts")))]
pub(crate) async fn import_file(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(state, ctx, statement::IMPORT, StatusCode::OK, |_| json!({})).await
}

#[utoipa::path(get,path="/api/v1/bank/transactions",tag="bank",responses((status=200,description="Organization statement transactions")))]
pub(crate) async fn transactions(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    execute_query_view(state, ctx, statement::TRANSACTIONS, json!({})).await
}

#[utoipa::path(post,path="/api/v1/bank/transactions/{tx_id}/categorize",tag="bank",params(("tx_id"=String,Path),("Idempotency-Key"=String,Header)),responses((status=200,description="Accounting draft bound to the source entry")))]
pub(crate) async fn categorize(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    if let Err(e) = bind_path(&mut ctx, "txId", id.clone()) {
        return jcs_problem_response(&e);
    }
    let prediction = aifina_treasury::adapters::bank::model::Prediction::request(
        state.semantic_query.as_ref(),
        &ctx.tenant_ctx,
        &id,
    )
    .await;
    let command =
        dispatch_idempotent_command(state, ctx, statement::CATEGORIZE, StatusCode::OK, |_| {
            json!({})
        });
    match prediction {
        Some(prediction) => prediction.run(command).await,
        None => command.await,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MovementsQuery {
    account_id: String,
    start: String,
    end: String,
    #[serde(default)]
    expected_snapshot_version: Option<u64>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    focus_tx_id: Option<String>,
    #[serde(default)]
    include_sources: Option<bool>,
}

/// Scoped statement movement history with append-only source provenance.
pub(crate) async fn movements(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Query(q): Query<MovementsQuery>,
) -> Response {
    let mut filters = json!({
        "accountId": q.account_id,
        "period": { "start": q.start, "end": q.end },
    });
    if let Some(obj) = filters.as_object_mut() {
        if let Some(v) = q.expected_snapshot_version {
            obj.insert("expectedSnapshotVersion".into(), json!(v));
        }
        if let Some(c) = q.cursor {
            obj.insert("cursor".into(), json!(c));
        }
        if let Some(l) = q.limit {
            obj.insert("limit".into(), json!(l));
        }
        if let Some(f) = q.focus_tx_id {
            obj.insert("focusTxId".into(), json!(f));
        }
        if let Some(s) = q.include_sources {
            obj.insert("includeSources".into(), json!(s));
        }
    }
    execute_query_view(state, ctx, statement::MOVEMENTS, filters).await
}

/// Open a durable dispute record bound to a staged source line.
pub(crate) async fn open_dispute(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(state, ctx, statement::DISPUTE_OPEN, StatusCode::OK, |_| {
        json!({})
    })
    .await
}

/// Read a single dispute record within the authenticated organization and role.
pub(crate) async fn read_dispute(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    execute_query_view(
        state,
        ctx,
        statement::DISPUTE_READ,
        json!({ "disputeId": id }),
    )
    .await
}

/// Append a human-authored article revision without mutating the bank fact or creating a draft.
pub(crate) async fn revise_article(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    if let Err(e) = bind_path(&mut ctx, "txId", id) {
        return jcs_problem_response(&e);
    }
    dispatch_idempotent_command(
        state,
        ctx,
        statement::ARTICLE_REVISE,
        StatusCode::OK,
        |_| json!({}),
    )
    .await
}

/// Apply an append-only human decision to an existing dispute record.
pub(crate) async fn decide_dispute(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    if let Err(e) = bind_path(&mut ctx, "disputeId", id) {
        return jcs_problem_response(&e);
    }
    dispatch_idempotent_command(
        state,
        ctx,
        statement::DISPUTE_DECIDE,
        StatusCode::OK,
        |_| json!({}),
    )
    .await
}
