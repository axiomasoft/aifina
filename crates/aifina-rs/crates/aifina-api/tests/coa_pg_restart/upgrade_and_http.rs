//! Pre-P3.2 PG baseline upgrade migration (with conflict rollback + ID/interval preservation)
//! and live Axum HTTP TX1 lease -> TX2 commit -> restart replay contract for CoA & dimensions.

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{AccountId, PrefixedUlid, TenantCtx, canonicalize_jcs_string};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery,
    adapters::coa::apply_coa_dimensions_migration,
};
use aifina_testkit::TestPg19;
use axum::{
    Router,
    body::{Body, Bytes},
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use super::{DB, MGMT_JCS, database, placement};

const UPGRADE_DB: &str = "coa_upgrade_check";

pub(super) async fn exercise(pg: &TestPg19, ctx: &TenantCtx) -> Result<(), String> {
    exercise_pre_p32_upgrade(pg, ctx).await?;
    exercise_http_leased_tx2(pg, ctx).await?;
    Ok(())
}

async fn exercise_pre_p32_upgrade(pg: &TestPg19, ctx: &TenantCtx) -> Result<(), String> {
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "coa_admin_pw"))
        .await
        .map_err(|e| e.to_string())?;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {UPGRADE_DB}")))
        .execute(&admin)
        .await;
    admin.close().await;

    let up = PgPool::connect(&pg.dsn(UPGRADE_DB, "postgres", "coa_admin_pw"))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(include_str!(
        "../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&up)
    .await
    .map_err(|e| e.to_string())?;
    // Materialize baseline tables + P2.3 CDC/epoch tables, then simulate pre-P3.2 fin_account `(org_id, code)`.
    database::apply_dp_ddl(&up).await?;
    database::seed_pg_org_and_accounts(
        &up,
        ctx.tenant_id.as_str(),
        ctx.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;

    // Revert fin_account / fin_account_version back to pre-P3.2 shape to test live upgrade + conflict rollback!
    sqlx::raw_sql(
        "ALTER TABLE public.fin_account_version DROP CONSTRAINT IF EXISTS fk_fin_account_version_account_code;
         DROP INDEX IF EXISTS public.fin_account_org_book_code_uq;
         DROP INDEX IF EXISTS public.fin_account_org_id_code_uq;
         ALTER TABLE public.fin_account DROP COLUMN IF EXISTS book_scope;
         CREATE UNIQUE INDEX fin_account_org_code_uq ON public.fin_account (org_id, code);",
    )
    .execute(&up)
    .await
    .map_err(|e| e.to_string())?;

    let legacy_acc_id = AccountId::generate();
    let legacy_ver_id = PrefixedUlid::generate("acv").map_err(|e| e.to_string())?;
    let bad_ver_id = PrefixedUlid::generate("acv").map_err(|e| e.to_string())?;
    let mut seed_tx = up.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_account (id, org_id, created_at, code, kind, currency, opened_on)
         VALUES ($1, $2, 1000, 'M.CASH', 'active', 'USD', '2025-01-01')",
    )
    .bind(legacy_acc_id.as_str())
    .bind(ctx.org_id.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, valid_to, recorded_at)
         VALUES ($1, $2, 1000, $3, 'M.CASH', 'balance', 'active', TRUE, '{\"en\":\"Cash\"}', '/', '2025-01-01', '2026-01-01', 1000)",
    )
    .bind(legacy_ver_id.as_str())
    .bind(ctx.org_id.as_str())
    .bind(legacy_acc_id.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;

    // Plant a conflict: version with mismatched code 'M.WRONG' pointing to legacy_acc_id!
    sqlx::query(
        "INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at)
         VALUES ($1, $2, 1001, $3, 'M.WRONG', 'balance', 'active', TRUE, '{\"en\":\"Bad\"}', '/', '2026-01-01', 1001)",
    )
    .bind(bad_ver_id.as_str())
    .bind(ctx.org_id.as_str())
    .bind(legacy_acc_id.as_str())
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    seed_tx.commit().await.map_err(|e| e.to_string())?;

    // 1. Upgrade must FAIL and roll back BEFORE switching uniqueness!
    assert!(
        apply_coa_dimensions_migration(&up).await.is_err(),
        "conflict must abort coa_dimensions upgrade"
    );
    let old_idx_still_there: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = 'public' AND indexname = 'fin_account_org_code_uq')",
    )
    .fetch_one(&up)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        old_idx_still_there,
        "failed upgrade must leave old uniqueness untouched"
    );

    // 2. Remove bad row, run PRODUCTION upgrade entry point (NO manual book map!) -> M.CASH gets MGMT!
    let mut fix_tx = up.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *fix_tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("DELETE FROM public.fin_account_version WHERE id = $1")
        .bind(bad_ver_id.as_str())
        .execute(&mut *fix_tx)
        .await
        .map_err(|e| e.to_string())?;
    fix_tx.commit().await.map_err(|e| e.to_string())?;

    apply_coa_dimensions_migration(&up)
        .await
        .map_err(|e| e.to_string())?;

    let (kept_id, kept_scope): (String, String) = sqlx::query_as(
        "SELECT id, book_scope FROM public.fin_account WHERE org_id = $1 AND code = 'M.CASH'",
    )
    .bind(ctx.org_id.as_str())
    .fetch_one(&up)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(kept_id, legacy_acc_id.as_str());
    assert_eq!(kept_scope, "MGMT");

    let (v_from, v_to): (String, Option<String>) =
        sqlx::query_as("SELECT valid_from, valid_to FROM public.fin_account_version WHERE id = $1")
            .bind(legacy_ver_id.as_str())
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(v_from, "2025-01-01");
    assert_eq!(v_to.as_deref(), Some("2026-01-01"));

    // Same code 'M.CASH' can now coexist in 'RSBU' book_scope without violating uniqueness!
    let mut coexist_tx = up.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
        .bind(ctx.org_id.as_str())
        .execute(&mut *coexist_tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.fin_account (id, org_id, created_at, code, book_scope, kind, currency, opened_on)
         VALUES ($1, $2, 2000, 'M.CASH', 'RSBU', 'active', 'RUB', '2026-01-01')",
    )
    .bind(AccountId::generate().as_str())
    .bind(ctx.org_id.as_str())
    .execute(&mut *coexist_tx)
    .await
    .map_err(|e| e.to_string())?;
    coexist_tx.commit().await.map_err(|e| e.to_string())?;

    // Re-running production migration on already-migrated DB is idempotent and preserves both scopes!
    apply_coa_dimensions_migration(&up)
        .await
        .map_err(|e| e.to_string())?;
    let scopes_after_rerun: Vec<String> = sqlx::query_scalar(
        "SELECT book_scope FROM public.fin_account WHERE org_id = $1 AND code = 'M.CASH' ORDER BY book_scope ASC",
    )
    .bind(ctx.org_id.as_str())
    .fetch_all(&up)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(scopes_after_rerun, vec!["MGMT", "RSBU"]);

    up.close().await;
    Ok(())
}

