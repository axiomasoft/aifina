//! Sibling-only saga boundary. Its writer validates the durable plan before receipt replay.
use crate::{
    ApiState,
    idempotency::validate_idempotency_key,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_bridges::flexcrm::{
    deal::invalid,
    saga::{Step, Subject},
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt};
use aifina_store_sqlite::{
    adapters::scenario::flexcrm as saga, standalone_db_opener::SqliteLifecycleHost,
};
use axum::{
    Router,
    extract::{Extension, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
};
use serde_json::{Value, json};
use std::sync::Arc;

const STEP: &str = "/api/v1/seams/flexcrm/sagas/step";
const COMPENSATE: &str = "/api/v1/seams/flexcrm/sagas/compensate";
pub(crate) fn command(path: &str) -> Option<&'static str> {
    match path {
        STEP => Some(saga::STEP),
        COMPENSATE => Some(saga::COMPENSATE),
        _ => None,
    }
}
pub(super) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(STEP, post(step))
        .route(COMPENSATE, post(compensate))
}
tokio::task_local! { static LOCAL: Option<Arc<SqliteLifecycleHost>>; }
pub(crate) async fn scope<F: Future>(
    subject: Subject,
    host: Option<Arc<SqliteLifecycleHost>>,
    f: F,
) -> F::Output {
    saga::admitted(subject, LOCAL.scope(host, f)).await
}
pub(crate) fn local() -> Option<Arc<SqliteLifecycleHost>> {
    LOCAL.try_with(Clone::clone).ok().flatten()
}
fn header(h: &HeaderMap) -> Result<&str, ProblemDetails> {
    let mut values = h.get_all("Idempotency-Key").iter();
    let raw = values.next().and_then(|v| v.to_str().ok());
    if values.next().is_some() {
        return Err(invalid("ambiguous Idempotency-Key"));
    }
    validate_idempotency_key(raw)
}
pub(crate) fn check(
    s: &ApiState,
    ctx: &TenantCtx,
    body: &Value,
    h: &HeaderMap,
    cmd: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    if let Some(p) = s
        .authz
        .evaluate_and_record_trace(ctx, "doc.primary.draft", &Default::default(), now)?
        .1
    {
        return Err(p);
    }
    let step: Step = serde_json::from_value(body.clone()).map_err(invalid)?;
    if step.key(saga::direction(cmd).ok_or_else(|| invalid("unknown saga command"))?)? != header(h)?
    {
        return Err(invalid(
            "Idempotency-Key differs from the canonical step key",
        ));
    }
    Ok(())
}
pub(crate) async fn write(
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
    cmd: CommandEnvelope,
    now: i64,
) -> Result<CommandReceipt, ProblemDetails> {
    if let Some(host) = local() {
        saga::LocalSaga(&host, now.saturating_mul(1000))
            .dispatch(ctx, cmd)
            .await
    } else {
        bus.dispatch(ctx, cmd).await
    }
}
async fn invoke(s: Arc<ApiState>, c: PipelineRequestContext, h: HeaderMap, cmd: &str) -> Response {
    let key = match header(&h) {
        Ok(key) => key,
        Err(e) => return jcs_problem_response(&e),
    };
    let envelope = CommandEnvelope {
        command_key: cmd.into(),
        idempotency_key: key.into(),
        payload: c.parsed_body,
    };
    match write(
        s.command_bus.as_ref(),
        &c.tenant_ctx,
        envelope,
        current_epoch_secs(&s),
    )
    .await
    {
        Ok(r) => jcs_json_response(
            StatusCode::OK,
            &json!({"data":r.data,"meta":{"cmdReceiptId":r.cmd_receipt_id,"policyEpoch":c.tenant_ctx.policy_epoch,"requestId":c.tenant_ctx.correlation_id,"idempotencyReplayed":r.idempotency_replayed}}),
            &[("X-Idempotency-Replayed", r.idempotency_replayed.to_string())],
        ),
        Err(e) => jcs_problem_response(&e),
    }
}
#[utoipa::path(post,path="/api/v1/seams/flexcrm/sagas/step",tag="flexcrm",security(("siblingToken"=[])),params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="run_id, scenario_id, ordered steps, step_id and payload.dealUuid"),responses((status=200,description="Committed closing request"),(status=409,description="Step already compensated or plan changed")))]
pub(crate) async fn step(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    h: HeaderMap,
) -> Response {
    invoke(s, c, h, saga::STEP).await
}
#[utoipa::path(post,path="/api/v1/seams/flexcrm/sagas/compensate",tag="flexcrm",security(("siblingToken"=[])),params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="Original run_id, scenario_id, steps, step_id and payload.dealUuid"),responses((status=200,description="Committed reversal or tombstone"),(status=409,description="Plan changed")))]
pub(crate) async fn compensate(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    h: HeaderMap,
) -> Response {
    invoke(s, c, h, saga::COMPENSATE).await
}
