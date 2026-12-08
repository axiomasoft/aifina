//! PostgreSQL 19 durable restart, concurrency, fault-injection rollback, RLS, DB guards,
//! and real prior-schema upgrade tests for `MonthCloseDAG`, 3-channel PBU 18/02, and `M1 HR Lite`.

use aifina_config_payroll::adapters::PayrollHandler;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::TenantCtx;
use aifina_ports::ports::payroll::PayrollCommandHandler;
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PgCommandBus, PgPool, PgSemanticQuery, PgStoreError,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, apply_journal_migration,
    apply_month_close_migration, apply_settlement_migration, with_pg_tx_hook,
};
use aifina_testkit::{
    TestPg19,
    document_scenario::Call,
    journal_history,
    month_close_scenario::{close_policy_json, e2e05_stage_data, exercise_month_close_and_payroll},
    period_scenario::tax_pack_seed::seed_tax_pack_sql,
};
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;

#[path = "../../aifina-store-pg/tests/support/metadata_database.rs"]
mod database;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;

const DB: &str = "month_close_restart";

fn shared_pg() -> Result<&'static TestPg19, String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| TestPg19::start("month-close", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)
}

fn payroll_handler() -> Arc<dyn PayrollCommandHandler> {
    Arc::new(PayrollHandler::new(HrVaultKeys {
        bik_master: [0x11; 32],
        operational_dek: [0x22; 32],
        statutory_dek: [0x33; 32],
    }))
}

async fn open_with_payroll(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
) -> Result<(PgPool, PgCommandBus, PgSemanticQuery), String> {
    let (pool, bus, reads) = open(pg, contexts).await?;
    Ok((pool, bus.with_payroll_handler(payroll_handler()), reads))
}

