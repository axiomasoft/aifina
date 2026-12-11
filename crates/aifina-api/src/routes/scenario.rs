//! Bank scenario operations on the ordinary authenticated HTTP CQRS pipeline.
use super::personas::execute_query_view;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};
use aifina_ports::scenario::ReviewDigestQuery;
use aifina_store_sqlite::adapters::scenario;
use axum::{
    Router,
    extract::{Extension, Query, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde_json::json;
use std::sync::Arc;
const START: &str = "/api/v1/bank/scenarios/start";
const EXECUTE: &str = "/api/v1/bank/scenarios/execute";
const RESUME: &str = "/api/v1/bank/scenarios/resume";
const DIGEST: &str = "/api/v1/bank/scenarios/review-digest";

pub(super) fn ability(method: &str, path: &str) -> Option<&'static str> {
    scenario::ability(match (method, path) {
        ("POST", START) => scenario::START,
        ("POST", EXECUTE) => scenario::EXECUTE,
        ("POST", RESUME) => scenario::RESUME,
        ("GET", DIGEST) => scenario::DIGEST,
        _ => return None,
    })
}
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .merge(super::sibling_saga::router())
        .route(START, post(start))
        .route(EXECUTE, post(execute))
        .route(RESUME, post(resume))
        .route(DIGEST, get(digest))
}

#[utoipa::path(post,path="/api/v1/bank/scenarios/start",tag="bank",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="Signed bank-source plan and Ed25519 signature"),responses((status=200,description="Committed scenario progress and posting receipt")))]
pub(crate) async fn start(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(s, c, scenario::START, StatusCode::OK, |_| json!({})).await
}

#[utoipa::path(post,path="/api/v1/bank/scenarios/execute",tag="bank",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="Frozen runId and next statement txId"),responses((status=200,description="Committed scenario progress and posting receipt")))]
pub(crate) async fn execute(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(s, c, scenario::EXECUTE, StatusCode::OK, |_| json!({})).await
}

#[utoipa::path(post,path="/api/v1/bank/scenarios/resume",tag="bank",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="Frozen runId and txId of last uncompensated posting"),responses((status=200,description="Committed scenario progress and posting receipt")))]
pub(crate) async fn resume(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(s, c, scenario::RESUME, StatusCode::OK, |_| json!({})).await
}
#[utoipa::path(get,path="/api/v1/bank/scenarios/review-digest",tag="bank",params(("posted_on"=String,Query,description="Organization business date")),responses((status=200,description="Posted amounts and command receipts")))]
pub(crate) async fn digest(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Query(q): Query<ReviewDigestQuery>,
) -> Response {
    execute_query_view(s, c, scenario::DIGEST, json!(q)).await
}

#[tokio::test]
async fn scenario_runner_http_operations_require_authentication()
-> Result<(), Box<dyn std::error::Error>> {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let app = crate::build_router(Arc::new(ApiState::new(
        crate::ApiConfig::default(),
        Default::default(),
    )));
    let spec = crate::openapi::build_canonical_openapi_document();
    for (method, path, key) in [
        ("POST", START, scenario::START),
        ("POST", EXECUTE, scenario::EXECUTE),
        ("POST", RESUME, scenario::RESUME),
        ("GET", DIGEST, scenario::DIGEST),
    ] {
        assert_eq!(ability(method, path), scenario::ability(key));
        assert!(spec["paths"][path][method.to_lowercase()].is_object());
        let request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())?;
        assert_eq!(
            app.clone().oneshot(request).await?.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    Ok(())
}
