use super::{
    AcceptSelectionRequest, accept_selection, accept_selection_with_hook, read_acceptance_receipt,
    read_acceptance_receipt_with_policy, read_receipt_query,
};
use crate::adapters::tax;
use crate::engines::bank::statement::{
    import_poll,
    tests::{Db, Fixture, setup_file},
};
use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money, ProblemDetails};
use aifina_ports::{BankStatementEntryStatus as Status, RawBankStatementEntry};
use aifina_treasury::statement_import::{
    CoverageStatus, INTERACTIVE_IMPORT_VERSION, ImportContractPolicy,
};
use rusqlite::{Connection, ErrorCode, TransactionBehavior, params};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const DAY0: &str = "2026-04-12";
const DAY1: &str = "2026-04-13";
const ACC0: &str = "40702810200000000001";

fn payment(
    ext: &str,
    sbp: Option<&str>,
    mutable: bool,
    date: &str,
    minor: i64,
    purpose: &str,
) -> Result<RawBankStatementEntry, Err> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: mutable,
        rrn: None,
        sbp_trx_id: sbp.map(str::to_owned),
        settled_rail: None,
        status: Status::PostedSettled,
        booking_date: BusinessDate::parse(date)?,
        amount: Money::new(minor, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Synthetic Counterparty".into(),
        counterparty_inn: "0000000000".into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    })
}

fn open_peer(path: &Path) -> Result<Connection, Err> {
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=0;")?;
    Ok(conn)
}

fn import_count_for_source(
    conn: &Connection,
    org: &str,
    acc: &str,
    source_sha256: &str,
) -> Result<i64, Err> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bnk_statement_import WHERE org_id=?1 AND account_id=?2 AND source_sha256=?3",
        params![org, acc, source_sha256],
        |r| r.get(0),
    )?)
}

fn total_import_count(conn: &Connection, org: &str, acc: &str) -> Result<i64, Err> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bnk_statement_import WHERE org_id=?1 AND account_id=?2",
        params![org, acc],
        |r| r.get(0),
    )?)
}

async fn seed_legacy_import(conn: &mut Connection, f: &Fixture) -> TestResult {
    let legacy_period = DateRange::new(BusinessDate::parse(DAY0)?, BusinessDate::parse(DAY0)?)?;
    let legacy = payment(
        "legacy-ext-0",
        Some("sbp-legacy-0"),
        false,
        DAY0,
        500_000,
        "Legacy prior import",
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Db::new(&tx, f);
    let _ = import_poll(
        db.tx(),
        &f.ctx,
        &f.cid,
        &aifina_ports::RawBankStatementBatch {
            account20: ACC0.into(),
            period: legacy_period,
            entries: vec![legacy],
        },
    )
    .await?;
    tx.commit()?;
    // Re-apply standard SQLite migration on a DB with existing legacy imports (idempotent).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tax::migrate(&tx).map_err(|e| format!("tax::migrate on legacy db: {e}"))?;
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn z110_file_sqlite_legacy_imports_lost_reply_reopen_and_replay_with_new_key() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("bank_z110.db");
    let (mut conn, f) = setup_file(&db_path)?;
    seed_legacy_import(&mut conn, &f).await?;

    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY1)?)?;
    let r = payment("ext-r", Some("sbp-r"), true, DAY1, 7_000_000, "Rent R")?;
    let u = payment("ext-u", Some("sbp-u"), true, DAY1, 7_000_000, "Service U")?;
    let source_sha = "d".repeat(64);
    let req1 = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: source_sha.clone(),
        intent_key: "intent-z110-file-1".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r, u],
        selected_indices: vec![0, 1],
        line_reasons: BTreeMap::new(),
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 10_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };

    let receipt1 = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &req1).await?;
        assert_eq!(rec.added_ids.len(), 2);
        assert_eq!(rec.duplicate_ids.len(), 0);
        assert_eq!(rec.last_confirmed_version, 2);
        tx.execute(
            "UPDATE bnk_statement_tx SET journal_entry_id=?3 WHERE org_id=?1 AND id=?2",
            params![
                f.ctx.org_id.as_str(),
                rec.added_ids[0].as_str(),
                f.j[0].as_str()
            ],
        )?;
        tx.commit()?;
        rec
    };
    // Simulate lost response and local process exit by closing the writer connection completely.
    drop(conn);

    // Reopen SQLite file from a brand-new connection.
    let reopen_started = Instant::now();
    let mut reopened = open_peer(&db_path)?;
    {
        let tx = reopened.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let found = read_acceptance_receipt(db.tx(), &f.ctx, "intent-z110-file-1")
            .await?
            .expect("receipt durable across reopen");
        assert_eq!(found.receipt_id, receipt1.receipt_id);
        assert_eq!(found.added_ids, receipt1.added_ids);
        let rows = db.load(&f.account.id).await?;
        assert_eq!(rows.len(), 3); // 1 legacy + R + U
        assert!(
            rows.iter()
                .any(|row| row.entry.external_entry_id == "legacy-ext-0")
        );
        assert!(
            rows.iter().any(|row| row.id == receipt1.added_ids[0]
                && row.journal_entry_id.as_ref() == Some(&f.j[0]))
        );
    }
    let recovery_secs = reopen_started.elapsed().as_secs_f64();
    println!("B27b Z110 recovery_secs={recovery_secs:.6}");
    assert!(recovery_secs < 5.0);

    // Replay the exact same bytes with a NEW intent_key from the reopened connection.
    let mut req2 = req1;
    req2.intent_key = "intent-z110-file-2".into();
    req2.expected_preview_version = 2;
    {
        let tx = reopened.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec2 = accept_selection(db.tx(), &f.ctx, &req2).await?;
        assert_eq!(rec2.added_ids.len(), 0);
        assert_eq!(rec2.duplicate_ids.len(), 2);
        let rows = db.load(&f.account.id).await?;
        assert_eq!(rows.len(), 3);
        assert!(
            rows.iter().any(|row| row.id == receipt1.added_ids[0]
                && row.journal_entry_id.as_ref() == Some(&f.j[0]))
        );
        tx.commit()?;
    }
    assert_eq!(
        import_count_for_source(
            &reopened,
            f.ctx.org_id.as_str(),
            f.account.id.as_str(),
            &source_sha
        )?,
        1
    );
    assert_eq!(
        total_import_count(&reopened, f.ctx.org_id.as_str(), f.account.id.as_str())?,
        2 // 1 legacy + 1 source S
    );
    Ok(())
}

