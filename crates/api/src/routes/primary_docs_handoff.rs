//! HTTP routes for primary-document draft review handoff and return-with-reason (`Z220`).
//!
//! - `POST /api/v1/docs/primary/{docId}/handoff` (`doc.primary.draft`, live check)
//! - `POST /api/v1/docs/primary/{docId}/handoff/return` (`doc.primary.post` + author != reviewer)
//! - `GET  /api/v1/docs/primary/{docId}/handoff` (`doc.primary.read`, post-read 0-TTL check)

use crate::{
    middleware::{PipelineRequestContext, current_epoch_secs},
    router::{ApiState, dispatch_idempotent_command},
    routes::{admin_access::permits_live, personas},
    wire::jcs_problem_response,
};
use axum::{
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::Response,
};
use aifina_docs::handoff;
use aifina_core::ProblemDetails;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HandoffQuery {
    #[serde(default)]
    revision: Option<i64>,
}

pub(super) async fn submit(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        handoff::SUBMIT,
        StatusCode::OK,
        |v| json!({ "aggregateId": v["docId"] }),
    )
    .await
}

pub(super) async fn return_revision(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        handoff::RETURN,
        StatusCode::OK,
        |v| json!({ "aggregateId": v["docId"] }),
    )
    .await
}

pub(super) async fn get_handoff(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(doc_id): Path<String>,
    Query(q): Query<HandoffQuery>,
) -> Response {
    let corr = c.tenant_ctx.correlation_id.to_string();
    let now_start = current_epoch_secs(&s);
    let Ok(snap_start) = s.authz.compile_snapshot_for_ctx(&c.tenant_ctx, now_start) else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "Access to draft handoff is denied or revoked",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    };
    if !permits_live(&s, &c.tenant_ctx, "doc.primary.read", now_start) {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "Missing doc.primary.read ability",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    }
    let mut filters = json!({ "docId": doc_id });
    if let Some(rev) = q.revision {
        filters["revision"] = json!(rev);
    }
    let resp = personas::execute_query_view(Arc::clone(&s), c.clone(), handoff::GET, filters).await;
    let now_end = current_epoch_secs(&s);
    let Ok(snap_end) = s.authz.compile_snapshot_for_ctx(&c.tenant_ctx, now_end) else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "Access revoked during handoff read",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    };
    if snap_end.rules_version != snap_start.rules_version
        || !permits_live(&s, &c.tenant_ctx, "doc.primary.read", now_end)
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "Access changed during handoff read",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    }
    resp
}
