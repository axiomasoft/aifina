//! Axum HTTP host setup (with authorized `owner` and restricted `chief_accountant` sessions)
//! and real P3.6 predecessor PG 19 schema upgrade verification.

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{TenantCtx, canonicalize_jcs_string};
use aifina_ports::ports::payroll::PayrollCommandHandler;
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery,
    apply_journal_migration, apply_month_close_migration, apply_settlement_migration,
};
use aifina_testkit::TestPg19;
use aifina_testkit::month_close_scenario::{
    predecessor_p36_schema, seed_p36_journal_and_fx_history_sql,
};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

/// Builds a real Axum HTTP host with BOTH `chief_accountant` (lacks `ledger.period.soft_close` -> 403)
/// and `owner` (authorized for `ledger.period.soft_close` -> 201 commit + replay via lease).
pub(super) async fn open_http_host_with_owner(
    pg: &TestPg19,
    db: &str,
    ctx: &TenantCtx,
    router_fn: impl FnOnce(&PgPool, &[&TenantCtx]) -> Arc<aifina_store_pg::PlacementRouter>,
    handler: Arc<dyn PayrollCommandHandler>,
) -> Result<(PgPool, Router), String> {
    let pool = PgPool::connect(&pg.dsn(db, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = router_fn(&pool, &[ctx]);
    let admission = Arc::new(PerOrgTokenBucket::new());
    let bus = Arc::new(
        PgCommandBus::new_pre_admitted(router.clone(), admission.clone())
            .with_payroll_handler(handler),
    );
    let reads = Arc::new(PgSemanticQuery::new(router.clone()));
    let state = ApiState::with_pg_components(
        ApiConfig::default(),
        router,
        admission,
        bus,
        reads,
        CancellationToken::new(),
    );
    for (asn, role) in [
        ("asn_mc_chief", "builtin.chief_accountant"),
        ("asn_mc_owner", "builtin.owner"),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: asn.into(),
                    org_id: ctx.org_id.clone(),
                    user_id: ctx.actor_id.to_string(),
                    role_id: role.into(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".into(),
                    grant_reason: "month_close_http_test".into(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
    }
    for (tok, active_role) in [
        ("chief-session", "chief_accountant"),
        ("owner-session", "owner"),
    ] {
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
pub(super) async fn http_post_as(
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

/// Real P3.6 predecessor PG 19 upgrade (including accepted FX tables + seeded journal & FX history).
pub(super) async fn verify_p36_pg_upgrade(pg: &TestPg19, admin: &PgPool) -> Result<(), String> {
    let up_db = "mc_upgrade_probe";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {up_db}"
    )))
    .execute(admin)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {up_db}")))
        .execute(admin)
        .await
        .map_err(|e| e.to_string())?;
    let up = PgPool::connect(&pg.dsn(up_db, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    let base_ddl = predecessor_p36_schema(true)?;
    for sql in [
        include_str!("../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql")
            .to_owned(),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned(),
        base_ddl,
        aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL.to_owned(),
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL.to_owned(),
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL.to_owned(),
        aifina_store_pg::DATA_PLANE_P27_PARTNER_TX2_DDL_SQL.to_owned(),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&up)
            .await
            .map_err(|e| e.to_string())?;
    }
    aifina_store_pg::adapters::coa::apply_coa_dimensions_migration(&up)
        .await
        .map_err(|e| e.to_string())?;
    let mut htx = up.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *htx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed_p36_journal_and_fx_history_sql(
        true,
    )))
    .execute(&mut *htx)
    .await
    .map_err(|e| e.to_string())?;
    htx.commit().await.map_err(|e| e.to_string())?;
    apply_journal_migration(&up)
        .await
        .map_err(|e| e.to_string())?;
    apply_settlement_migration(&up)
        .await
        .map_err(|e| e.to_string())?;

    let pre_mc: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='fin_month_close_run')",
    )
    .fetch_one(&up)
    .await
    .map_err(|e| e.to_string())?;
    assert!(!pre_mc);
    let pre_seal: (String, i64) =
        sqlx::query_as("SELECT entry_id, sealed_at FROM public.fin_entry_seal")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    let pre_fx: (String, i64) =
        sqlx::query_as("SELECT id, delta_bu_minor FROM public.fin_fx_revaluation")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(pre_fx.1, 20_000);

    apply_month_close_migration(&up)
        .await
        .map_err(|e| e.to_string())?;
    apply_month_close_migration(&up)
        .await
        .map_err(|e| e.to_string())?;

    let post_mc: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='fin_month_close_run')",
    )
    .fetch_one(&up)
    .await
    .map_err(|e| e.to_string())?;
    assert!(post_mc);
    let post_seal: (String, i64) =
        sqlx::query_as("SELECT entry_id, sealed_at FROM public.fin_entry_seal")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    let post_fx: (String, i64) =
        sqlx::query_as("SELECT id, delta_bu_minor FROM public.fin_fx_revaluation")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(post_seal, pre_seal);
    assert_eq!(post_fx, pre_fx);
    up.close().await;
    Ok(())
}
