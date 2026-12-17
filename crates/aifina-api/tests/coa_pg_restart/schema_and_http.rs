//! Book-scoped uniqueness, historical versions and HTTP lease replay after a same-version restart.

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{AccountId, PrefixedUlid, TenantCtx, canonicalize_jcs_string};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, TenantTx,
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

use super::{DB, MGMT_JCS, placement};

pub(super) async fn exercise(pg: &TestPg19, ctx: &TenantCtx) -> Result<(), String> {
    exercise_account_schema(pg, ctx).await?;
    exercise_http_leased_tx2(pg, ctx).await
}

async fn exercise_account_schema(pg: &TestPg19, ctx: &TenantCtx) -> Result<(), String> {
    const INSERT_ACCOUNT: &str =
        "INSERT INTO fin_account (id,org_id,created_at,book_scope,code,kind,currency,opened_on)
        VALUES ($1,$2,1000,$3,'TEST.CASH','active','USD','2025-01-01')";
    const INSERT_VERSION: &str = "INSERT INTO fin_account_version
        (id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,valid_to,recorded_at)
        VALUES ($1,$2,1000,$3,$4,'balance','active',TRUE,'{}','/',$5,$6,1000)";
    let account = AccountId::generate();
    let version = PrefixedUlid::generate("acv").map_err(|e| e.to_string())?;
    let statutory = AccountId::generate();
    let prologue = super::rls_and_guards::prologue(ctx)?;
    let dsn = pg.dsn(DB, "aifina_runtime", "coa_runtime_pw");
    let runtime = PgPool::connect(&dsn).await.map_err(|e| e.to_string())?;
    let mut tx = TenantTx::begin(&runtime, prologue.clone())
        .await
        .map_err(|e| e.to_string())?;
    for (id, scope) in [(&account, "MGMT"), (&statutory, "RSBU")] {
        sqlx::query(INSERT_ACCOUNT)
            .bind(id.as_str())
            .bind(ctx.org_id.as_str())
            .bind(scope)
            .execute(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
    }
    sqlx::query(INSERT_VERSION)
        .bind(version.as_str())
        .bind(ctx.org_id.as_str())
        .bind(account.as_str())
        .bind("TEST.CASH")
        .bind("2025-01-01")
        .bind("2026-01-01")
        .execute(tx.conn())
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    runtime.close().await;

    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "coa_admin_pw"))
        .await
        .map_err(|e| e.to_string())?;
    apply_coa_dimensions_migration(&admin)
        .await
        .map_err(|e| e.to_string())?;
    admin.close().await;
    let runtime = PgPool::connect(&dsn).await.map_err(|e| e.to_string())?;
    let mut tx = TenantTx::begin(&runtime, prologue.clone())
        .await
        .map_err(|e| e.to_string())?;
    let account_versions:Vec<(String,String,String,String)>=sqlx::query_as(
        "SELECT a.id,v.id,v.valid_from,v.valid_to FROM fin_account a JOIN fin_account_version v ON (a.org_id,a.id)=(v.org_id,v.account_id) WHERE a.org_id=$1 AND a.code='TEST.CASH' AND a.book_scope='MGMT'")
        .bind(ctx.org_id.as_str()).fetch_all(tx.conn()).await.map_err(|e|e.to_string())?;
    assert_eq!(
        account_versions,
        [(
            account.to_string(),
            version.to_string(),
            "2025-01-01".into(),
            "2026-01-01".into()
        )]
    );
    let statutory_id: String = sqlx::query_scalar(
        "SELECT id FROM fin_account WHERE org_id=$1 AND code='TEST.CASH' AND book_scope='RSBU'",
    )
    .bind(ctx.org_id.as_str())
    .fetch_one(tx.conn())
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(statutory_id, statutory.as_str());
    let duplicate = sqlx::query(INSERT_ACCOUNT)
        .bind(AccountId::generate().as_str())
        .bind(ctx.org_id.as_str())
        .bind("MGMT")
        .execute(tx.conn())
        .await;
    assert!(
        matches!(&duplicate, Err(sqlx::Error::Database(d)) if d.code().as_deref()==Some("23505") && d.constraint()==Some("fin_account_org_book_code_uq")),
        "{duplicate:?}"
    );
    tx.rollback().await.map_err(|e| e.to_string())?;

    let mut tx = TenantTx::begin(&runtime, prologue)
        .await
        .map_err(|e| e.to_string())?;
    let wrong = sqlx::query(INSERT_VERSION)
        .bind(
            PrefixedUlid::generate("acv")
                .map_err(|e| e.to_string())?
                .as_str(),
        )
        .bind(ctx.org_id.as_str())
        .bind(account.as_str())
        .bind("WRONG.CODE")
        .bind("2026-01-01")
        .bind("2027-01-01")
        .execute(tx.conn())
        .await;
    assert!(
        matches!(&wrong, Err(sqlx::Error::Database(d)) if d.code().as_deref()==Some("23503") && d.constraint()==Some("fk_fin_account_version_account_code")),
        "{wrong:?}"
    );
    tx.rollback().await.map_err(|e| e.to_string())?;
    runtime.close().await;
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
    crate::jwt_harness::on(&state).reg(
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
    #[path = "../support/seat_http.rs"]
    mod seat_http;
    Ok((
        pool,
        seat_http::client(router, ctx, crate::jwt_harness::router(Arc::new(state))).await?,
    ))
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