async fn host(pg: &TestPg19, ctx: &TenantCtx) -> Result<(PgPool, Router), String> {
    let pool = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "coa_runtime_pw"))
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
                id: "asn_coa_http".into(),
                org_id: ctx.org_id.clone(),
                user_id: ctx.actor_id.to_string(),
                role_id: "builtin.chief_accountant".into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".into(),
                grant_reason: "coa http test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    state.register_bearer_session(
        "coa-http-session",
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

async fn http_post(
    app: &Router,
    cmd_key: &str,
    idem: &str,
    body: &Value,
) -> Result<(StatusCode, bool, Bytes), String> {
    let req = Request::post(format!("/api/v1/metadata/commands/{cmd_key}"))
        .header("Authorization", "Bearer coa-http-session")
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", idem)
        .body(Body::from(
            canonicalize_jcs_string(body).map_err(|e| e.to_string())?,
        ))
        .map_err(|e| e.to_string())?;
    let r = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    let status = r.status();
    let replayed = r
        .headers()
        .get("X-Idempotency-Replayed")
        .is_some_and(|v| v == "true");
    let bytes = r
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    Ok((status, replayed, bytes))
}

async fn exercise_http_leased_tx2(pg: &TestPg19, ctx: &TenantCtx) -> Result<(), String> {
    let (pool, app) = host(pg, ctx).await?;
    let payload = json!({
        "profileJcs": MGMT_JCS,
        "currency": "USD",
        "effectiveOn": "2026-01-01"
    });
    let (st1, rep1, orig_bytes) = http_post(
        &app,
        "coa.profile.bootstrap",
        "coa-http-lease-boot-0001",
        &payload,
    )
    .await?;
    assert_eq!(
        st1,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&orig_bytes)
    );
    assert!(!rep1);

    // Restart HTTP host & pool, replay same Idempotency-Key -> byte-identical response!
    drop(app);
    pool.close().await;
    let (pool, app) = host(pg, ctx).await?;
    let (st2, rep2, replay_bytes) = http_post(
        &app,
        "coa.profile.bootstrap",
        "coa-http-lease-boot-0001",
        &payload,
    )
    .await?;
    assert_eq!(st2, StatusCode::CREATED);
    assert!(rep2);
    assert_eq!(replay_bytes, orig_bytes);

    // Mutated payload with same Idempotency-Key -> 422 conflict.
    let bad_payload = json!({
        "profileJcs": MGMT_JCS,
        "currency": "EUR",
        "effectiveOn": "2026-01-01"
    });
    let (st_conflict, _, _) = http_post(
        &app,
        "coa.profile.bootstrap",
        "coa-http-lease-boot-0001",
        &bad_payload,
    )
    .await?;
    assert_eq!(st_conflict, StatusCode::UNPROCESSABLE_ENTITY);

    // SemanticQuery over HTTP reads the persisted profile header.
    let req = Request::get(
        "/api/v1/metadata/views/coa.profile.current?filters=%7B%22profileId%22%3A%22mgmt_baseline%22%7D",
    )
    .header("Authorization", "Bearer coa-http-session")
    .body(Body::empty())
    .map_err(|e| e.to_string())?;
    let read = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    assert_eq!(read.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &read
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes(),
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(body["data"]["profileId"], "mgmt_baseline");
    assert_eq!(body["data"]["bookScope"], "MGMT");

    drop(app);
    pool.close().await;
    Ok(())
}
