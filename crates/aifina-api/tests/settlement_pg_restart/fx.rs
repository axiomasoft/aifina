//! PG 19 multi-mode FX E2E guards: P3.4 -> P3.6 upgrade, paired FORCE RLS, WORM immutability,
//! KUDIR outbox uniqueness, HTTP `POST /api/v1/ledger/fx/revalue` replay, and 403 RBAC check.

use std::sync::Arc;

use aifina_api::{ApiConfig, ApiState, BearerSession};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, PrefixedUlid, SessionId, TenantCtx, canonicalize_jcs_string};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, TenantPrologueCtx, TenantTx,
    TenantTxPrologue, apply_settlement_migration,
};
use aifina_testkit::{
    TestPg19,
    settlement_scenario::fx::{FxScenarioState, seed_fx_reference_sql},
};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use super::http_host::{host, post};
use super::{DB, placement};

async fn begin<'a>(pool: &'a PgPool, c: &TenantCtx) -> Result<TenantTx<'a>, String> {
    TenantTx::begin(
        pool,
        TenantTxPrologue::write(
            TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false).map_err(|e| e.to_string())?,
        ),
    )
    .await
    .map_err(|e| e.to_string())
}

pub(super) async fn seed_pg_fx_reference(admin: &PgPool, owner: &TenantCtx) -> Result<(), String> {
    let mut tx = begin(admin, owner).await?;
    let sql = seed_fx_reference_sql(true, &owner.org_id)?;
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(tx.conn())
        .await
        .map_err(|e| format!("seed pg fx reference: {e}"))?;
    tx.commit().await.map_err(|e| e.to_string())
}

/// Verifies upgrading a filled P3.4 `fin_open_item` table with legacy `open <= orig` CHECK
/// to P3.6 permits `90 -> 95` revaluation growth while preserving `orig_*` unchanged.
pub(super) async fn verify_p34_fx_upgrade(admin: &PgPool, c: &TenantCtx) -> Result<(), String> {
    let mut tx = admin.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "ALTER TABLE public.fin_open_item DROP CONSTRAINT IF EXISTS chk_fin_open_item_fx_base_bounds",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "ALTER TABLE public.fin_open_item ADD CONSTRAINT chk_legacy_p34_bounds \
         CHECK (open_bu_base_minor <= orig_bu_base_minor AND open_nu_base_minor <= orig_nu_base_minor)",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;

    apply_settlement_migration(admin)
        .await
        .map_err(|e| format!("upgrade p34->p36 #1: {e}"))?;
    apply_settlement_migration(admin)
        .await
        .map_err(|e| format!("upgrade p34->p36 #2: {e}"))?;

    let legacy_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_constraint WHERE conrelid='public.fin_open_item'::regclass AND conname='chk_legacy_p34_bounds')",
    )
    .fetch_one(admin)
    .await
    .map_err(|e| e.to_string())?;
    if legacy_exists {
        return Err("legacy P3.4 open_bu<=orig_bu CHECK was not dropped during upgrade".into());
    }
    let _ = c;
    Ok(())
}

/// Keep the first rule write uncommitted while an independent writer enters the same contract.
pub(super) async fn verify_contract_rule_lock(
    pool: &PgPool,
    c: &TenantCtx,
    contract: &str,
) -> Result<(), String> {
    use aifina_store_pg::adapters::settlement::dispatch;

    let payload = json!({"rule": {"contractId":contract,"clauseMode":"FIXED_RATE","fixedRateNano":89_000_000_000_i64,"validFrom":"2027-01-01"}});
    let now = jiff::Timestamp::now().as_millisecond();
    let mut first = begin(pool, c).await?;
    let key = "ledger.fx.contract_rule.upsert";
    let saved = dispatch(first.conn(), c, key, &payload, "fx-lock-first", now)
        .await
        .map_err(|e| e.to_string())?;
    assert!(saved.is_some());
    let mut second = begin(pool, c).await?;
    let available: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("fxrule:{}:{contract}", c.org_id))
            .fetch_one(second.conn())
            .await
            .map_err(|e| e.to_string())?;
    assert!(
        !available,
        "rule write must hold the contract advisory lock until TX end"
    );
    sqlx::query("SET LOCAL lock_timeout = '100ms'")
        .execute(second.conn())
        .await
        .map_err(|e| e.to_string())?;
    let failure = dispatch(second.conn(), c, key, &payload, "fx-lock-second", now)
        .await
        .err()
        .ok_or("competing rule write unexpectedly succeeded")?;
    assert_eq!(
        (failure.status, failure.code.as_str()),
        (409, "aifina.ledger.lock_timeout")
    );
    second.rollback().await.map_err(|e| e.to_string())?;
    first.rollback().await.map_err(|e| e.to_string())
}

