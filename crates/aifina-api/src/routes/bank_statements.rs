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
    extract::{Extension, Path, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde_json::json;
use std::sync::Arc;

const SYNC: &str = "/api/v1/bank/connections/{conn_id}/sync";
const IMPORT: &str = "/api/v1/bank/statements/import-file";
const LIST: &str = "/api/v1/bank/transactions";
const CATEGORIZE: &str = "/api/v1/bank/transactions/{tx_id}/categorize";

pub(crate) fn ability(method: &str, path: &str) -> Option<&'static str> {
    super::scenario::ability(method, path)
        .or_else(|| attempts::ability(method, path))
        .or(match (method, path) {
            ("POST", SYNC | IMPORT) => Some("bank.statement.import_match"),
            ("POST", CATEGORIZE | super::bank_acquiring::RECONCILE) => Some("bank.statement.post"),
            ("GET", LIST | super::bank_acquiring::BATCH) => Some("bank.statement.read"),
            _ => None,
        })
}
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(SYNC, post(sync))
        .route(IMPORT, post(import_file))
        .route(LIST, get(transactions))
        .route(CATEGORIZE, post(categorize))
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
