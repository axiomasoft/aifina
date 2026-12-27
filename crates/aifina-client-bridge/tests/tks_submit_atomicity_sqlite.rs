//! Real SQLite3MC atomicity, mid-insert rollback, concurrent Q2 replay, and post-restart recovery for `ru.tks.submit`.
#![forbid(unsafe_code)]

#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[expect(dead_code, reason = "Reuse shared hardware-factor test enrollment")]
#[path = "support/filing_factor.rs"]
mod filing_factor;
#[expect(
    unused_macros,
    dead_code,
    reason = "Reuse shared encrypted local host bootstrap"
)]
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "support/transaction_inspection.rs"]
mod transaction_inspection;

use aifina_client_bridge::{api::*, with_client_version};
use aifina_core::{
    ActorId, ActorKind, OrgId, SessionId, TenantCtx, TenantId, canonicalize_jcs_string,
};
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_store_sqlite::three_slot_keystore::ThreeSlotKeystoreFile;
use aifina_testkit::{
    document_scenario::Call,
    tks_history::{ORG, TENANT},
    tks_receipts::{ID, filing, signature},
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc, time::Instant};
use tokio::sync::Barrier;
use transaction_inspection::inspect;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
type TestResult<T = ()> = Check<T>;

const PASSWORD: &str = "StoreTesting#2026!";
const Q2: &str = "Q2-tks-submit-atomicity-001";
const Q2B: &str = "Q2b-tks-submit-duplicate-002";
const R2: &str = "tax_01J0000000000000000000041M";
const ARTIFACT_SHA: &str = "2ebb711355fd55d5f562bec0f0b26ff02f953e5ea646c74421bd28e4f5743003";

fn denied<T>(r: Result<T, ProblemDetailsDto>, status: u16, code: &str) -> Check<ProblemDetailsDto> {
    let e = r.err().ok_or("expected error")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(e)
}

fn table_counts(dir: &str, org: &str, key: &str) -> Check<(i64, i64, i64, i64)> {
    inspect(dir, |db| {
        let outbox: i64 = db.query_row(
            "SELECT count(*) FROM ru_tax_submission_outbox WHERE org_id=?1",
            [org],
            |r| r.get(0),
        )?;
        let docflow: i64 = db.query_row(
            "SELECT count(*) FROM ru_tks_docflow WHERE org_id=?1",
            [org],
            |r| r.get(0),
        )?;
        let sys_signed: i64 = db.query_row(
            "SELECT count(*) FROM sys_outbox WHERE org_id=?1 AND topic='ru.tks.signed_container'",
            [org],
            |r| r.get(0),
        )?;
        let receipts: i64 = db.query_row(
            "SELECT count(*) FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2",
            [org, key],
            |r| r.get(0),
        )?;
        Ok((outbox, docflow, sys_signed, receipts))
    })
}

fn submit_body(submission_id: &str, issued_at: i64) -> Value {
    json!({
        "approvalIssuedAt": issued_at,
        "authorityCode": "7701",
        "returnId": R2,
        "submissionId": submission_id,
        "signatureB64": signature()
    })
}

