//! PostgreSQL 19 durable restart, HTTP lease commit & replay, license epoch separation,
//! redacted HR PII, EgressPort NPD & bound EFS-1, restricted direction summary, RLS,
//! DB guards, late replacement fault rollback, concurrency, and real P3.6 upgrade tests.

use pg_session::client as seat_client;
#[path = "support/copilot_preview.rs"]
mod copilot_preview;
#[path = "month_close_pg_restart/licensed_host.rs"]
mod licensed_host;
#[path = "support/pg_session.rs"]
mod pg_session;
use licensed_bus::licensed_bus;
use licensed_host::{ensure_schema_and_orgs, open_with_payroll};
use seat_client::license as licensed_bus;

#[path = "month_close_pg_restart/guards_and_upgrade.rs"]
mod guards_and_upgrade;
#[path = "month_close_pg_restart/http_and_upgrade.rs"]
mod http_and_upgrade;
#[path = "month_close_pg_restart/payroll_checks.rs"]
mod payroll_checks;

use std::sync::{Arc, OnceLock};

use aifina_config_payroll::adapters::PayrollHandler;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::PrefixedUlid;
use aifina_ports::ports::payroll::PayrollCommandHandler;
use aifina_store_pg::{
    PgStoreError, TenantPrologueCtx, TenantTx, TenantTxPrologue, with_pg_tx_hook,
};
use aifina_testkit::TestPg19;
use aifina_testkit::document_scenario::Call;
use aifina_testkit::month_close_fixtures::{
    december_stage_data, march_stage_data, primary_memo_payload, rub_json,
};
use aifina_testkit::month_close_scenario::exercise_month_close_and_payroll;
use axum::http::{Request, StatusCode};
use guards_and_upgrade::{
    assert_pg_guards_under_axioma_app, assert_pg_zero_raw_pii, capture_pg_rollback_snap,
};
use http_and_upgrade::{http_post_as, open_http_host_with_owner, verify_p36_pg_upgrade};
use http_body_util::BodyExt;
use payroll_checks::exercise_pg_egress_and_direction_summary;
use serde_json::{Value, json};
use tower::ServiceExt;

use aifina_store_pg::metadata_database as database;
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

fn payroll_handler(
    eg: Arc<aifina_testkit::payroll_egress::ReceiptJournal>,
) -> Arc<dyn PayrollCommandHandler> {
    Arc::new(
        PayrollHandler::new(HrVaultKeys::derive_from_host_secret(&TEST_HOST_SECRET))
            .with_egress(eg),
    )
}

