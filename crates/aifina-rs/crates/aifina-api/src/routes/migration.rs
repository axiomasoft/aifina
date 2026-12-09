//! Production migration wizard commands and reconciled snapshots.
use super::personas::execute_query_view;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};
use aifina_migration::opening;
use axum::{
    Router,
    extract::{Extension, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use std::sync::Arc;
pub(crate) const SCREEN: &str = "/api/v1/ui/screens/migration.wizard";
pub(crate) const CONFIRM: &str = "/api/v1/migration/confirm";
#[utoipa::path(post,path="/migration/confirm",tag="migration",request_body(content=Object,description="Approve the scoped account map and seven donor seed sets"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Approve the scoped account map and seven donor seed sets")))]
pub(crate) async fn confirm(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(s, c, opening::CONFIRM, StatusCode::OK, |_| {
        serde_json::json!({})
    })
    .await
}
pub(crate) const OPEN: &str = "/api/v1/migration/opening";
#[utoipa::path(post,path="/migration/opening",tag="migration",request_body(content=Object,description="Post a previously confirmed runId"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Post a previously confirmed runId")))]
pub(crate) async fn opening(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(s, c, opening::OPEN, StatusCode::OK, |_| {
        serde_json::json!({})
    })
    .await
}
pub(crate) const SYNC: &str = "/api/v1/migration/sync";
#[utoipa::path(post,path="/migration/sync", operation_id="migration_sync",tag="migration",request_body(content=Object,description="Apply a dated donor document revision or deletion"),params(("Idempotency-Key"=String,Header)),responses((status=200,description="Apply a dated donor document revision or deletion")))]
pub(crate) async fn sync(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(s, c, opening::SYNC, StatusCode::OK, |_| {
        serde_json::json!({})
    })
    .await
}
pub(crate) const REPORT: &str = "/api/v1/migration/reconciliation";
#[utoipa::path(post,path="/migration/reconciliation", operation_id="migration_reconciliation",tag="migration",request_body(content=Object,description="Read the run and its certificate references"),responses((status=200,description="Read the run and its certificate references")))]
pub(crate) async fn reconciliation(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    let filters = c.parsed_body.clone();
    execute_query_view(s, c, opening::REPORT, filters).await
}
pub(crate) const DIFF: &str = "/api/v1/migration/diff";
#[utoipa::path(post,path="/migration/diff",tag="migration",request_body(content=Object,description="Compare a donor document amount to its net posted turnover"),responses((status=200,description="Compare a donor document amount to its net posted turnover")))]
pub(crate) async fn diff(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    let filters = c.parsed_body.clone();
    execute_query_view(s, c, opening::DIFF, filters).await
}
#[utoipa::path(get,path="/ui/screens/migration.wizard", operation_id="ui_screen_migration_wizard",tag="migration",responses((status=200,description="D73 migration wizard schema")))]
pub(crate) async fn screen() -> Response {
    match serde_json::from_str::<serde_json::Value>(opening::WIZARD) {
        Ok(value) => crate::wire::jcs_json_response(StatusCode::OK, &value, &[]),
        Err(e) => crate::wire::jcs_problem_response(&aifina_core::ProblemDetails::from_code(
            "aifina.studio.invalid_schema",
            e.to_string(),
        )),
    }
}
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(SCREEN, get(screen))
        .route(CONFIRM, post(confirm))
        .route(OPEN, post(opening))
        .route(SYNC, post(sync))
        .route(REPORT, post(reconciliation))
        .route(DIFF, post(diff))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn migration_wiring_smoke_openapi_and_schema() {
        let doc = crate::openapi::build_canonical_openapi_document();
        for (path, method) in [
            (CONFIRM, "post"),
            (OPEN, "post"),
            (SYNC, "post"),
            (REPORT, "post"),
            (DIFF, "post"),
            (SCREEN, "get"),
        ] {
            assert!(doc["paths"][path][method].is_object(), "{path}");
        }
        assert_eq!(screen().await.status(), StatusCode::OK);
    }
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(confirm, opening, sync, reconciliation, diff, screen))]
pub(crate) struct MigrationApi;
