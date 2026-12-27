//! Authenticated air-gap import on the shared idempotent command path.
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};
use axum::{
    Router,
    extract::{Extension, State},
    http::StatusCode,
    response::Response,
    routing::post,
};
use std::sync::Arc;

pub(crate) const PATH: &str = "/api/v1/tax/regcontent/apply-bundle";
pub(crate) const COMMAND: &str = "tax.regcontent.apply_bundle";

pub(crate) fn authorize(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    now: i64,
) -> Result<(), aifina_core::ProblemDetails> {
    let (_, denial) = state.authz.evaluate_and_record_trace(
        ctx,
        "tax.regcontent.manage",
        &Default::default(),
        now,
    )?;
    denial.map_or(Ok(()), Err)
}

pub(crate) fn ensure_apply_enabled(state: &ApiState) -> Result<(), aifina_core::ProblemDetails> {
    if state
        .regcontent_apply_enabled
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Ok(());
    }
    Err(aifina_core::ProblemDetails::from_code(
        "aifina.tax.regcontent_apply_disabled",
        "regulatory content bundle application is closed; installer journal reads remain available",
    )
    .with_status(503))
}

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new().route(PATH, post(apply_bundle))
}

/// Apply a signed offline pack under tax.regcontent.manage.
#[utoipa::path(post,path="/api/v1/tax/regcontent/apply-bundle", tag="tax",
    request_body(content=Object, description="Signed InstallRequest or strict {bundle: InstallRequest, evidence: SignedEvidence} for targets with a signed publisherPolicy"),
    responses((status=201,description="Installation receipt"),(status=403,description="Missing tax.regcontent.manage"),(status=422,description="Bundle refused"),(status=503,description="Apply route closed")))]
pub(crate) async fn apply_bundle(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    if let Err(problem) = ensure_apply_enabled(&state) {
        return crate::wire::jcs_problem_response(&problem);
    }
    dispatch_idempotent_command(state, ctx, COMMAND, StatusCode::CREATED, Clone::clone).await
}

#[cfg(test)]
#[path = "tax_regcontent_tests.rs"]
mod tests;