#[tokio::test]
async fn month_close_pbu18_hr_lite_http_lease_and_rls_survive_pg_restart() -> Result<(), String> {
    let pg = shared_pg()?;
    let (owner, foreign) = (ctx(), ctx());
    let (lic_epoch, period_epoch) = (42_i64, 7_i64);
    let admin = ensure_schema_and_orgs(pg, &[&owner, &foreign], lic_epoch, period_epoch).await?;

    let journal = Arc::new(aifina_testkit::payroll_egress::ReceiptJournal::default());
    let (pool, bus, reads) = open_with_payroll(pg, &[&owner, &foreign], journal.clone()).await?;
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
    let confirmed = exercise_pg_egress_and_direction_summary(
        (&bus, &reads),
        &owner,
        &scenario,
        &TEST_HOST_SECRET,
        async |b, c, call| command(b, c, call).await,
        async |r, c, k, v| query(r, c, k, v).await,
    )
    .await?;

    assert_eq!(journal.npd_calls(), 2);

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
        open_http_host_with_owner(pg, DB, &owner, placement, payroll_handler(journal.clone()))
            .await?;
    copilot_preview::copilot_preview(
        &app,
        "chief-session",
        json!({
            "bookCode": "RSBU",
            "currency": "RUB",
            "period": {"start": "2026-05-01", "end": "2026-05-31"}
        }),
    )
    .await?;
    payroll_checks::exercise_http_payroll(&app, &pool, &bus, &owner, confirmed, &journal).await?;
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
    // Persisted license state cannot substitute for admission by this writer.
    let (unchecked_pool, unchecked_bus, _) = open(pg, &[&owner]).await?;
    // Satisfy the seat gate to test the independent license admission check.
    let grant = bus.grant(&owner).await.map_err(|e| e.to_string())?;
    let missing = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(
        Some(grant),
        command(
            &unchecked_bus,
            &owner,
            Call::new(
                "ledger.month_close.run",
                "no-captured-license",
                json!({"bookCode": "RSBU", "postingPeriod": "2026-05"}),
            ),
        ),
    )
    .await;
    assert!(
        matches!(missing, Err(ref e) if e.contains("aifina.license.admission_required")),
        "{missing:?}"
    );
    unchecked_pool.close().await;
    let (denied_st, _, _) = http_post_as(
        &app,
        "chief-session",
        "/api/v1/ledger/month-close/run",
        "http-mc-rbac-denied-0001",
        &may_body,
    )
    .await?;
    assert_eq!(denied_st, StatusCode::FORBIDDEN);

    let (ok_st, rep1, first_body) = http_post_as(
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
    drop((first_body, app));
    http_pool.close().await;

    // The restarted HTTP host must replay the exact bytes persisted before the response was lost.
    let frozen_raw: String = sqlx::query_scalar(
        "SELECT result_json FROM public.cmd_receipt WHERE org_id=$1 AND idempotency_key='http-mc-lease-commit'",
    )
    .bind(owner.org_id.as_str())
    .fetch_one(&admin)
    .await
    .map_err(|e| e.to_string())?;
    let frozen_receipt: Value = serde_json::from_str(&frozen_raw).map_err(|e| e.to_string())?;
    assert_eq!(frozen_receipt["data"]["outcome"], json!("EXECUTED_FRESH"));
    assert!(
        !frozen_receipt["data"]["emittedEntryIds"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    let (http_pool2, app2) =
        open_http_host_with_owner(pg, DB, &owner, placement, payroll_handler(Arc::default()))
            .await?;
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
    assert_eq!(rep_bytes.as_ref(), frozen_raw.as_bytes());
    assert_eq!(rep_json, frozen_receipt);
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

    // Another tenant cannot read month-close, payroll or external delivery evidence.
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
        "hr_efs1_delivery_claim",
        "pay_calc_register",
        "pay_npd_receipt",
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
    let (pool, bus, reads) = open_with_payroll(pg, &[&owner, &foreign], Arc::default()).await?;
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
async fn concurrent_close_replacement_fault_rollback_and_journal_schema_upgrade()
-> Result<(), String> {
    let pg = shared_pg()?;
    let org_c = ctx();
    let admin = ensure_schema_and_orgs(pg, &[&org_c], 15, 3).await?;
    let (pool, bus, reads) = open_with_payroll(pg, &[&org_c], Arc::default()).await?;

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
    let mut stages = december_stage_data(&sc.direction_id, &sc.article_id, &sc.deferred_obj_ids);
    stages["vat170"]["taxableRevenueMinor"] = rub_json(500_000);
    // Match the 2,500 reduction in current tax with a 10,000 increase in taxable TD.
    stages["deferredTaxObjects"][0]["carryingBuMinor"] = rub_json(2_510_000);
    command(
        &bus,
        &org_c,
        Call::new(
            "ledger.month_close.inputs.set",
            "cc-jun-inp",
            json!({"bookCode": "RSBU", "postingPeriod": "2026-06", "stageData": stages}),
        ),
    )
    .await?;
    regimes_contention::june_close(&admin, &pool, &bus, &reads, &org_c)
        .await
        .map_err(|e| e.to_string())?;

    // 3. Real P3.6 predecessor PG upgrade preserving seals AND FX history!
    verify_p36_pg_upgrade(pg, &admin).await?;

    drop((reads, bus));
    pool.close().await;
    admin.close().await;
    Ok(())
}

#[path = "month_close_pg_restart/regimes_contention.rs"]
mod regimes_contention;

#[path = "month_close_pg_restart/ausn_redelivery.rs"]
mod ausn_redelivery;

#[cfg(test)]
#[path = "month_close_pg_restart/insurance.rs"]
mod insurance;
