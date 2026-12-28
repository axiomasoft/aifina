//! Seat lifecycle operations are fenced by the server, independently of command receipts.
use crate::{
    ApiState,
    middleware::PipelineRequestContext,
    wire::{jcs_json_response, jcs_problem_response},
};
use axum::{
    Extension, Router,
    extract::State,
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use aifina_ports::{
    CommandEnvelope, QueryRequest,
    licensing::seat_lease::{AcquireSeatRequest, SeatLeaseGrant},
};
use serde_json::json;
use std::sync::Arc;

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/licensing/seats", get(active))
        .route("/api/v1/licensing/seats/acquire", post(acquire))
        .route("/api/v1/licensing/seats/heartbeat", post(heartbeat))
        .route("/api/v1/licensing/seats/release", post(release))
        .route("/api/v1/licensing/seats/evict", post(evict))
}

/// Drops an expired `X-Seat-Grant` capability (`expires_at_secs <= now_secs`) before
/// binding it to the request transaction, so stale or pre-heartbeat grants cannot be
/// accepted on protected writes, heartbeats, or releases.
pub(crate) fn active_grant(grant: Option<SeatLeaseGrant>, now_secs: i64) -> Option<SeatLeaseGrant> {
    grant.filter(|g| g.expires_at_secs > now_secs)
}

#[utoipa::path(get,path="/api/v1/licensing/seats",tag="licensing",responses((status=200,description="Active seats without bearer material",body=[Object])))]
pub(crate) async fn active(
    State(state): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    match state
        .semantic_query
        .execute(
            &c.tenant_ctx,
            QueryRequest {
                view_key: "lic.seats.active".into(),
                filters: json!({}),
                limit: 1,
                cursor: None,
            },
        )
        .await
    {
        Ok(page) => jcs_json_response(StatusCode::OK, &page.data, &[]),
        Err(p) => jcs_problem_response(&p),
    }
}

async fn send(state: Arc<ApiState>, ctx: PipelineRequestContext, key: &str) -> Response {
    let cmd = CommandEnvelope {
        command_key: key.into(),
        idempotency_key: ctx.tenant_ctx.correlation_id.to_string(),
        payload: ctx.parsed_body,
    };
    match state.command_bus.dispatch(&ctx.tenant_ctx, cmd).await {
        Ok(receipt) => jcs_json_response(StatusCode::OK, &receipt.data, &[]),
        Err(p) => jcs_problem_response(&p),
    }
}

/// Send the returned JCS grant as X-Seat-Grant on business writes.
#[utoipa::path(post,path="/api/v1/licensing/seats/acquire",tag="licensing",request_body=AcquireSeatRequest,
 responses((status=200,body=SeatLeaseGrant),(status=403,description="License invalid"),(status=409,description="SLOT_CONTESTED"),(status=429,description="SEAT_POOL_EXHAUSTED")))]
pub(crate) async fn acquire(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    send(s, c, "lic.seat.acquire").await
}

#[utoipa::path(post,path="/api/v1/licensing/seats/heartbeat",tag="licensing",params(("X-Seat-Grant"=String,Header,description="Canonical seat grant JSON")),
 responses((status=200,body=SeatLeaseGrant),(status=403,description="SEAT_LEASE_INVALID")))]
pub(crate) async fn heartbeat(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    send(s, c, "lic.seat.heartbeat").await
}

#[utoipa::path(post,path="/api/v1/licensing/seats/release",tag="licensing",params(("X-Seat-Grant"=String,Header,description="Canonical seat grant JSON")),
 responses((status=200,description="Released"),(status=403,description="SEAT_LEASE_INVALID")))]
pub(crate) async fn release(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    send(s, c, "lic.seat.release").await
}

#[utoipa::path(post,path="/api/v1/licensing/seats/evict",tag="licensing",request_body(content=Object,description="leaseId, instance administrator only"),
 responses((status=200,description="Write admission revoked, local drafts remain available"),(status=403,description="SEAT_LEASE_INVALID")))]
pub(crate) async fn evict(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    send(s, c, "lic.seat.evict").await
}

#[cfg(test)]
#[path = "licensing_seats_tests.rs"]
mod tests;
