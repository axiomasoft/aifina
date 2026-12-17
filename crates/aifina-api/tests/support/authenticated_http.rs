//! Shared Axum host with authenticated roles and the production fenced command bus.
#[path = "jwt_harness.rs"]
pub(crate) mod jwt_harness;
#[path = "seat_http.rs"]
pub(crate) mod seat_http;
use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_core::{TenantCtx, canonicalize_jcs_string};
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
pub(super) async fn open_http_host<B: aifina_ports::CommandBus + 'static>(
    pg: &TestPg19,
    db: &str,
    ctx: &TenantCtx,
    router_fn: impl FnOnce(&PgPool, &[&TenantCtx]) -> Arc<aifina_store_pg::PlacementRouter>,
    configure_bus: impl FnOnce(PgCommandBus, Arc<aifina_store_pg::PlacementRouter>) -> Result<B, String>,
    roles: &[(&str, &str)],
    configure_state: impl FnOnce(&ApiState),
) -> Result<(PgPool, Router), String> {
    let pool = PgPool::connect(&pg.dsn(db, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = router_fn(&pool, &[ctx]);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus = PgCommandBus::new_pre_admitted(router.clone(), admission.clone());
    let bus = Arc::new(configure_bus(bus, Arc::clone(&router))?);
    let reads = Arc::new(PgSemanticQuery::new(router.clone()));
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        admission,
        bus,
        reads,
        CancellationToken::new(),
    );
    for &(tok, active_role) in roles {
        let (actor_id, session_id, valid_from_secs, valid_to_secs) =
            if active_role == "external_auditor" {
                let at = jiff::Timestamp::now().as_second();
                (
                    aifina_core::ActorId::generate(),
                    aifina_core::SessionId::generate(),
                    at - 1,
                    Some(at + 3600),
                )
            } else {
                (ctx.actor_id.clone(), ctx.session_id.clone(), 0, None)
            };
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_{active_role}"),
                    org_id: ctx.org_id.clone(),
                    user_id: actor_id.to_string(),
                    role_id: PersonaId::parse(active_role)
                        .ok_or("unknown fixture persona")?
                        .builtin_role_key()
                        .to_owned(),
                    valid_from_secs,
                    valid_to_secs,
                    granted_by: "usr_root".into(),
                    grant_reason: "authenticated HTTP fixture".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
        jwt_harness::on(&state).reg(
            tok,
            BearerSession {
                tenant_id: ctx.tenant_id.clone(),
                org_id: ctx.org_id.clone(),
                actor_id,
                actor_kind: ctx.actor_kind,
                session_id,
                active_role_id: active_role.into(),
                policy_epoch: ctx.policy_epoch,
                staff_epoch: ctx.staff_epoch,
                visible_direction_ids: "*".into(),
                read_sensitive: true,
            },
        );
    }
    configure_state(&state);
    Ok((
        pool,
        seat_http::client(router, ctx, jwt_harness::router(Arc::new(state))).await?,
    ))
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
