//! Exercise the real Axum pipeline, its leased TX2 and the cached wire response.
#[path = "../support/jwt_harness.rs"]
pub(crate) mod jwt_harness;
use super::{DB, placement};
use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{TenantCtx, canonicalize_jcs_string};
use aifina_store_pg::{PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery};
use aifina_testkit::TestPg19;
use axum::{
    Router,
    body::{Body, Bytes},
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::Value;
#[path = "../support/seat_http.rs"]
pub(crate) mod seat_http;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
pub(super) async fn host(pg: &TestPg19, ctx: &TenantCtx) -> Result<(PgPool, Router), String> {
    let pool = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = placement(&pool, &[ctx]);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus = Arc::new(PgCommandBus::new_pre_admitted(
        router.clone(),
        admission.clone(),
    ));
    let reads = Arc::new(PgSemanticQuery::new(router.clone()));
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router.clone(),
        admission,
        bus,
        reads,
        CancellationToken::new(),
    );
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_metadata_draft".into(),
                org_id: ctx.org_id.clone(),
                user_id: ctx.actor_id.to_string(),
                role_id: "builtin.chief_accountant".into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".into(),
                grant_reason: "metadata contract".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    jwt_harness::on(&state).reg(
        "metadata-session",
        BearerSession {
            tenant_id: ctx.tenant_id.clone(),
            org_id: ctx.org_id.clone(),
            actor_id: ctx.actor_id.clone(),
            actor_kind: ctx.actor_kind,
            session_id: ctx.session_id.clone(),
            active_role_id: "chief_accountant".into(),
            policy_epoch: ctx.policy_epoch,
            staff_epoch: ctx.staff_epoch,
            visible_direction_ids: ctx.visible_direction_ids.clone(),
            read_sensitive: false,
        },
    );
    Ok((
        pool,
        seat_http::client(router, ctx, jwt_harness::router(Arc::new(state))).await?,
    ))
}
pub(super) async fn post(
    app: &Router,
    path: &str,
    key: &str,
    body: &Value,
) -> Result<(StatusCode, bool, Bytes), String> {
    let req = Request::post(path)
        .header("Authorization", "Bearer metadata-session")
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
