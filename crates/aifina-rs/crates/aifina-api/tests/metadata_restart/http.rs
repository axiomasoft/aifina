//! Exercise the real Axum pipeline, its leased TX2 and the cached wire response.
use super::{DB, placement};
use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{DocumentId, PrefixedUlid, TenantCtx, canonicalize_jcs_string};
use aifina_store_pg::{PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery};
use aifina_testkit::TestPg19;
use axum::{
    Router,
    body::{Body, Bytes},
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
async fn host(pg: &TestPg19, ctx: &TenantCtx) -> Result<(PgPool, Router), String> {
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
        router,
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
    state.register_bearer_session(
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
            visible_direction_ids: "*".into(),
            read_sensitive: false,
        },
    );
    Ok((pool, build_router(Arc::new(state))))
}
async fn draft(app: &Router, body: &Value) -> Result<(StatusCode, bool, Bytes), String> {
    let req = Request::post("/api/v1/metadata/commands/doc.draft.create")
        .header("Authorization", "Bearer metadata-session")
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "metadata-http-create")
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
pub(super) async fn exercise(pg: &TestPg19, c: &TenantCtx) -> Result<(), String> {
    let id = DocumentId::generate();
    let mut payload = json!({"docId":id,"docType":"REGISTER_MOVEMENT","directionId":PrefixedUlid::generate("dir").map_err(|e|e.to_string())?,"economicDate":"2026-03-02","currency":"USD"});
    let (pool, app) = host(pg, c).await?;
    let (status, replayed, original) = draft(&app, &payload).await?;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&original)
    );
    assert!(!replayed);
    drop(app);
    pool.close().await;
    let (pool, app) = host(pg, c).await?;
    let (status, replayed, bytes) = draft(&app, &payload).await?;
    assert_eq!(status, StatusCode::CREATED);
    assert!(replayed);
    assert_eq!(bytes, original);
    let req = Request::get(format!(
        "/api/v1/metadata/views/doc.header?filters=%7B%22docId%22%3A%22{id}%22%7D"
    ))
    .header("Authorization", "Bearer metadata-session")
    .body(Body::empty())
    .map_err(|e| e.to_string())?;
    let read = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    assert_eq!(read.status(), StatusCode::OK);
    let value: Value = serde_json::from_slice(
        &read
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes(),
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(value["data"]["status"], "DRAFT");
    payload["currency"] = json!("EUR");
    assert_eq!(
        draft(&app, &payload).await?.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    drop(app);
    pool.close().await;
    Ok(())
}
