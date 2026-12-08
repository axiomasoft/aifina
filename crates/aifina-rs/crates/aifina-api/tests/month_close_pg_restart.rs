//! PostgreSQL 19 durable restart, HTTP lease commit & replay, license epoch separation,
//! redacted HR PII, EgressPort NPD & bound EFS-1, restricted direction summary, RLS,
//! DB guards, late replacement fault rollback, concurrency, and real P3.6 upgrade tests.

#[path = "month_close_pg_restart/guards_and_upgrade.rs"]
mod guards_and_upgrade;
#[path = "month_close_pg_restart/http_and_upgrade.rs"]
mod http_and_upgrade;
#[path = "month_close_pg_restart/payroll_checks.rs"]
mod payroll_checks;

use std::sync::{Arc, OnceLock};

use aifina_config_payroll::adapters::PayrollHandler;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_ports::ports::payroll::PayrollCommandHandler;
use aifina_store_pg::{
    PgCommandBus, PgPool, PgSemanticQuery, PgStoreError, TenantPrologueCtx, TenantTx,
    TenantTxPrologue, with_pg_tx_hook,
};
use aifina_testkit::TestPg19;
use aifina_testkit::document_scenario::Call;
use aifina_testkit::month_close_fixtures::{
    december_stage_data, march_stage_data, primary_memo_payload, rub_json, valid_inn12,
};
use aifina_testkit::month_close_scenario::{
    exercise_month_close_and_payroll, seed_month_close_tax_pack_sql,
};
use axum::http::{Request, StatusCode};
use guards_and_upgrade::{
    MockEgressPort, assert_pg_guards_under_axioma_app, assert_pg_zero_raw_pii,
    capture_pg_rollback_snap, configure_pg_org_rub_and_license,
};
use http_and_upgrade::{http_post_as, open_http_host_with_owner, verify_p36_pg_upgrade};
use http_body_util::BodyExt;
use payroll_checks::exercise_pg_egress_and_direction_summary;
use serde_json::{Value, json};
use tower::ServiceExt;

#[path = "../../aifina-store-pg/tests/support/metadata_database.rs"]
mod database;
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;

const DB: &str = "month_close_restart";
const TEST_HOST_SECRET: [u8; 32] = [0x6B; 32];

fn shared_pg() -> Result<&'static TestPg19, String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| TestPg19::start("month-close", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)
}

fn payroll_handler() -> Arc<dyn PayrollCommandHandler> {
    let eg = Arc::new(MockEgressPort {
        npd_inn: valid_inn12([7, 7, 0, 7, 0, 8, 3, 8, 9, 3]),
        npd_issued_on: "2026-04-10".into(),
        npd_amount_minor: 50_000,
    });
    Arc::new(
        PayrollHandler::new(HrVaultKeys::derive_from_host_secret(&TEST_HOST_SECRET))
            .with_egress(eg),
    )
}

async fn open_with_payroll(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
) -> Result<(PgPool, PgCommandBus, PgSemanticQuery), String> {
    let (pool, bus, reads) = open(pg, contexts).await?;
    Ok((pool, bus.with_payroll_handler(payroll_handler()), reads))
}

