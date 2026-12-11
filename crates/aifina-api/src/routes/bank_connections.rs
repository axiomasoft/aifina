//! Authenticated bank CQRS routes and signed Proxyma ingress.
use super::personas::execute_query_view;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::jcs_problem_response,
};
use aifina_core::{PaymentId, ProblemDetails, TenantCtx};
use aifina_store_sqlite::engines::bank::{
    storage,
    webhook_verifier::{Notice, Verified, denied},
};
use axum::{
    Router,
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) const WEBHOOK: &str = "/api/v1/webhooks/bank/{provider}";
pub(crate) const QR: &str = "/api/v1/bank/sbp/qr";
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/bank/connections", get(connections))
        .route(QR, post(qr))
        .route(WEBHOOK, post(webhook))
}
#[utoipa::path(get,path="/api/v1/bank/connections",tag="bank",responses((status=200,description="Tenant bank connections")))]
pub(crate) async fn connections(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    execute_query_view(s, c, storage::CONNECTIONS, json!({})).await
}
#[utoipa::path(post,path="/api/v1/bank/sbp/qr",tag="bank",request_body=Object,params(("Idempotency-Key"=String,Header)),responses((status=202,description="Durable QR registration receipt")))]
pub(crate) async fn qr(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    enqueue(s, c, storage::QR).await
}
#[utoipa::path(post,path="/api/v1/webhooks/bank/{provider}",tag="bank",request_body=Object,params(("provider"=String,Path),("X-Proxyma-Signature"=String,Header)),responses((status=202,description="Verified statement notification queued"),(status=401,description="Invalid notification signature")))]
pub(crate) async fn webhook(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    enqueue(s, c, storage::NOTICE).await
}
pub(crate) async fn enqueue(s: Arc<ApiState>, c: PipelineRequestContext, cmd: &str) -> Response {
    let Some(runtime) = s.bank.clone() else {
        return jcs_problem_response(&super::bank_runtime::unavailable());
    };
    let Some(claim) = &c.idempotency_claim else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "missing bank delivery key",
        ));
    };
    let key = claim.idempotency_key.clone();
    let ctx = c.tenant_ctx.clone();
    let res = dispatch_idempotent_command(
        s.clone(),
        c,
        cmd,
        StatusCode::ACCEPTED,
        |_| json!({"status":"QUEUED"}),
    )
    .await;
    if res.status().is_success() {
        runtime.wake(s, ctx, key)
    }
    res
}
pub(crate) fn verify(
    state: &ApiState,
    ctx: &TenantCtx,
    provider: &str,
    headers: &mut HeaderMap,
    body: &mut Value,
) -> Result<Verified, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Event {
        connection_id: PaymentId,
        event_id: String,
    }
    let event: Event = serde_json::from_value(body.clone()).map_err(|_| denied())?;
    let notice = Notice {
        org_id: ctx.org_id.clone(),
        connection_id: event.connection_id,
        provider: provider.into(),
        event_id: event.event_id,
    };
    let key = state
        .bank
        .as_ref()
        .and_then(|b| b.keys.get(provider))
        .ok_or_else(denied)?;
    let signature = headers
        .get("X-Proxyma-Signature")
        .and_then(|h| h.to_str().ok())
        .ok_or_else(denied)?;
    let verified = notice.verify(key, signature)?;
    headers.insert(
        "Idempotency-Key",
        verified.idempotency_key().parse().map_err(|_| denied())?,
    );
    body.as_object_mut()
        .ok_or_else(denied)?
        .insert("provider".into(), json!(notice.provider));
    Ok(verified)
}
