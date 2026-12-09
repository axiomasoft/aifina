//! Authenticated workspace navigation, screen and scoped palette routes.
use crate::{
    middleware::{PipelineRequestContext, current_epoch_secs},
    router::ApiState,
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_core::{BusinessDate, ProblemDetails};
use aifina_studio::adapters::persona::{destination, resolve};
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

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/ui/shell", get(shell))
        .route("/api/v1/ui/screens/{screen_key}", get(screen))
        .route("/api/v1/ui/command-palette/search", post(palette))
}
fn response<T: serde::Serialize>(result: Result<T, ProblemDetails>) -> Response {
    match result {
        Ok(v) => jcs_json_response(StatusCode::OK, &v, &[]),
        Err(e) => jcs_problem_response(&e),
    }
}
#[utoipa::path(get,path="/api/v1/ui/shell",tag="studio",responses((status=200,description="Assigned workspace destinations")))]
pub(crate) async fn shell(
    State(state): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    let ctx = &c.tenant_ctx;
    let now = current_epoch_secs(&state);
    response(state.authz.with_lock(|s|{
        let roles=s.registry.allowed_personas(&ctx.org_id,ctx.actor_id.as_str(),now);
        Ok(json!({"active":destination(&ctx.active_role_id),"destinations":roles.iter().filter_map(|r|destination(r.as_str())).collect::<Vec<_>>()}))
    }))
}
#[derive(Default, Deserialize)]
pub(crate) struct Page {
    #[serde(default)]
    after: String,
}
#[utoipa::path(get,path="/api/v1/ui/screens/{screen_key}", operation_id="ui_screen_get",tag="studio",params(("screen_key"=String,Path),("after"=Option<String>,Query)),responses((status=200,description="Compiled AXF screen and visible drafts")))]
pub(crate) async fn screen(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(key): Path<String>,
    Query(page): Query<Page>,
) -> Response {
    load(&s, &c, &key, &page.after).await
}
#[utoipa::path(post,path="/api/v1/ui/command-palette/search",tag="studio",request_body=Object,responses((status=200,description="Visible primary drafts matching the search")))]
pub(crate) async fn palette(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    if let Some(q) = c.parsed_body["query"].as_str() {
        load(&s, &c, "studio.palette", q).await
    } else {
        jcs_problem_response(
            &ProblemDetails::from_code("aifina.validation.invalid_payload", "Missing search query")
                .with_status(422),
        )
    }
}
async fn load(s: &ApiState, c: &PipelineRequestContext, key: &str, term: &str) -> Response {
    let now = current_epoch_secs(s);
    response(
        async {
            let day = jiff::Timestamp::from_second(now)
                .map_err(|e| ProblemDetails::from_code("aifina.core.invalid_date", e.to_string()))?
                .to_zoned(jiff::tz::TimeZone::UTC)
                .date();
            let date = BusinessDate::parse(&day.to_string()).map_err(|e| {
                ProblemDetails::from_code("aifina.core.invalid_date", e.to_string())
            })?;
            resolve(
                s.semantic_query.as_ref(),
                &c.tenant_ctx,
                key,
                term,
                date,
                |ability| {
                    s.authz
                        .evaluate_and_record_trace(&c.tenant_ctx, ability, &Default::default(), now)
                        .is_ok_and(|(_, denied)| denied.is_none())
                },
            )
            .await
        }
        .await,
    )
}