async fn ensure_schema_and_orgs(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
    lic_epoch: i64,
    period_epoch: i64,
) -> Result<PgPool, String> {
    static SCHEMA_READY: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    SCHEMA_READY
        .get_or_try_init(|| async {
            let boot = initialize(pg, &[]).await?;
            sqlx::raw_sql(sqlx::AssertSqlSafe(seed_month_close_tax_pack_sql()))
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
        configure_pg_org_rub_and_license(&admin, c, lic_epoch, period_epoch).await?;
    }
    Ok(admin)
}

#[tokio::test]
async fn month_close_pbu18_hr_lite_http_lease_and_rls_survive_pg_restart() -> Result<(), String> {
    let pg = shared_pg()?;
    let (owner, foreign) = (ctx(), ctx());
    let (lic_epoch, period_epoch) = (42_i64, 7_i64);
    let admin = ensure_schema_and_orgs(pg, &[&owner, &foreign], lic_epoch, period_epoch).await?;

    let (pool, bus, reads) = open_with_payroll(pg, &[&owner, &foreign]).await?;
    let scenario = exercise_month_close_and_payroll(
        async |c| command(&bus, &owner, c).await,
        async |k: &str, v| query(&reads, &owner, k, v).await,
    )
    .await?;

    // Verify license_admission_epoch came from licensing (42), NOT fin_period_lock (7)!
    let runs_q = query(
        &reads,
        &owner,
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
    )
    .await?;
    assert_eq!(runs_q["runs"][1]["licenseAdmissionEpoch"], json!(lic_epoch));
    assert_ne!(
        runs_q["runs"][1]["licenseAdmissionEpoch"],
        json!(period_epoch)
    );

    // Verify EFS-1 bound HumanActorProof + EgressPort delivery, NPD payout, and direction-restricted summary!
    exercise_pg_egress_and_direction_summary(
        (&admin, &bus, &reads),
        &owner,
        &scenario,
        &TEST_HOST_SECRET,
        async |b, c, call| command(b, c, call).await,
        async |r, c, k, v| query(r, c, k, v).await,
    )
    .await?;

    // HTTP 9-barrier pipeline: preflight OK, chief_accountant -> 403, authorized owner -> 201 commit via lease,
    // discard response, close & reopen HTTP host, replay -> X-Idempotency-Replayed: true & unchanged effects!
    let may_rev = primary_memo_payload(
        &scenario.account_versions,
        "2026-05-15",
        "2026-Q2",
        &scenario.direction_id,
        &scenario.article_id,
        &scenario.party_id,
        &scenario.contract_id,
        "62.01",
        "90.01.1",
        "M.AR",
        "M.REV",
        1_000_000,
        1_000_000,
        None,
    );
    command(
        &bus,
        &owner,
        Call::new("ledger.post_manual_memo", "gl-may-rev", may_rev),
    )
    .await?;
    command(&bus, &owner, Call::new("ledger.month_close.inputs.set", "mc-inputs-may", json!({"bookCode": "RSBU", "postingPeriod": "2026-05", "stageData": december_stage_data(&scenario.direction_id, &scenario.article_id, &scenario.deferred_obj_ids)}))).await?;

    let (http_pool, app) =
        open_http_host_with_owner(pg, DB, &owner, placement, payroll_handler()).await?;
    let pre_req = Request::get("/api/v1/ledger/periods/2026-05/preflight?bookCode=RSBU")
        .header("Authorization", "Bearer chief-session")
        .body(axum::body::Body::empty())
        .map_err(|e| e.to_string())?;
    let pre_resp = app
        .clone()
        .oneshot(pre_req)
        .await
        .map_err(|e| e.to_string())?;
    assert!(pre_resp.status().is_success());
    let pre_v: Value = serde_json::from_slice(
        &pre_resp
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes(),
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(pre_v["data"]["passed"], json!(true));

    let may_body = json!({"bookCode": "RSBU", "postingPeriod": "2026-05"});
    let (denied_st, _, _) = http_post_as(
        &app,
        "chief-session",
        "/api/v1/ledger/month-close/run",
        "http-mc-rbac-denied-0001",
        &may_body,
    )
    .await?;
    assert_eq!(denied_st, StatusCode::FORBIDDEN);

    let (ok_st, rep1, _discarded_body) = http_post_as(
        &app,
        "owner-session",
        "/api/v1/ledger/month-close/run",
        "http-mc-lease-commit",
        &may_body,
    )
    .await?;
    assert_eq!(ok_st, StatusCode::CREATED);
    assert!(!rep1);
    let snap_after_http =
        capture_pg_rollback_snap(&admin, owner.org_id.as_str(), "2026-05").await?;
    assert_eq!(snap_after_http.runs.len(), 1);
    assert_eq!(snap_after_http.runs[0].1, "SUCCEEDED");
    drop(app);
    http_pool.close().await;

    // Reopen fresh Axum HTTP host & pool, replay same POST -> replayed receipt + unchanged effects + 409 on conflict!
    let (http_pool2, app2) =
        open_http_host_with_owner(pg, DB, &owner, placement, payroll_handler()).await?;
    let (rep_st, rep2, rep_bytes) = http_post_as(
        &app2,
        "owner-session",
        "/api/v1/ledger/month-close/run",
        "http-mc-lease-commit",
        &may_body,
    )
    .await?;
    assert_eq!(rep_st, StatusCode::CREATED);
    assert!(
        rep2,
        "reopened HTTP host must replay committed lease receipt"
    );
    let rep_json: Value = serde_json::from_slice(&rep_bytes).map_err(|e| e.to_string())?;
    assert_eq!(
        rep_json["data"]["closeRunId"],
        json!(snap_after_http.runs[0].0)
    );
    assert_eq!(rep_json["data"]["pbu18IdentityResidual"], rub_json(0));
    assert_eq!(
        capture_pg_rollback_snap(&admin, owner.org_id.as_str(), "2026-05").await?,
        snap_after_http
    );
    let mut bad_may = may_body.clone();
    bad_may["auditReason"] = json!("tampered-http");
    let (conf_st, _, conf_bytes) = http_post_as(
        &app2,
        "owner-session",
        "/api/v1/ledger/month-close/run",
        "http-mc-lease-commit",
        &bad_may,
    )
    .await?;
    assert_eq!(conf_st, StatusCode::UNPROCESSABLE_ENTITY);
    let conf_v: Value = serde_json::from_slice(&conf_bytes).map_err(|e| e.to_string())?;
    assert_eq!(
        conf_v["code"],
        json!("aifina.idempotency.fingerprint_mismatch")
    );
    drop(app2);
    http_pool2.close().await;

    // Cross-tenant RLS across ALL 10 new tables under `axioma_app`!
    let p_for = TenantPrologueCtx::from_verified_tenant_ctx(&foreign, 1, false)
        .map_err(|e| e.to_string())?;
    let mut rtx = TenantTx::begin(&pool, TenantTxPrologue::read(p_for))
        .await
        .map_err(|e| e.to_string())?;
    for tbl in [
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
            "SELECT COUNT(*) FROM public.{tbl}"
        )))
        .fetch_one(rtx.conn())
        .await
        .map_err(|e| format!("{tbl}: {e}"))?;
        assert_eq!(cnt, 0, "foreign tenant must see 0 rows in {tbl}");
    }
    rtx.commit().await.map_err(|e| e.to_string())?;

    // Full pool shutdown & reopen!
    drop((reads, bus));
    pool.close().await;
    let (pool, bus, reads) = open_with_payroll(pg, &[&owner, &foreign]).await?;
    scenario
        .verify_after_restart(
            async |c| command(&bus, &owner, c).await,
            async |k: &str, v| query(&reads, &owner, k, v).await,
        )
        .await?;
    assert_pg_zero_raw_pii(&admin, owner.org_id.as_str()).await?;
    assert_pg_guards_under_axioma_app(&pool, &owner).await?;

    drop((reads, bus));
    pool.close().await;
    admin.close().await;
    Ok(())
}