#[tokio::test]
async fn z119_file_sqlite_mid_tx_abort_lock_isolation_reopen_and_concurrent_device() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("bank_z119.db");
    let (mut conn1, f) = setup_file(&db_path)?;
    seed_legacy_import(&mut conn1, &f).await?;

    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY1)?)?;
    let r = payment("ext-r", Some("sbp-r"), false, DAY1, 7_000_000, "Rent R")?;
    let u = payment("ext-u", Some("sbp-u"), false, DAY1, 7_000_000, "Service U")?;
    let source_sha = "e".repeat(64);
    let req = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: source_sha.clone(),
        intent_key: "intent-z119-file-1".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r, u],
        selected_indices: vec![0, 1],
        line_reasons: BTreeMap::new(),
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 20_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };

    // 1. Mid-transaction crash after row 1: verify peer connection sees 0 intermediate rows
    //    AND cannot acquire writer lock while transaction 1 is open.
    {
        let tx = conn1.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let db_path_ref = db_path.as_path();
        let org_str = f.ctx.org_id.as_str();
        let acc_str = f.account.id.as_str();
        let err = accept_selection_with_hook(db.tx(), &f.ctx, &req, |written| {
            if written == 1 {
                let mut peer = open_peer(db_path_ref).map_err(|e| {
                    ProblemDetails::from_code("aifina.test.peer_open", e.to_string())
                        .with_status(500)
                })?;
                let peer_rows: i64 = peer
                    .query_row(
                        "SELECT COUNT(*) FROM bnk_statement_tx WHERE org_id=?1 AND account_id=?2",
                        params![org_str, acc_str],
                        |row| row.get(0),
                    )
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.test.peer_read", e.to_string())
                            .with_status(500)
                    })?;
                assert_eq!(peer_rows, 1, "uncommitted row 1 must not be visible to peer");
                let peer_imports: i64 = peer
                    .query_row(
                        "SELECT COUNT(*) FROM bnk_statement_import WHERE org_id=?1 AND account_id=?2 AND source_sha256=?3",
                        params![org_str, acc_str, &source_sha],
                        |row| row.get(0),
                    )
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.test.peer_imp", e.to_string())
                            .with_status(500)
                    })?;
                assert_eq!(peer_imports, 0, "uncommitted import must not be visible");
                let lock_err = peer
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .expect_err("peer immediate writer lock must fail while tx1 holds lock");
                match lock_err {
                    rusqlite::Error::SqliteFailure(sqlite_err, _) => {
                        assert_eq!(sqlite_err.code, ErrorCode::DatabaseBusy);
                    }
                    other => panic!("expected SQLITE_BUSY, got {other:?}"),
                }
                return Err(ProblemDetails::from_code(
                    "aifina.test.mid_tx_abort",
                    "process interrupted after row 1 before commit",
                )
                .with_status(503));
            }
            Ok(())
        })
        .await
        .expect_err("mid-tx crash injected");
        assert_eq!(err.status, 503);
        // Drop transaction without commit -> full SQLite rollback.
    }
    drop(conn1);

    // 2. Reopen SQLite file on a fresh connection: 0 partial rows, legacy import intact.
    let mut conn2 = open_peer(&db_path)?;
    assert_eq!(
        import_count_for_source(
            &conn2,
            f.ctx.org_id.as_str(),
            f.account.id.as_str(),
            &source_sha
        )?,
        0
    );
    {
        let tx = conn2.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rows = db.load(&f.account.id).await?;
        assert_eq!(rows.len(), 1); // only legacy import
        assert!(
            read_acceptance_receipt(db.tx(), &f.ctx, "intent-z119-file-1")
                .await?
                .is_none()
        );
    }

    // 3. Retry same intent_key -> commits atomically, then drop connection immediately (lost reply).
    let committed = {
        let tx = conn2.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &req).await?;
        assert_eq!(rec.added_ids.len(), 2);
        assert_eq!(rec.last_confirmed_version, 2);
        tx.commit()?;
        rec
    };
    drop(conn2);

    // 4. Reopen on connection 3: verify receipt, movements, idempotent replay, and body conflict.
    let recovery_started = Instant::now();
    let mut conn3 = open_peer(&db_path)?;
    {
        let tx = conn3.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let found = read_acceptance_receipt(db.tx(), &f.ctx, "intent-z119-file-1")
            .await?
            .expect("receipt found after reopen");
        assert_eq!(found, committed);
        let rub_totals = found
            .totals_by_currency
            .get("RUB")
            .expect("RUB totals persisted in receipt");
        assert_eq!(rub_totals.new_inflow_minor, "0");
        assert_eq!(rub_totals.new_outflow_minor, "14000000");
        assert_eq!(rub_totals.total_outflow_minor, "14000000");
        assert_eq!(rub_totals.total_source_count, 2);
        assert_eq!(db.load(&f.account.id).await?.len(), 3);

        let replay = accept_selection(db.tx(), &f.ctx, &req).await?;
        assert!(replay.replayed);
        assert_eq!(replay.receipt_id, committed.receipt_id);
        assert_eq!(db.load(&f.account.id).await?.len(), 3);

        let mut tampered = req.clone();
        tampered.selected_indices = vec![0];
        let body_err = accept_selection(db.tx(), &f.ctx, &tampered)
            .await
            .expect_err("payload mismatch must be rejected");
        assert_eq!(body_err.status, 409);
        assert_eq!(body_err.code, "aifina.idempotency.payload_mismatch");
    }
    let recovery_secs = recovery_started.elapsed().as_secs_f64();
    println!("B27b Z119 recovery_secs={recovery_secs:.6}");
    assert!(recovery_secs < 5.0);
    // Verify original source positions (lineage) for R (index 0) and U (index 1) persisted across reopen.
    for (idx, (tx_id, expected_ext)) in committed
        .added_ids
        .iter()
        .zip(["ext-r", "ext-u"])
        .enumerate()
    {
        let raw_src: String = conn3.query_row(
            "SELECT sources_jcs FROM bnk_statement_tx_source WHERE org_id=?1 AND tx_id=?2",
            params![f.ctx.org_id.as_str(), tx_id.as_str()],
            |row| row.get(0),
        )?;
        let leaked_sync_rows: i64 = conn3.query_row(
            "SELECT COUNT(*) FROM bnk_sync_job WHERE org_id=?1 AND request_key LIKE 'tx_src:%'",
            params![f.ctx.org_id.as_str()],
            |row| row.get(0),
        )?;
        assert_eq!(leaked_sync_rows, 0);
        let parsed: serde_json::Value = serde_json::from_str(&raw_src)?;
        let src0 = &parsed["sources"][0];
        assert_eq!(src0["lineIndex"].as_u64(), Some(idx as u64));
        assert_eq!(src0["externalEntryId"].as_str(), Some(expected_ext));
        assert_eq!(src0["sourceSha256"].as_str(), Some(source_sha.as_str()));
    }

    // 5. Concurrent second device (separate connection) with stale preview version is rejected.
    let mut device2 = open_peer(&db_path)?;
    let mut stale = req;
    stale.intent_key = "intent-z119-device2".into();
    stale.expected_preview_version = 1;
    {
        let tx = device2.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let err = accept_selection(db.tx(), &f.ctx, &stale)
            .await
            .expect_err("stale preview must be rejected");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.stale_preview");
        assert_eq!(db.load(&f.account.id).await?.len(), 3);
    }
    Ok(())
}