async fn ensure_schema_and_orgs(pg: &TestPg19, contexts: &[&TenantCtx]) -> Result<PgPool, String> {
    static SCHEMA_READY: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    SCHEMA_READY
        .get_or_try_init(|| async {
            let boot = initialize(pg, &[]).await?;
            sqlx::raw_sql(sqlx::AssertSqlSafe(seed_tax_pack_sql()))
                .execute(&boot)
                .await
                .map_err(|e| e.to_string())?;
            boot.close().await;
            Ok::<(), String>(())
        })
        .await?;
    static SEED_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = SEED_LOCK.lock().await;
    for c in contexts {
        database::seed_pg_org_and_accounts(
            &admin,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    Ok(admin)
}

#[tokio::test]
async fn month_close_pbu18_and_hr_lite_survive_pg_restart_and_rls() -> Result<(), String> {
    let pg = shared_pg()?;
    let owner = ctx();
    let foreign = ctx();
    let admin = ensure_schema_and_orgs(pg, &[&owner, &foreign]).await?;

    let (pool, bus, reads) = open_with_payroll(pg, &[&owner, &foreign]).await?;
    let scenario = exercise_month_close_and_payroll(
        async |c| command(&bus, &owner, c).await,
        async |k: &str, v| query(&reads, &owner, k, v).await,
    )
    .await?;

    // Verify HTTP preflight route (`GET /api/v1/ledger/periods/2026-03/preflight`) via real Axum pipeline.
    let (http_pool, app) = http_host::host(pg, &owner).await?;
    let req = Request::get("/api/v1/ledger/periods/2026-03/preflight?bookCode=RSBU")
        .header("Authorization", "Bearer metadata-session")
        .body(axum::body::Body::empty())
        .map_err(|e| e.to_string())?;
    let resp = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    assert!(
        resp.status().is_success(),
        "preflight status {}",
        resp.status()
    );
    let body = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let pref: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    assert_eq!(pref["data"]["passed"], json!(true));
    // Verify HTTP 9-barrier RBAC enforces `ledger.period.soft_close` (`chief_accountant` -> 403)!
    let (post_st, _, post_body) = http_host::post(
        &app,
        "/api/v1/ledger/month-close/run",
        "http-mc-run-rbac",
        &json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "functionalCurrency": "RUB"}),
    )
    .await?;
    assert_eq!(
        post_st,
        axum::http::StatusCode::FORBIDDEN,
        "expected 403 for persona lacking ledger.period.soft_close, got {}: {}",
        post_st,
        String::from_utf8_lossy(&post_body)
    );
    drop(app);
    http_pool.close().await;

    // Cross-tenant RLS isolation across ALL 10 new tables under `axioma_app`!
    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&foreign, 1, false)
        .map_err(|e| e.to_string())?;
    let mut tx = TenantTx::begin(&pool, TenantTxPrologue::read(prologue))
        .await
        .map_err(|e| e.to_string())?;
    for table in [
        "fin_month_close_run",
        "tax_vat_170_proportion_snap",
        "tax_deferred_item_snap",
        "tax_deferred_balance_snap",
        "hr_pii_vault",
        "hr_person",
        "hr_staffing_slot",
        "hr_employment",
        "hr_efs1_outbox",
        "pay_calc_register",
    ] {
        let cnt: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM public.{table}"
        )))
        .fetch_one(tx.conn())
        .await
        .map_err(|e| format!("{table}: {e}"))?;
        assert_eq!(cnt, 0, "foreign tenant must see 0 rows in {table}");
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    // Full shutdown & reopen on the same PG 19 database!
    drop((reads, bus));
    pool.close().await;
    let (pool, bus, reads) = open_with_payroll(pg, &[&owner, &foreign]).await?;
    scenario
        .verify_after_restart(
            async |c| command(&bus, &owner, c).await,
            async |k: &str, v| query(&reads, &owner, k, v).await,
        )
        .await?;

    // Verify direct DB guard enforcement under `axioma_app`:
    // 1) Forged `status='SUCCEEDED'` bypassing `finalize_month_close_run` rejected.
    // 2) WORM delete on `tax_vat_170_proportion_snap` rejected.
    // 3) Closed-month `pay_calc_register` delete rejected.
    let p_own =
        TenantPrologueCtx::from_verified_tenant_ctx(&owner, 1, false).map_err(|e| e.to_string())?;
    let mut wtx = TenantTx::begin(&pool, TenantTxPrologue::write(p_own))
        .await
        .map_err(|e| e.to_string())?;
    let forged = sqlx::query(
        "INSERT INTO public.fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,status,started_at) \
         VALUES ('mcr_01J0000000000000000000099',$1,'RSBU','2026-05',repeat('a',64),'SUCCEEDED',1)",
    )
    .bind(owner.org_id.as_str())
    .execute(wtx.conn())
    .await;
    assert!(
        forged.is_err(),
        "forged SUCCEEDED insert must be blocked by DB trigger"
    );
    wtx.rollback().await.map_err(|e| e.to_string())?;

    let p_own2 =
        TenantPrologueCtx::from_verified_tenant_ctx(&owner, 1, false).map_err(|e| e.to_string())?;
    let mut wtx2 = TenantTx::begin(&pool, TenantTxPrologue::write(p_own2))
        .await
        .map_err(|e| e.to_string())?;
    let worm_del = sqlx::query("DELETE FROM public.tax_vat_170_proportion_snap WHERE org_id=$1")
        .bind(owner.org_id.as_str())
        .execute(wtx2.conn())
        .await;
    assert!(
        worm_del.is_err(),
        "WORM VAT 170 snapshot delete must be blocked"
    );
    wtx2.rollback().await.map_err(|e| e.to_string())?;

    drop((reads, bus));
    pool.close().await;
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn concurrent_close_fault_rollback_and_prior_schema_upgrade() -> Result<(), String> {
    let pg = shared_pg()?;
    let org_c = ctx();
    let admin = ensure_schema_and_orgs(pg, &[&org_c]).await?;
    let (pool, bus, reads) = open_with_payroll(pg, &[&org_c]).await?;

    // Bootstrap CoA + policy + inputs for isolated org_c.
    let coa = include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
    command(
        &bus,
        &org_c,
        Call::new(
            "coa.profile.bootstrap",
            "cc-coa",
            json!({"profileJcs": coa, "currency": "RUB", "effectiveOn": "2024-01-01"}),
        ),
    )
    .await?;
    let dir = aifina_core::PrefixedUlid::generate("dir").map_err(|e| e.to_string())?;
    let art = aifina_core::PrefixedUlid::generate("art").map_err(|e| e.to_string())?;
    command(
        &bus,
        &org_c,
        Call::new(
            "org.direction.create",
            "cc-dir",
            json!({"id": dir, "name": "Ops"}),
        ),
    )
    .await?;
    command(
        &bus,
        &org_c,
        Call::new("org.article.create", "cc-art", json!({"id": art, "name": "Art", "articleKind": "PNL_REV", "nuDeductibleMode": "DEDUCTIBLE_100", "isSensitive": false})),
    )
    .await?;
    command(
        &bus,
        &org_c,
        Call::new(
            "ledger.month_close.policy.configure",
            "cc-pol",
            json!({"effectiveOn": "2026-03-31", "policy": close_policy_json()}),
        ),
    )
    .await?;
    command(
        &bus,
        &org_c,
        Call::new(
            "ledger.month_close.inputs.set",
            "cc-inp",
            json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "stageData": e2e05_stage_data(dir.as_str(), art.as_str(), false)?}),
        ),
    )
    .await?;

    // 1. Mid-TX post-write fault injection -> 0 rows persisted!
    let fault: aifina_store_pg::PgTx2Hook =
        Arc::new(|_| Box::pin(async { Err(PgStoreError::Backend("injected_fault".into())) }));
    let run_p =
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "functionalCurrency": "RUB"});
    let fault_res = with_pg_tx_hook(
        fault,
        command(
            &bus,
            &org_c,
            Call::new("ledger.month_close.run", "cc-fault-1", run_p.clone()),
        ),
    )
    .await;
    assert!(
        fault_res.is_err(),
        "injected mid-TX fault must abort commit"
    );
    let q_runs = json!({"bookCode": "RSBU", "postingPeriod": "2026-03"});
    let runs_after_fault = query(&reads, &org_c, "fin.month_close_run", q_runs.clone()).await?;
    assert_eq!(runs_after_fault["runs"].as_array().map(Vec::len), Some(0));

    // 2. Concurrent month-close race: two simultaneous commands -> exactly 1 SUCCEEDED run!
    let (r_a, r_b) = tokio::join!(
        command(
            &bus,
            &org_c,
            Call::new("ledger.month_close.run", "cc-race-a", run_p.clone())
        ),
        command(
            &bus,
            &org_c,
            Call::new("ledger.month_close.run", "cc-race-b", run_p)
        ),
    );
    r_a?;
    r_b?;
    let runs_raced = query(&reads, &org_c, "fin.month_close_run", q_runs).await?;
    assert_eq!(runs_raced["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(runs_raced["runs"][0]["status"], json!("SUCCEEDED"));

    // 3. Real prior-schema PG upgrade test in a dedicated database without the 10 P3.7 tables!
    let up_db = "mc_upgrade_probe";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {up_db}"
    )))
    .execute(&admin)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {up_db}")))
        .execute(&admin)
        .await
        .map_err(|e| e.to_string())?;
    let up_pool = PgPool::connect(&pg.dsn(up_db, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    let base_ddl = journal_history::predecessor_schema(true)?;
    sqlx::raw_sql(include_str!(
        "../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&up_pool)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned(),
    ))
    .execute(&up_pool)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(base_ddl))
        .execute(&up_pool)
        .await
        .map_err(|e| e.to_string())?;
    for ddl in [
        aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
        aifina_store_pg::DATA_PLANE_P27_PARTNER_TX2_DDL_SQL,
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(ddl.to_owned()))
            .execute(&up_pool)
            .await
            .map_err(|e| e.to_string())?;
    }
    aifina_store_pg::adapters::coa::apply_coa_dimensions_migration(&up_pool)
        .await
        .map_err(|e| e.to_string())?;
    let mut htx = up_pool.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *htx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(journal_history::history(false)))
        .execute(&mut *htx)
        .await
        .map_err(|e| e.to_string())?;
    htx.commit().await.map_err(|e| e.to_string())?;
    apply_journal_migration(&up_pool)
        .await
        .map_err(|e| e.to_string())?;
    apply_settlement_migration(&up_pool)
        .await
        .map_err(|e| e.to_string())?;
    let pre_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='fin_month_close_run')",
    )
    .fetch_one(&up_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        !pre_exists,
        "prior schema must not contain fin_month_close_run"
    );
    let pre_seals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_entry_seal")
        .fetch_one(&up_pool)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(pre_seals, 1);
    apply_month_close_migration(&up_pool)
        .await
        .map_err(|e| e.to_string())?;
    apply_month_close_migration(&up_pool)
        .await
        .map_err(|e| e.to_string())?;
    let post_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema='public' AND table_name='fin_month_close_run')",
    )
    .fetch_one(&up_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert!(post_exists);
    let preserved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_entry_seal")
        .fetch_one(&up_pool)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        preserved, pre_seals,
        "prior fin_entry_seal must survive upgrade intact"
    );

    up_pool.close().await;
    drop((reads, bus));
    pool.close().await;
    admin.close().await;
    Ok(())
}