fn isolated_nocapture(test: &str) -> Check<bool> {
    if std::env::var_os("TKS_TEST_ENROLLMENT").is_none() {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("enrollment.json");
        let status = std::process::Command::new(std::env::current_exe()?)
            .env("TKS_TEST_ENROLLMENT", &path)
            .env("AIFINA_UKEP_HUMAN_KEYS", &path)
            .env("AIFINA_TKS_HUMAN_KEYS", &path)
            .env("AIFINA_BANK_HUMAN_KEYS", &path)
            .env("AIFINA_BANK_PREFLIGHT_DIR", dir.path())
            .arg("--exact")
            .arg(test)
            .arg("--nocapture")
            .status()?;
        assert!(status.success());
        return Ok(true);
    }
    Ok(false)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tks_submit_mid_insert_rollback_concurrent_replay_and_restart_recovery() -> Check {
    if isolated_nocapture("tks_submit_mid_insert_rollback_concurrent_replay_and_restart_recovery")?
    {
        return Ok(());
    }

    let org = OrgId::parse(ORG)?;
    let (_root, dir, seal, org, init) = journal_host::initialize_for(org).await?;
    let close = async |core| -> Check {
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        Ok(())
    };
    close(init.core).await?;

    let (global, rows) = filing(false)?;
    inspect(&dir, |db| {
        db.execute(
            "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
             VALUES (?1,1000,'Test','RU','RUB','LEGAL_ENTITY',?2,1,'ACTIVE','{}')
             ON CONFLICT(id) DO UPDATE SET tenant_account_id=excluded.tenant_account_id",
            [org.as_str(), TENANT],
        )?;
        db.execute_batch(&global)?;
        db.execute_batch(&rows)?;
        Ok(())
    })?;

    let open = async || {
        open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await
    };

    let now = jiff::Timestamp::now().as_second();
    let q2_call = Call::new("ru.tks.submit", Q2, submit_body(ID, now));
    let q2_key = q2_call.idempotency.clone();

    // 1. Mid-insert abort on each table after the first insert:
    //    ru_tks_docflow (2nd), sys_outbox (3rd), and local_cmd_receipt (4th).
    //    Every failure must roll back the entire LocalImmediateTx leaving 0/0/0/0 rows.
    for (idx, table) in ["ru_tks_docflow", "sys_outbox", "local_cmd_receipt"]
        .into_iter()
        .enumerate()
    {
        inspect(&dir, |db| {
            db.execute_batch(&format!(
                "CREATE TRIGGER abort_tks_mid_insert BEFORE INSERT ON {table} \
                 BEGIN SELECT RAISE(ABORT, 'injected mid-insert abort on {table}'); END;"
            ))?;
            Ok(())
        })?;
        let core = open().await?;
        let env =
            filing_factor::approved_call(&org, q2_call.clone(), "tax.declaration.sign_submit")?;
        let err = dispatch_command(&core, env)
            .await
            .expect_err("mid-insert abort must fail");
        assert_eq!(
            err.status, 500,
            "step {idx} ({table}) must hit injected SQLite trigger (500 storage error), got {err:?}"
        );
        close(core).await?;
        let counts = table_counts(&dir, org.as_str(), &q2_key)?;
        assert_eq!(
            counts,
            (0, 0, 0, 0),
            "mid-insert abort on {table} left orphan rows: {counts:?}"
        );
        inspect(&dir, |db| {
            db.execute_batch("DROP TRIGGER abort_tks_mid_insert;")?;
            Ok(())
        })?;
    }

    // 2. Concurrent Q2 replay from two simultaneous callers + single-writer OS lock check.
    let core = Arc::new(open().await?);
    let env_a = filing_factor::approved_call(&org, q2_call.clone(), "tax.declaration.sign_submit")?;
    let env_b = env_a.clone();
    let gate = Arc::new(Barrier::new(2));
    let c_a = Arc::clone(&core);
    let g_a = Arc::clone(&gate);
    let h_a = tokio::spawn(async move {
        g_a.wait().await;
        dispatch_command(&c_a, env_a).await
    });
    let c_b = Arc::clone(&core);
    let g_b = Arc::clone(&gate);
    let h_b = tokio::spawn(async move {
        g_b.wait().await;
        dispatch_command(&c_b, env_b).await
    });
    let (res_a, res_b) = tokio::try_join!(h_a, h_b)?;
    let r_a = res_a?;
    let r_b = res_b?;
    assert_eq!(r_a.aggregate_id, ID);
    assert_eq!(r_b.aggregate_id, ID);
    assert_eq!(r_a.cmd_receipt_id, r_b.cmd_receipt_id);
    assert_ne!(
        r_a.idempotency_replayed, r_b.idempotency_replayed,
        "exactly one concurrent Q2 caller must commit and the other must replay"
    );
    let expected_receipt_id = r_a.cmd_receipt_id.clone();

    // A second independent SqliteLifecycleHost writer on the same store must be blocked by OS lock.
    let ks =
        ThreeSlotKeystoreFile::read_from_file(&Path::new(&dir).join("standalone.aifina.keystore"))?;
    let bundle = ks.unlock_with_master_password(PASSWORD.as_bytes())?;
    assert!(
        SqliteLifecycleHost::open(
            Path::new(&dir).join("standalone.aifina"),
            &bundle.dek_zeroizing(),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
        .is_err(),
        "second writer connection must be blocked while primary host is open"
    );

    // Second idempotency key Q2b for the same (org, authority, artifact) must be rejected.
    let dup_env = filing_factor::approved_call(
        &org,
        Call::new(
            "ru.tks.submit",
            Q2B,
            submit_body("tax_01J00000000000000000000732", now),
        ),
        "tax.declaration.sign_submit",
    )?;
    let dup_err = dispatch_command(&core, dup_env)
        .await
        .expect_err("duplicate artifact under Q2b must be rejected");
    assert!(dup_err.status >= 400, "{dup_err:?}");

    // Foreign organization dispatch is denied with 403 and leaves zero foreign rows.
    let foreign_org = OrgId::generate();
    let foreign_env = journal_host::envelope(
        &foreign_org,
        Call::new("ru.tks.submit", Q2, submit_body(ID, now)),
    )?;
    denied(
        dispatch_command(&core, foreign_env).await,
        403,
        "aifina.auth.org_mismatch",
    )?;

    // Drop receipts (simulate lost response after commit, before client display) and restart SQLite.
    drop((r_a, r_b));
    let core = Arc::try_unwrap(core).map_err(|_| "core still referenced")?;
    close(core).await?;

    // Verify durable counts on disk before restart recovery: exactly 1/1/1/1 and 0 external PDOs.
    assert_eq!(table_counts(&dir, org.as_str(), &q2_key)?, (1, 1, 1, 1));
    inspect(&dir, |db| {
        let state: String = db.query_row(
            "SELECT state FROM ru_tks_docflow WHERE org_id=?1 AND id=?2",
            [org.as_str(), ID],
            |r| r.get(0),
        )?;
        let outbox_status: String = db.query_row(
            "SELECT status FROM sys_outbox WHERE org_id=?1 AND event_id=?2 AND topic='ru.tks.signed_container'",
            [org.as_str(), ID],
            |r| r.get(0),
        )?;
        let pdo_cnt: i64 = db.query_row(
            "SELECT count(*) FROM sys_outbox WHERE org_id=?1 AND topic='ru.tks.pdo'",
            [org.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            (state.as_str(), outbox_status.as_str(), pdo_cnt),
            ("QUEUED", "PENDING", 0)
        );
        Ok(())
    })?;

    // 3. Post-restart recovery by Q2 without a new signature, measuring actual recovery time.
    let t0 = Instant::now();
    let core = open().await?;
    let raw_recovered = query_metadata(
        &core,
        "core.action_result.read".into(),
        canonicalize_jcs_string(&json!({"attemptKey": q2_key}))?,
    )
    .await?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    eprintln!("TKS_SUBMIT_RECOVERY_SECS={recovery_secs:.6}");
    assert!(recovery_secs < 10.0, "recovery took {recovery_secs:.3}s");

    let recovered: Value = serde_json::from_str(&raw_recovered)?;
    assert_eq!(recovered["result"], json!("queued"));
    assert_eq!(recovered["deliveryConfirmed"], json!(false));
    assert_eq!(recovered["operatorVerified"], json!(false));
    assert_eq!(recovered["retryAllowed"], json!(false));
    assert_eq!(recovered["cancelAllowed"], json!(false));
    assert_eq!(recovered["submissionId"], json!(ID));
    assert_eq!(recovered["objectId"], json!(ID));
    assert_eq!(recovered["returnId"], json!(R2));
    assert_eq!(recovered["artifactSha256"], json!(ARTIFACT_SHA));
    assert_eq!(recovered["effects"], json!(1));
    assert_eq!(recovered["idempotencyReplayed"], json!(true));
    assert_eq!(recovered["receiptId"], json!(expected_receipt_id));

    // 4. Z182 post-enqueue access boundaries: policy_epoch revocation, wrong role,
    //    wrong session, foreign org, and old client (0.9) write block vs read continuity.
    let (_, _, _, base_ctx_res) = core.settlement_ports();
    let base_ctx = base_ctx_res?;

    let mut revoked_ctx = base_ctx.clone();
    revoked_ctx.policy_epoch = base_ctx.policy_epoch + 1;
    let err_revoked = denied(
        core.query_action_result_for_ctx(
            &revoked_ctx,
            &canonicalize_jcs_string(&json!({"attemptKey": q2_key}))?,
        )
        .await,
        403,
        "aifina.auth.permission_revoked",
    )?;
    assert!(!err_revoked.detail.contains(ID));

    let mut role_ctx = base_ctx.clone();
    role_ctx.active_role_id = "assistant".into();
    role_ctx.actor_kind = ActorKind::Ai;
    denied(
        core.query_action_result_for_ctx(
            &role_ctx,
            &canonicalize_jcs_string(&json!({"attemptKey": q2_key}))?,
        )
        .await,
        403,
        "aifina.auth.permission_denied",
    )?;

    let other_session = SessionId::generate();
    denied(
        core.query_action_result_for_ctx(
            &base_ctx,
            &canonicalize_jcs_string(&json!({
                "attemptKey": q2_key,
                "expectedSessionId": other_session.as_str()
            }))?,
        )
        .await,
        403,
        "aifina.auth.session_mismatch",
    )?;

    let mut foreign_ctx: TenantCtx = base_ctx.clone();
    foreign_ctx.org_id = OrgId::generate();
    foreign_ctx.tenant_id = TenantId::generate();
    foreign_ctx.actor_id = ActorId::generate();
    denied(
        core.query_action_result_for_ctx(
            &foreign_ctx,
            &canonicalize_jcs_string(&json!({"attemptKey": q2_key}))?,
        )
        .await,
        403,
        "aifina.authz.access_denied",
    )?;

    // Old client (0.9) cannot create a new submission (426), can read Q2 recovery state.
    let old_write_env = filing_factor::approved_call(
        &org,
        Call::new(
            "ru.tks.submit",
            "Q2-old-client-003",
            submit_body("tax_01J00000000000000000000733", now),
        ),
        "tax.declaration.sign_submit",
    )?;
    denied(
        with_client_version("0.9", dispatch_command(&core, old_write_env)).await,
        426,
        "aifina.contract.incompatible_version",
    )?;
    let old_read: Value = serde_json::from_str(
        &query_metadata(
            &core,
            "core.action_result.read".into(),
            canonicalize_jcs_string(&json!({"attemptKey": q2_key, "clientVersion": "0.9"}))?,
        )
        .await?,
    )?;
    assert_eq!(old_read["result"], json!("queued"));
    assert_eq!(old_read["deliveryConfirmed"], json!(false));
    assert_eq!(old_read["compatibility"]["writeAllowed"], json!(false));
    assert_eq!(old_read["compatibility"]["readAllowed"], json!(true));

    // Org-level projection still exposes the single QUEUED S2 for authorized successor reads.
    let outbox_rows: Value =
        serde_json::from_str(&query_metadata(&core, "ru.tks.outbox".into(), "{}".into()).await?)?;
    assert_eq!(outbox_rows.as_array().map(Vec::len), Some(1));
    assert_eq!(outbox_rows[0]["id"], json!(ID));
    assert_eq!(outbox_rows[0]["state"], json!("QUEUED"));

    close(core).await?;
    assert_eq!(table_counts(&dir, org.as_str(), &q2_key)?, (1, 1, 1, 1));
    Ok(())
}
