use super::{
    AcceptSelectionRequest, accept_selection, accept_selection_with_hook, read_acceptance_receipt,
};
use crate::engines::bank::statement::{
    import_poll,
    tests::{Db, setup},
};
use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money, ProblemDetails};
use aifina_ports::{BankStatementEntryStatus as Status, RawBankStatementEntry};
use aifina_treasury::statement_import::{CoverageStatus, INTERACTIVE_IMPORT_VERSION};
use rusqlite::{TransactionBehavior, params};
use std::collections::BTreeMap;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const DAY1: &str = "2026-04-13";
const DAY2: &str = "2026-04-14";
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

fn import_count(conn: &rusqlite::Connection, org: &str, acc: &str) -> Result<i64, Err> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bnk_statement_import WHERE org_id=?1 AND account_id=?2",
        params![org, acc],
        |r| r.get(0),
    )?)
}

#[tokio::test]
async fn z110_and_z112_full_replay_journal_link_and_api_reverse_order() -> TestResult {
    let (mut conn, f) = setup()?;
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY1)?)?;
    let r = payment("ext-r", Some("sbp-r"), true, DAY1, 7_000_000, "Rent R")?;
    let u = payment("ext-u", Some("sbp-u"), true, DAY1, 7_000_000, "Service U")?;

    let req1 = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "a".repeat(64),
        intent_key: "intent-z110-1".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r.clone(), u.clone()],
        selected_indices: vec![0, 1],
        line_reasons: BTreeMap::new(),
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 1_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };

    let receipt1 = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &req1).await?;
        assert_eq!(rec.added_ids.len(), 2);
        assert_eq!(rec.duplicate_ids.len(), 0);
        assert!(!rec.replayed);
        assert_eq!(rec.last_confirmed_version, 2);
        // Attach a journal link to R.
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

    // Lost response recovery by original intent_key.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let found = read_acceptance_receipt(db.tx(), &f.ctx, "intent-z110-1")
            .await?
            .expect("receipt persisted");
        assert_eq!(found.receipt_id, receipt1.receipt_id);
        assert_eq!(found.added_ids, receipt1.added_ids);
    }

    // Replay the exact same file bytes with a NEW intent_key at the updated preview version.
    let mut req_replay = req1.clone();
    req_replay.intent_key = "intent-z110-2".into();
    req_replay.expected_preview_version = 2;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec2 = accept_selection(db.tx(), &f.ctx, &req_replay).await?;
        assert_eq!(rec2.added_ids.len(), 0);
        assert_eq!(rec2.duplicate_ids.len(), 2);
        let rows = db.load(&f.account.id).await?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].journal_entry_id.as_ref(), Some(&f.j[0]));
        tx.commit()?;
    }
    assert_eq!(
        import_count(&conn, f.ctx.org_id.as_str(), f.account.id.as_str())?,
        1
    );

    // Z112: Reverse-order API poll with mutated external_entry_id but preserved sbp_trx_id.
    let u_api = payment(
        "api-u-new",
        Some("sbp-u"),
        true,
        DAY1,
        7_000_000,
        "Service U",
    )?;
    let r_api = payment("api-r-new", Some("sbp-r"), true, DAY1, 7_000_000, "Rent R")?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let _ = db.poll(ACC0, period, vec![u_api.clone(), r_api]).await?;
        let _ = db.poll(ACC0, period, vec![u_api]).await?;
        let rows = db.load(&f.account.id).await?;
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().any(|row| row.id == receipt1.added_ids[0]
                && row.journal_entry_id.as_ref() == Some(&f.j[0]))
        );
        tx.commit()?;
    }

    // Rollback posture: disable new accepts while receipt reading stays available.
    let mut disabled = req_replay;
    disabled.intent_key = "intent-z110-rollback".into();
    disabled.expected_preview_version = 3;
    disabled.accept_enabled = false;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let err = accept_selection(db.tx(), &f.ctx, &disabled)
            .await
            .expect_err("accept disabled");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.accept_disabled");
        let readable = read_acceptance_receipt(db.tx(), &f.ctx, "intent-z110-1")
            .await?
            .expect("old receipt still readable");
        assert_eq!(readable.receipt_id, receipt1.receipt_id);
    }
    Ok(())
}