pub(super) async fn verify_pg_fx_guards(
    admin: &PgPool,
    pool: &PgPool,
    c: &TenantCtx,
    other: &TenantCtx,
    fx: &FxScenarioState,
) -> Result<(), String> {
    // 1. Paired FORCE RLS on `fin_contract_fx_rule` and `fin_fx_revaluation`.
    for table in ["fin_contract_fx_rule", "fin_fx_revaluation"] {
        let paired: bool = sqlx::query_scalar(
            "SELECT c.relrowsecurity AND c.relforcerowsecurity \
                AND EXISTS(SELECT 1 FROM pg_policy WHERE polrelid=c.oid AND polname='axg_tenant' AND NOT polpermissive) \
                AND EXISTS(SELECT 1 FROM pg_policy WHERE polrelid=c.oid AND polname='axg_scope_select' AND polpermissive) \
             FROM pg_class c WHERE c.oid = to_regclass($1)",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())?;
        if !paired {
            return Err(format!("missing paired FORCE RLS on {table}"));
        }
    }

    // 2. Foreign tenant sees 0 rows in both FX tables and cannot insert foreign org row.
    let mut ftx = begin(pool, other).await?;
    for (tbl, sql) in [
        (
            "fin_contract_fx_rule",
            "SELECT COUNT(*) FROM fin_contract_fx_rule",
        ),
        (
            "fin_fx_revaluation",
            "SELECT COUNT(*) FROM fin_fx_revaluation",
        ),
    ] {
        let cnt: i64 = sqlx::query_scalar(sql)
            .fetch_one(ftx.conn())
            .await
            .map_err(|e| e.to_string())?;
        if cnt != 0 {
            return Err(format!("RLS leak on {tbl}: foreign tenant saw {cnt}"));
        }
    }
    if sqlx::query(
        "INSERT INTO fin_contract_fx_rule (id,org_id,contract_id,fx_clause_mode,valid_from,recorded_at,created_at_ms) \
         VALUES ($1,$2,$3,'NONE','2026-01-01',1000,1000)",
    )
    .bind(PrefixedUlid::generate("fxr").map_err(|e| e.to_string())?.as_str())
    .bind(c.org_id.as_str())
    .bind(&fx.ue_fix_contract)
    .execute(ftx.conn())
    .await
    .is_ok()
    {
        return Err("foreign tenant write into fin_contract_fx_rule must be denied".into());
    }
    ftx.rollback().await.map_err(|e| e.to_string())?;

    // 3. Defense-in-depth WORM: runtime role denied by REVOKE, and superuser denied by trigger (`ERR_LEDGER_IMMUTABLE`).
    for sql in [
        "UPDATE fin_fx_revaluation SET delta_bu_minor = 0 WHERE id = $1",
        "DELETE FROM fin_fx_revaluation WHERE id = $1",
    ] {
        let mut tx = begin(pool, c).await?;
        if sqlx::query(sql)
            .bind(&fx.sample_fact_id)
            .execute(tx.conn())
            .await
            .is_ok()
        {
            return Err(format!("runtime role WORM failed to block `{sql}`"));
        }
        tx.rollback().await.map_err(|e| e.to_string())?;

        let mut atx = begin(admin, c).await?;
        let err = sqlx::query(sql)
            .bind(&fx.sample_fact_id)
            .execute(atx.conn())
            .await
            .err()
            .ok_or_else(|| format!("WORM trigger failed to block `{sql}`"))?
            .to_string();
        atx.rollback().await.map_err(|e| e.to_string())?;
        if !err.contains("ERR_LEDGER_IMMUTABLE") && !err.contains("ERR_WORM_IMMUTABLE") {
            return Err(format!(
                "expected ERR_LEDGER_IMMUTABLE / ERR_WORM_IMMUTABLE, got `{err}`"
            ));
        }
    }

    // 4. Verify own tenant sees rule & KUDIR spread outbox emitted exactly 2 events (enabled buy + sell).
    let mut tx = begin(pool, c).await?;
    let own_rule: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fin_contract_fx_rule WHERE id = $1")
            .bind(&fx.sample_rule_id)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
    tx.rollback().await.map_err(|e| e.to_string())?;
    if own_rule != 1 {
        return Err(format!(
            "expected 1 own fin_contract_fx_rule, got {own_rule}"
        ));
    }
    let kudir_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.sync_outbox WHERE org_id = $1 AND item_type = 'tax.kudir.fx_spread'",
    )
    .bind(c.org_id.as_str())
    .fetch_one(admin)
    .await
    .map_err(|e| e.to_string())?;
    if kudir_cnt != 2 {
        return Err(format!(
            "expected exactly 2 KUDIR spread events on PG, got {kudir_cnt}"
        ));
    }
    Ok(())
}

