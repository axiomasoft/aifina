//! HTTP endpoints exposing the dogfooded `aifina-sdk` module, navigation, and UI slot registries.

use std::sync::Arc;

use aifina_core::ProblemDetails;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Router, body::Body};
use erp_sdk_authz::PolicySnapshotProvider;

use crate::middleware::PipelineRequestContext;
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/sdk/modules", get(list_modules))
        .route("/api/v1/sdk/metadata", get(get_metadata))
        .route("/api/v1/sdk/ui/navigation", get(get_navigation))
        .route("/api/v1/sdk/ui/slots/{slot_id}", get(get_slot))
}

async fn get_metadata(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let snapshot = s.sdk_runtime.host.metadata_snapshot();
    jcs_json_response(StatusCode::OK, &snapshot, &[])
}

async fn list_modules(State(s): State<Arc<ApiState>>) -> Response<Body> {
    let payload = serde_json::json!({
        "modules": s.sdk_runtime.host.health_report(),
        "services": s.sdk_runtime.host.services().diagnostics(),
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}

async fn get_navigation(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let snapshot = match s
        .sdk_runtime
        .policy_resolver
        .resolve_snapshot(&ctx.tenant_ctx)
        .await
    {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let nav = s
        .sdk_runtime
        .host
        .ui_registry()
        .resolve_navigation(&ctx.tenant_ctx, &snapshot);
    jcs_json_response(StatusCode::OK, &nav, &[])
}

async fn get_slot(
    State(s): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(slot_id): Path<String>,
) -> Response<Body> {
    if let Err(err) = aifina_core::ui_ext::validate_slot_id(&slot_id) {
        return jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_payload", err.detail)
                .with_status(400),
        );
    }
    let snapshot = match s
        .sdk_runtime
        .policy_resolver
        .resolve_snapshot(&ctx.tenant_ctx)
        .await
    {
        Ok(snap) => snap,
        Err(err) => return jcs_problem_response(&err),
    };
    let contributions =
        s.sdk_runtime
            .host
            .ui_registry()
            .resolve_slot(&slot_id, &ctx.tenant_ctx, &snapshot);
    let payload = serde_json::json!({
        "slotId": slot_id,
        "contributions": contributions,
    });
    jcs_json_response(StatusCode::OK, &payload, &[])
}