#[tokio::test]
async fn concurrent_close_replacement_fault_rollback_and_p36_upgrade() -> Result<(), String> {
    let pg = shared_pg()?;
    let org_c = ctx();
    let admin = ensure_schema_and_orgs(pg, &[&org_c], 15, 3).await?;
    let (pool, bus, reads) = open_with_payroll(pg, &[&org_c]).await?;

    // 1. Complete a real SUCCEEDED Run 1 on `2026-03`, then inject late faults during replacement!
    let sc = exercise_month_close_and_payroll(
        async |c| command(&bus, &org_c, c).await,
        async |k: &str, v| query(&reads, &org_c, k, v).await,
    )
    .await?;
    let new_objs = [
        PrefixedUlid::generate("ast")
            .map_err(|e| e.to_string())?
            .to_string(),
        PrefixedUlid::generate("ast")
            .map_err(|e| e.to_string())?
            .to_string(),
        PrefixedUlid::generate("ast")
            .map_err(|e| e.to_string())?
            .to_string(),
    ];
    command(
        &bus,
        &org_c,
        Call::new(
            "ledger.month_close.inputs.set",
            "cc-new-inp",
            json!({
                "bookCode": "RSBU", "postingPeriod": "2026-03",
                "stageData": march_stage_data(&sc.direction_id, &sc.article_id, &new_objs)?
            }),
        ),
    )
    .await?;
    let pre_snap = capture_pg_rollback_snap(&admin, org_c.org_id.as_str(), "2026-03").await?;
    let fault: aifina_store_pg::PgTx2Hook =
        Arc::new(|_| Box::pin(async { Err(PgStoreError::Backend("injected_late_fault".into())) }));
    let fail = with_pg_tx_hook(
        fault,
        command(
            &bus,
            &org_c,
            Call::new(
                "ledger.month_close.run",
                "cc-replace-fault",
                json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
            ),
        ),
    )
    .await;
    assert!(
        fail.is_err(),
        "late TX hook fault during replacement must abort"
    );
    assert_eq!(
        capture_pg_rollback_snap(&admin, org_c.org_id.as_str(), "2026-03").await?,
        pre_snap,
        "late fault during replacement must preserve prior period, runs, entries, seals, snapshots, outbox, and receipts"
    );

    // 2. Concurrent month-close race on fresh `2026-06`: two simultaneous commands -> 1 SUCCEEDED run!
    let jun_rev = primary_memo_payload(
        &sc.account_versions,
        "2026-06-15",
        "2026-Q2",
        &sc.direction_id,
        &sc.article_id,
        &sc.party_id,
        &sc.contract_id,
        "62.01",
        "90.01.1",
        "M.AR",
        "M.REV",
        500_000,
        500_000,
        None,
    );
    command(
        &bus,
        &org_c,
        Call::new("ledger.post_manual_memo", "gl-jun-rev", jun_rev),
    )
    .await?;
    command(&bus, &org_c, Call::new("ledger.month_close.inputs.set", "cc-jun-inp", json!({"bookCode": "RSBU", "postingPeriod": "2026-06", "stageData": december_stage_data(&sc.direction_id, &sc.article_id, &sc.deferred_obj_ids)}))).await?;
    let run_p = json!({"bookCode": "RSBU", "postingPeriod": "2026-06"});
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
    let raced = query(
        &reads,
        &org_c,
        "fin.month_close_run",
        json!({"bookCode": "RSBU", "postingPeriod": "2026-06"}),
    )
    .await?;
    assert_eq!(raced["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(raced["runs"][0]["status"], json!("SUCCEEDED"));

    // 3. Real P3.6 predecessor PG upgrade preserving seals AND FX history!
    verify_p36_pg_upgrade(pg, &admin).await?;

    drop((reads, bus));
    pool.close().await;
    admin.close().await;
    Ok(())
}