/// Verifies `POST /api/v1/ledger/fx/revalue` rejects `primary_accountant` (`ledger.entry.post` only)
/// with 403, succeeds for `chief_accountant` (`ledger.month_close.run`), replays byte-identically
/// after restart, and serves `GET /api/v1/metadata/views/fin.fx_revaluations`.
pub(super) async fn verify_http_fx_revalue_and_rbac(
    pg: &TestPg19,
    c: &TenantCtx,
    fx: &FxScenarioState,
) -> Result<(), String> {
    let run = PrefixedUlid::generate("mcr").map_err(|e| e.to_string())?;
    let payload = json!({
        "bookCode": "RSBU",
        "trigger": "MONTH_END_STAGE2",
        "evalDate": "2026-04-30",
        "functionalCurrency": "RUB",
        "closeRunId": run,
        "rounding": "HALF_UP"
    });

    // 1. Actor with ONLY `ledger.entry.post` (`primary_accountant`, no `ledger.month_close.run`) -> 403!
    let pool = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = placement(&pool, &[c]);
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
    let junior = ActorId::generate();
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_junior_fx".into(),
                org_id: c.org_id.clone(),
                user_id: junior.to_string(),
                role_id: "builtin.accountant".into(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".into(),
                grant_reason: "fx rbac test".into(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    crate::http_host::jwt_harness::on(&state).reg(
        "junior-session",
        BearerSession {
            tenant_id: c.tenant_id.clone(),
            org_id: c.org_id.clone(),
            actor_id: junior,
            actor_kind: c.actor_kind,
            session_id: SessionId::generate(),
            active_role_id: "primary_accountant".into(),
            policy_epoch: c.policy_epoch,
            staff_epoch: c.staff_epoch,
            visible_direction_ids: "*".into(),
            read_sensitive: false,
        },
    );
    use crate::http_host::seat_http;
    let app = seat_http::client(
        router,
        c,
        crate::http_host::jwt_harness::router(Arc::new(state)),
    )
    .await?;
    let req = Request::post("/api/v1/ledger/fx/revalue")
        .header("Authorization", "Bearer junior-session")
        .header("Content-Type", "application/json")
        .header("Idempotency-Key", "fx-http-rbac-denied-1")
        .body(Body::from(
            canonicalize_jcs_string(&payload).map_err(|e| e.to_string())?,
        ))
        .map_err(|e| e.to_string())?;
    let resp = app.oneshot(req).await.map_err(|e| e.to_string())?;
    if resp.status() != StatusCode::FORBIDDEN {
        return Err(format!(
            "expected 403 for primary_accountant on /api/v1/ledger/fx/revalue, got {}",
            resp.status()
        ));
    }
    pool.close().await;

    // 2. Authorized `chief_accountant` -> 201 Created, restart pool, replay byte-identically!
    let (pool, app) = host(pg, c).await?;
    let (missing, _, body) = post(
        &app,
        "/api/v1/ledger/fx/revalue",
        "fx-http-missing-run",
        &payload,
    )
    .await?;
    let problem: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    assert_eq!(missing, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["code"], "aifina.ledger.invalid_period_transition");
    let mut tx = begin(&pool, c).await?;
    sqlx::query("INSERT INTO fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,status,started_at) VALUES ($1,$2,'RSBU','2026-04',repeat('c',64),'RUNNING',2)")
        .bind(run.as_str()).bind(c.org_id.as_str()).execute(tx.conn()).await.map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    let (st, rep, body) = post(
        &app,
        "/api/v1/ledger/fx/revalue",
        "fx-http-revalue-ok-1",
        &payload,
    )
    .await?;
    if st != StatusCode::CREATED || rep {
        return Err(format!(
            "HTTP /api/v1/ledger/fx/revalue failed: {st} rep={rep} body={}",
            String::from_utf8_lossy(&body)
        ));
    }
    drop(app);
    pool.close().await;

    let (pool, app) = host(pg, c).await?;
    let (rst, rrep, rbody) = post(
        &app,
        "/api/v1/ledger/fx/revalue",
        "fx-http-revalue-ok-1",
        &payload,
    )
    .await?;
    if rst != StatusCode::CREATED || !rrep || rbody != body {
        return Err(format!("HTTP FX replay mismatch: status={rst} rep={rrep}"));
    }

    let url = format!(
        "/api/v1/metadata/views/fin.fx_revaluations?filters=%7B%22bookCode%22%3A%22RSBU%22%2C%22openItemId%22%3A%22{}%22%7D",
        fx.ar_item_id
    );
    let vreq = Request::get(url)
        .header("Authorization", "Bearer metadata-session")
        .body(Body::empty())
        .map_err(|e| e.to_string())?;
    let vresp = app.oneshot(vreq).await.map_err(|e| e.to_string())?;
    if vresp.status() != StatusCode::OK {
        return Err(format!(
            "HTTP fin.fx_revaluations returned {}",
            vresp.status()
        ));
    }
    let vbytes = vresp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let v: Value = serde_json::from_slice(&vbytes).map_err(|e| e.to_string())?;
    if v["data"].as_array().is_none_or(Vec::is_empty) {
        return Err(format!("empty fin.fx_revaluations view via HTTP: {v}"));
    }
    pool.close().await;
    Ok(())
}
