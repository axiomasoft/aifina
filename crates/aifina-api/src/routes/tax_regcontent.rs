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

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new().route(PATH, post(apply_bundle))
}

/// Apply a signed offline pack under tax.regcontent.manage.
#[utoipa::path(post,path="/api/v1/tax/regcontent/apply-bundle", tag="tax",
    request_body(content=Object, description="Signed InstallRequest or strict {bundle: InstallRequest, evidence: SignedEvidence} for targets with a signed publisherPolicy"),
    responses((status=201,description="Installation receipt"),(status=403,description="Missing tax.regcontent.manage"),(status=422,description="Bundle refused")))]
pub(crate) async fn apply_bundle(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(state, ctx, COMMAND, StatusCode::CREATED, Clone::clone).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn law_watch_route_and_native_command_require_management() {
        let doc = crate::build_canonical_openapi_document();
        assert_eq!(doc["paths"][PATH]["post"]["x-aifina-idempotency"], "unary");
        assert_eq!(
            crate::adapters::metadata::command_ability(COMMAND),
            Some("tax.regcontent.manage")
        );
        assert_eq!(
            crate::adapters::metadata::command_ability("tax.install_pack"),
            Some("studio.package.publish_prod")
        );
        let ability = aifina_authz::lookup_ability("tax.regcontent.manage")
            .expect("registered management ability");
        assert!(
            aifina_authz::PersonaId::OrgAdmin
                .spec()
                .ability_mask
                .contains_bit(ability.bit_index)
        );
        assert!(
            !aifina_authz::PersonaId::ExternalAuditor
                .spec()
                .ability_mask
                .contains_bit(ability.bit_index)
        );
    }
}