#[tokio::test]
async fn z117_six_items_deferred_pickup_and_background_poll_overlap() -> TestResult {
    let (mut conn, f) = setup()?;
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY2)?)?;
    // Seed 1 duplicate from prior day.
    let prior_dup = payment("ext-dup", Some("sbp-dup"), false, DAY1, 100_000, "Prior")?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let _ = import_poll(
            db.tx(),
            &f.ctx,
            &f.cid,
            &aifina_ports::RawBankStatementBatch {
                account20: ACC0.into(),
                period,
                entries: vec![prior_dup.clone()],
            },
        )
        .await?;
        tx.commit()?;
    }

    let r = payment("ext-r", Some("sbp-r"), false, DAY2, 7_000_000, "Rent")?;
    let u = payment("ext-u", Some("sbp-u"), false, DAY2, 7_000_000, "Service")?;
    let amb = payment("ext-amb", Some("sbp-amb"), false, DAY2, 50_000, "Ambiguous")?;
    let no_art = payment(
        "ext-noart",
        Some("sbp-noart"),
        false,
        DAY2,
        60_000,
        "No article",
    )?;
    let bad = payment("ext-bad", None, false, DAY2, -10, "Invalid negative")?;
    let mut reasons = BTreeMap::new();
    reasons.insert(3, "AMBIGUOUS_MATCH".to_owned());
    reasons.insert(4, "MISSING_ARTICLE".to_owned());

    let req = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "b".repeat(64),
        intent_key: "intent-z117-1".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r.clone(), u.clone(), prior_dup, amb, no_art, bad],
        selected_indices: vec![0, 1],
        line_reasons: reasons.clone(),
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 2_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };

    let receipt = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &req).await?;
        assert_eq!(rec.report.added_count, 2);
        assert_eq!(rec.report.duplicate_count, 1);
        assert_eq!(rec.report.pending_review_count, 2);
        assert_eq!(rec.report.rejected_count, 1);
        assert_eq!(rec.report.unprocessed.len(), 3);
        assert!(rec.report.disputed_days_open);
        assert_eq!(rec.report.coverage, CoverageStatus::Partial);
        tx.commit()?;
        rec
    };

    // Re-read confirms persisted composition (restart parity).
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let reread = read_acceptance_receipt(db.tx(), &f.ctx, "intent-z117-1")
            .await?
            .expect("receipt reread");
        assert_eq!(reread, receipt);
    }

    // Interleave a background poll carrying R and U before picking up deferred line 4.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let _ = db.poll(ACC0, period, vec![u, r]).await?;
        assert_eq!(db.load(&f.account.id).await?.len(), 3);
        tx.commit()?;
    }

    // Later, article is assigned for line 4 on the same file source -> pick up ONLY line 4.
    let mut fixed_reasons = reasons;
    fixed_reasons.remove(&4);
    let mut pickup = req;
    pickup.intent_key = "intent-z117-2".into();
    pickup.expected_preview_version = 2;
    pickup.selected_indices = vec![4];
    pickup.line_reasons = fixed_reasons;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec2 = accept_selection(db.tx(), &f.ctx, &pickup).await?;
        assert_eq!(rec2.added_ids.len(), 1);
        assert_eq!(rec2.duplicate_ids.len(), 3); // prior_dup + R + U
        let rows = db.load(&f.account.id).await?;
        assert_eq!(rows.len(), 4);
        tx.commit()?;
    }
    Ok(())
}

#[tokio::test]
async fn z119_mid_tx_abort_rollback_lost_reply_stale_version_and_body_conflict() -> TestResult {
    let (mut conn, f) = setup()?;
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY1)?)?;
    let r = payment("ext-r", Some("sbp-r"), false, DAY1, 7_000_000, "Rent R")?;
    let u = payment("ext-u", Some("sbp-u"), false, DAY1, 7_000_000, "Service U")?;

    let req = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "c".repeat(64),
        intent_key: "intent-z119-1".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r.clone(), u.clone()],
        selected_indices: vec![0, 1],
        line_reasons: BTreeMap::new(),
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 3_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };

    // 1. Abort transaction right after the FIRST row is written -> full rollback.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let err = accept_selection_with_hook(db.tx(), &f.ctx, &req, |count| {
            if count == 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.test.injected_crash",
                    "simulated crash after row 1",
                )
                .with_status(503));
            }
            Ok(())
        })
        .await
        .expect_err("crash injected");
        assert_eq!(err.status, 503);
        // Drop transaction without commit -> rollback.
    }
    assert_eq!(
        import_count(&conn, f.ctx.org_id.as_str(), f.account.id.as_str())?,
        0
    );
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        assert!(db.load(&f.account.id).await?.is_empty());
        assert!(
            read_acceptance_receipt(db.tx(), &f.ctx, "intent-z119-1")
                .await?
                .is_none()
        );
    }

    // 2. Retry same intent_key -> commits atomically.
    let committed = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &req).await?;
        assert_eq!(rec.added_ids.len(), 2);
        tx.commit()?;
        rec
    };

    // 3. Replaying same intent_key with identical body returns existing receipt.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let replay = accept_selection(db.tx(), &f.ctx, &req).await?;
        assert!(replay.replayed);
        assert_eq!(replay.receipt_id, committed.receipt_id);
        assert_eq!(db.load(&f.account.id).await?.len(), 2);
    }

    // 4. Reusing same intent_key with modified selection is rejected (409).
    let mut tampered = req.clone();
    tampered.selected_indices = vec![0];
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let err = accept_selection(db.tx(), &f.ctx, &tampered)
            .await
            .expect_err("payload mismatch");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
    }

    // 5. Concurrent second device with stale preview_version is rejected (409).
    let mut stale_device = req;
    stale_device.intent_key = "intent-z119-device2".into();
    stale_device.expected_preview_version = 1;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let err = accept_selection(db.tx(), &f.ctx, &stale_device)
            .await
            .expect_err("stale preview");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.stale_preview");
    }
    Ok(())
}
