//! Shared Axum host with authenticated roles and the production fenced command bus.
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{TenantCtx, canonicalize_jcs_string};
use aifina_ports::ports::payroll::PayrollCommandHandler;
use aifina_store_pg::{PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery};
use aifina_testkit::TestPg19;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// Start a hosted router using the requested production command handler and active personas.
pub(super) async fn open_http_host(
    pg: &TestPg19,
    db: &str,
    ctx: &TenantCtx,
    router_fn: impl FnOnce(&PgPool, &[&TenantCtx]) -> Arc<aifina_store_pg::PlacementRouter>,
    handler: Option<Arc<dyn PayrollCommandHandler>>,
    roles: &[(&str, &str)],
) -> Result<(PgPool, Router), String> {
    let pool = PgPool::connect(&pg.dsn(db, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = router_fn(&pool, &[ctx]);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let mut bus = PgCommandBus::new_pre_admitted(router.clone(), admission.clone());
    if let Some(handler) = handler {
        bus = bus.with_payroll_handler(handler);
    }
    let bus = Arc::new(bus);
    let reads = Arc::new(PgSemanticQuery::new(router.clone()));
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router,
        admission,
        bus,
        reads,
        CancellationToken::new(),
    );
    for &(tok, active_role) in roles {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_{active_role}"),
                    org_id: ctx.org_id.clone(),
                    user_id: ctx.actor_id.to_string(),
                    role_id: format!("builtin.{active_role}"),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".into(),
                    grant_reason: "authenticated HTTP fixture".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
        state.register_bearer_session(
            tok,
            BearerSession {
                tenant_id: ctx.tenant_id.clone(),
                org_id: ctx.org_id.clone(),
                actor_id: ctx.actor_id.clone(),
                actor_kind: ctx.actor_kind,
                session_id: ctx.session_id.clone(),
                active_role_id: active_role.into(),
                policy_epoch: ctx.policy_epoch,
                staff_epoch: ctx.staff_epoch,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
    }
    Ok((pool, build_router(Arc::new(state))))
}

/// Sends a JCS-canonicalized HTTP POST with Bearer token and `Idempotency-Key`.
pub(crate) async fn http_post_as(
    app: &Router,
    token: &str,
    path: &str,
    key: &str,
    body: &Value,
) -> Result<(StatusCode, bool, Bytes), String> {
    let req = Request::post(path)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", key)
        .body(Body::from(
            canonicalize_jcs_string(body).map_err(|e| e.to_string())?,
        ))
        .map_err(|e| e.to_string())?;
    let r = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    let replayed = r
        .headers()
        .get("X-Idempotency-Replayed")
        .is_some_and(|v| v == "true");
    Ok((
        r.status(),
        replayed,
        r.into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes(),
    ))
}