#[tokio::test]
async fn z129_file_sqlite_upgrade_rollback_clean_session_and_incompatible_client() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("bank_z129.db");
    let (mut conn1, f) = setup_file(&db_path)?;
    seed_legacy_import(&mut conn1, &f).await?;

    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY1)?)?;
    let r = payment("ext-r", Some("sbp-r"), false, DAY1, 7_000_000, "Rent R")?;
    let u = payment("ext-u", Some("sbp-u"), false, DAY1, 7_000_000, "Service U")?;
    let req = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "f".repeat(64),
        intent_key: "intent-z129-1".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r, u],
        selected_indices: vec![0, 1],
        line_reasons: BTreeMap::new(),
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 30_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };

    // 1. Unfinished attempt before client upgrade (rolled back).
    {
        let tx = conn1.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let _ = accept_selection_with_hook(db.tx(), &f.ctx, &req, |written| {
            if written == 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.test.upgrade_interrupt",
                    "client restarted for upgrade before commit",
                )
                .with_status(503));
            }
            Ok(())
        })
        .await
        .expect_err("interrupted before commit");
    }
    drop(conn1);

    // 2. Upgraded compatible client opens DB and commits the acceptance.
    let committed = {
        let mut upgraded = open_peer(&db_path)?;
        let tx = upgraded.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &req).await?;
        assert_eq!(rec.added_ids.len(), 2);
        assert_eq!(rec.contract_version, INTERACTIVE_IMPORT_VERSION);
        tx.commit()?;
        rec
    };

    // 3. Roll back to previous compatible build (clean session, writes disabled, history readable).
    let rollback_policy = ImportContractPolicy::v2_enabled().rollback_disable_v2_announcement();
    let rollback_started = Instant::now();
    let mut rollback_conn = open_peer(&db_path)?;
    {
        let tx = rollback_conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let (neg, found) = read_acceptance_receipt_with_policy(
            db.tx(),
            &f.ctx,
            "intent-z129-1",
            INTERACTIVE_IMPORT_VERSION,
            &rollback_policy,
        )
        .await?;
        assert!(neg.read_only_historical);
        assert!(!neg.fallback_to_legacy);
        assert_eq!(found.expect("receipt readable after rollback"), committed);
        assert_eq!(db.load(&f.account.id).await?.len(), 3); // legacy + R + U preserved
        let recovery_secs = rollback_started.elapsed().as_secs_f64();
        println!("B27b Z129 rollback_read_recovery_secs={recovery_secs:.6}");
        assert!(recovery_secs < 5.0);

        // New writes are stopped on rollback without deleting new-version data.
        let mut blocked_write = req.clone();
        blocked_write.intent_key = "intent-z129-after-rollback".into();
        blocked_write.expected_preview_version = 2;
        blocked_write.accept_enabled = false;
        let write_err = accept_selection(db.tx(), &f.ctx, &blocked_write)
            .await
            .expect_err("new write stopped on rollback");
        assert_eq!(write_err.status, 409);
        assert_eq!(write_err.code, "aifina.bank.accept_disabled");
        assert_eq!(db.load(&f.account.id).await?.len(), 3);
    }

    // 4. Incompatible client (unsupported version "99") is stopped before send/write.
    let mut incompatible_conn = open_peer(&db_path)?;
    {
        let tx = incompatible_conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let mut bad_client = req;
        bad_client.intent_key = "intent-z129-v99".into();
        bad_client.expected_preview_version = 2;
        bad_client.contract_version = "99".into();
        let err = accept_selection(db.tx(), &f.ctx, &bad_client)
            .await
            .expect_err("incompatible client must be rejected before write");
        assert_eq!(err.status, 426);
        assert_eq!(err.code, "aifina.bank.unsupported_import_version");

        let read_err = read_receipt_query(
            db.tx(),
            &f.ctx,
            r#"{"intentKey":"intent-z129-1","contractVersion":"99"}"#,
        )
        .await
        .expect_err("incompatible query client rejected");
        assert_eq!(read_err.status, 426);
        assert_eq!(read_err.code, "aifina.bank.unsupported_import_version");

        // Compatible query build still reads history cleanly.
        let ok_json = read_receipt_query(
            db.tx(),
            &f.ctx,
            r#"{"intentKey":"intent-z129-1","contractVersion":"2"}"#,
        )
        .await?;
        let parsed: super::AcceptanceReceipt = serde_json::from_str(&ok_json)?;
        assert_eq!(parsed.receipt_id, committed.receipt_id);
        assert_eq!(db.load(&f.account.id).await?.len(), 3);
    }
    Ok(())
}
