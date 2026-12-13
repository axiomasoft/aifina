//! Read the tenant's current Studio schema through the protected SemanticQuery.
use crate::{
    middleware::PipelineRequestContext,
    router::ApiState,
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_ports::QueryRequest;
use axum::{
    Router,
    extract::{Extension, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::get,
};
use std::sync::Arc;
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new().route("/api/v1/studio/modules/{module}/schema", get(schema))
}
#[utoipa::path(get,path="/api/v1/studio/modules/{module}/schema",tag="studio",params(("module"=String,Path)),responses((status=200,description="Active revision, generation and canonical signed IR"),(status=404,description="No published revision")))]
pub(crate) async fn schema(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(module): Path<String>,
    headers: HeaderMap,
) -> Response {
    match s
        .semantic_query
        .execute(
            &c.tenant_ctx,
            QueryRequest {
                view_key: "studio.schema.active".into(),
                filters: serde_json::json!({"moduleKey":module}),
                limit: 1,
                cursor: None,
            },
        )
        .await
    {
        Ok(p) if p.data.is_null() => jcs_problem_response(
            &aifina_core::ProblemDetails::from_code(
                "aifina.studio.unknown_module",
                "no published revision",
            )
            .with_status(404),
        ),
        Ok(p) => {
            const OPENAPI: &str = "application/vnd.oai.openapi+json";
            let private = [
                ("cache-control", "private, no-store".to_owned()),
                ("vary", "Accept".to_owned()),
            ];
            if headers
                .get(header::ACCEPT)
                .is_some_and(|accept| accept == OPENAPI)
            {
                let Some(bundle) = p.data["bundleJcs"]
                    .as_str()
                    .and_then(|raw| serde_json::from_str(raw).ok())
                else {
                    return jcs_problem_response(
                        &aifina_core::ProblemDetails::from_code(
                            "aifina.metadata.storage_error",
                            "invalid stored module",
                        )
                        .with_status(500),
                    );
                };
                let mut response = jcs_json_response(
                    StatusCode::OK,
                    &crate::openapi::document(Some(bundle)),
                    &private,
                );
                response
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static(OPENAPI));
                response
            } else {
                jcs_json_response(StatusCode::OK, &p.data, &private)
            }
        }
        Err(e) => jcs_problem_response(&e),
    }
}

// These literal operations are served by the metadata command router.
#[utoipa::path(post,path="/api/v1/metadata/commands/studio.schema.publish",tag="studio",request_body(content=Object,description="moduleKey, revisionId, expectedGeneration, isSandbox and signed bundle"), responses((status=201,description="Committed revision"),(status=409,description="Head generation conflict")))]
#[expect(
    dead_code,
    reason = "OpenAPI descriptor for registered metadata command"
)]
pub(crate) fn publish() {}

#[utoipa::path(post,path="/api/v1/metadata/commands/studio.schema.rollback",tag="studio",request_body(content=Object,description="moduleKey, parent revisionId, expectedGeneration and isSandbox"), responses((status=201,description="Reactivated revision"),(status=409,description="Head or parent conflict")))]
#[expect(
    dead_code,
    reason = "OpenAPI descriptor for registered metadata command"
)]
pub(crate) fn rollback() {}

#[utoipa::path(post,path="/api/v1/metadata/commands/studio.schema.preview",tag="studio",request_body(content=Object,description="Overlay revision, signed candidate bundle and preview {rust,yaml,plan}"),responses((status=201,description="Attested sandbox revision"),(status=403,description="Sandbox session required")))]
#[expect(
    dead_code,
    reason = "OpenAPI descriptor for registered metadata command"
)]
pub(crate) fn preview() {}

/// Check effective scope before the idempotency barrier can replay a Studio receipt.
pub(crate) fn admit(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    key: &str,
    payload: &serde_json::Value,
    now: i64,
) -> Result<(), aifina_core::ProblemDetails> {
    use aifina_studio::application::overlay_sandbox::{
        PREVIEW, PUBLISH, ROLLBACK, RevisionCommand,
    };
    if !matches!(key, PREVIEW | PUBLISH | ROLLBACK) {
        return Ok(());
    }
    let sandbox = state.is_session_sandbox(&ctx.session_id);
    let ability = if sandbox {
        "studio.package.edit_sandbox"
    } else {
        "studio.package.publish_prod"
    };
    let (_, denial) =
        state
            .authz
            .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?;
    if let Some(problem) = denial {
        return Err(problem);
    }
    if !sandbox
        && (ctx.actor_kind != aifina_core::ActorKind::Human
            || state
                .authz
                .with_lock(|s| Ok(s.ai_delegated_sessions.contains(ctx.session_id.as_str())))?)
    {
        return Err(aifina_core::ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "interactive publisher required",
        )
        .with_status(403));
    }
    RevisionCommand::parse(key, payload, sandbox).map(|_| ())
}

#[cfg(test)]
mod tests {
    use crate::{ApiConfig, ApiState, build_router};
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn studio_publish_routes_require_authentication() {
        let api = build_router(std::sync::Arc::new(ApiState::new(
            ApiConfig::default(),
            Default::default(),
        )));
        let spec = crate::openapi::build_canonical_openapi_document();
        for (method, path) in [
            ("post", "/api/v1/metadata/commands/studio.schema.publish"),
            ("post", "/api/v1/metadata/commands/studio.schema.preview"),
            ("post", "/api/v1/metadata/commands/studio.schema.rollback"),
            ("get", "/api/v1/studio/modules/{module}/schema"),
        ] {
            assert!(spec["paths"][path][method].is_object());
            let request = Request::builder()
                .method(method.to_uppercase().as_str())
                .uri(path.replace("{module}", "acme.fleet"))
                .body(Body::empty())
                .expect("request");
            assert_eq!(
                api.clone()
                    .oneshot(request)
                    .await
                    .expect("response")
                    .status(),
                401
            );
        }
    }
}
