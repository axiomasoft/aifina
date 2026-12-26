use super::{
    AttemptHistoryView, ReadAttemptRequest, UnprocessedFilter, UnprocessedPage,
    compute_source_totals, read_attempt,
};
use crate::engines::bank::{
    statement::{
        accept::{AcceptSelectionRequest, accept_selection, accept_selection_with_hook},
        import_poll,
        intent::{enqueue_review_sync, stage_worker_reply},
        tests::{Db, setup, setup_file},
    },
    storage,
};
use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money, OrgId, PaymentId, ProblemDetails};
use aifina_ports::{
    BankStatementEntryStatus as Status, RawBankStatementBatch, RawBankStatementEntry,
};
use aifina_treasury::statement_import::{
    AttemptLineSummary, CoverageStatus, EntryDisposition, INTERACTIVE_IMPORT_VERSION,
    ImportContractPolicy, READ_ATTEMPT_QUERY, UNPROCESSED_REPORT_QUERY,
};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Instant;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const DAY1: &str = "2026-12-20";
const DAY2: &str = "2026-12-21";
const ACC0: &str = "40702810200000000001";
const UNKNOWN_ACC: &str = "40702810200000009999";

fn entry(
    ext: &str,
    sbp: Option<&str>,
    date: &str,
    minor: i64,
    currency: CurrencyCode,
    is_credit: bool,
    purpose: &str,
) -> Result<RawBankStatementEntry, Err> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: sbp.map(str::to_owned),
        settled_rail: None,
        status: Status::PostedSettled,
        booking_date: BusinessDate::parse(date)?,
        amount: Money::new(minor, currency)?,
        is_credit,
        counterparty_name: "Synthetic Party".into(),
        counterparty_inn: "0000000000".into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    })
}

fn count_rows(conn: &Connection, table: &str, org: &str) -> Result<i64, Err> {
    Ok(conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE org_id=?1"),
        params![org],
        |r| r.get(0),
    )?)
}

#[tokio::test]
async fn attempt_history_z117_groups_currency_totals_unknown_account_and_reopen() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("bank_history_z117.db");
    let (mut conn, f) = setup_file(&db_path)?;
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY2)?)?;

    let prior_dup = entry(
        "ext-dup",
        Some("sbp-dup"),
        DAY1,
        100_000,
        CurrencyCode::RUB,
        false,
        "Prior",
    )?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let _ = import_poll(
            db.tx(),
            &f.ctx,
            &f.cid,
            &RawBankStatementBatch {
                account20: ACC0.into(),
                period,
                entries: vec![prior_dup.clone()],
            },
        )
        .await?;
        tx.commit()?;
    }

    let r = entry(
        "ext-r",
        Some("sbp-r"),
        DAY2,
        7_000_000,
        CurrencyCode::RUB,
        false,
        "Rent",
    )?;
    let u = entry(
        "ext-u",
        Some("sbp-u"),
        DAY2,
        7_000_000,
        CurrencyCode::RUB,
        false,
        "Service",
    )?;
    let amb = entry(
        "ext-amb",
        Some("sbp-amb"),
        DAY2,
        50_000,
        CurrencyCode::RUB,
        false,
        "Ambiguous",
    )?;
    let no_art = entry(
        "ext-noart",
        Some("sbp-noart"),
        DAY2,
        60_000,
        CurrencyCode::RUB,
        false,
        "No article",
    )?;
    let bad = entry(
        "ext-bad",
        None,
        DAY2,
        -10,
        CurrencyCode::RUB,
        false,
        "Invalid negative",
    )?;
    let mut reasons = BTreeMap::new();
    reasons.insert(3, "AMBIGUOUS_MATCH".to_owned());
    reasons.insert(4, "MISSING_ARTICLE".to_owned());

    let req = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "1".repeat(64),
        intent_key: "intent-history-z117".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r, u, prior_dup, amb, no_art, bad],
        selected_indices: vec![0, 1],
        line_reasons: reasons,
        unknown_accounts: vec![UNKNOWN_ACC.to_owned()],
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 4_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };
    let receipt = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &req).await?;
        tx.commit()?;
        rec
    };

    drop(conn);
    let mut reopened = Connection::open(&db_path)?;
    reopened.execute_batch("PRAGMA foreign_keys=ON;")?;
    let tx_count_before = count_rows(&reopened, "bnk_statement_tx", f.ctx.org_id.as_str())?;
    let imp_count_before = count_rows(&reopened, "bnk_statement_import", f.ctx.org_id.as_str())?;

    let view: AttemptHistoryView = {
        let tx = reopened.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            READ_ATTEMPT_QUERY,
            &json!({"intentKey": "intent-history-z117"}).to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(view.stage, "AFTER_APPLY");
    assert_eq!(view.status, "ACCEPTED");
    assert_eq!(view.attempt_id, receipt.receipt_id.as_str());
    assert_eq!(view.last_confirmed_version, 2);
    assert_eq!(view.coverage, Some(CoverageStatus::Partial));
    assert!(view.disputed_days_open);
    let counts = view.counts.expect("disposition counts present");
    assert_eq!(counts.added, 2);
    assert_eq!(counts.duplicate, 1);
    assert_eq!(counts.pending_review, 2);
    assert_eq!(counts.rejected, 1);
    assert_eq!(counts.unselected_new, 0);
    assert_eq!(counts.total_source_lines, 6);
    assert_eq!(view.unknown_accounts, vec![UNKNOWN_ACC.to_owned()]);
    assert_eq!(view.unprocessed_page.total_matching, 3);
    assert_eq!(
        view.unprocessed_page.items[0].reason_code,
        "AMBIGUOUS_MATCH"
    );
    assert_eq!(
        view.unprocessed_page.items[1].reason_code,
        "MISSING_ARTICLE"
    );
    assert_eq!(
        view.unprocessed_page.items[1].available_action,
        "assign_article"
    );
    assert_eq!(
        view.unprocessed_page.items[2].available_action,
        "fix_source_and_reimport"
    );
    assert_eq!(view.movements.len(), 3); // 2 added + 1 duplicate

    let rub = view
        .totals_by_currency
        .get("RUB")
        .expect("RUB totals present");
    assert_eq!(rub.new_outflow_minor, "14000000");
    assert_eq!(rub.duplicate_outflow_minor, "100000");
    assert_eq!(rub.pending_outflow_minor, "110000");
    assert_eq!(rub.total_outflow_minor, "14210000");
    assert_eq!(rub.total_source_count, 6);
    assert_eq!(rub.invalid_amount_rejected_count, 1);

    // Repeating read does not mutate attempt, movements, or imports.
    let view_again: AttemptHistoryView = {
        let tx = reopened.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            READ_ATTEMPT_QUERY,
            &json!({"attemptId": receipt.receipt_id}).to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(view_again.unprocessed_page, view.unprocessed_page);
    assert_eq!(view_again.totals_by_currency, view.totals_by_currency);
    assert_eq!(
        count_rows(&reopened, "bnk_statement_tx", f.ctx.org_id.as_str())?,
        tx_count_before
    );
    assert_eq!(
        count_rows(&reopened, "bnk_statement_import", f.ctx.org_id.as_str())?,
        imp_count_before
    );

    // Separate RUB and USD currencies never mix.
    let usd = entry(
        "ext-usd",
        None,
        DAY2,
        125,
        CurrencyCode::USD,
        false,
        "USD fee",
    )?;
    let rub2 = entry(
        "ext-rub2",
        None,
        DAY2,
        700_000,
        CurrencyCode::RUB,
        true,
        "RUB inflow",
    )?;
    let multi = compute_source_totals(
        &[usd, rub2],
        &[
            AttemptLineSummary {
                line_index: 0,
                disposition: EntryDisposition::PendingReview,
                selected: false,
                reason_code: Some("MISSING_ARTICLE".into()),
                statement_tx_id: None,
            },
            AttemptLineSummary {
                line_index: 1,
                disposition: EntryDisposition::New,
                selected: true,
                reason_code: None,
                statement_tx_id: None,
            },
        ],
    );
    assert_eq!(multi.len(), 2);
    assert_eq!(multi["USD"].pending_outflow_minor, "125");
    assert_eq!(multi["RUB"].new_inflow_minor, "700000");
    Ok(())
}

#[tokio::test]
async fn attempt_history_pagination_interrupt_role_scope_and_cursor_reset() -> TestResult {
    let (mut conn, f) = setup()?;
    let period = DateRange::new(BusinessDate::parse(DAY2)?, BusinessDate::parse(DAY2)?)?;
    let r = entry(
        "ext-r",
        Some("sbp-r"),
        DAY2,
        7_000_000,
        CurrencyCode::RUB,
        false,
        "Rent",
    )?;
    let amb = entry(
        "ext-amb",
        Some("sbp-amb"),
        DAY2,
        50_000,
        CurrencyCode::RUB,
        false,
        "Ambiguous",
    )?;
    let no_art = entry(
        "ext-noart",
        Some("sbp-noart"),
        DAY2,
        60_000,
        CurrencyCode::RUB,
        false,
        "No article",
    )?;
    let bad = entry("ext-bad", None, DAY2, -1, CurrencyCode::RUB, false, "Bad")?;
    let mut reasons = BTreeMap::new();
    reasons.insert(1, "AMBIGUOUS_MATCH".to_owned());
    reasons.insert(2, "MISSING_ARTICLE".to_owned());

    let req = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "2".repeat(64),
        intent_key: "intent-page-1".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r, amb, no_art, bad],
        selected_indices: vec![0],
        line_reasons: reasons,
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 5_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let _ = accept_selection(db.tx(), &f.ctx, &req).await?;
        tx.commit()?;
    }

    // Page 1 (limit=2) yields cursor for page 2.
    let page1: UnprocessedPage = {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            UNPROCESSED_REPORT_QUERY,
            &json!({"intentKey": "intent-page-1", "limit": 2}).to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(page1.items.len(), 2);
    assert_eq!(page1.total_matching, 3);
    assert!(page1.has_more);
    let cursor = page1.next_cursor.expect("page 2 cursor");

    // 1. Interrupt on page 2 with restricted scope -> 403.
    let mut restricted_ctx = f.ctx.clone();
    restricted_ctx.visible_direction_ids = "dir_restricted".to_owned();
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let err = storage::query(
            db.tx(),
            &restricted_ctx,
            UNPROCESSED_REPORT_QUERY,
            &json!({"intentKey": "intent-page-1", "cursor": cursor, "limit": 2}).to_string(),
        )
        .await
        .expect_err("restricted scope denied");
        assert_eq!(err.status, 403);
    }

    // 2. Different role reusing prior cursor -> 409 cursor reset hint + lastConfirmedVersion.
    let mut other_role = f.ctx.clone();
    other_role.active_role_id = "viewer_readonly".to_owned();
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let err = storage::query(
            db.tx(),
            &other_role,
            UNPROCESSED_REPORT_QUERY,
            &json!({"intentKey": "intent-page-1", "cursor": cursor, "limit": 2}).to_string(),
        )
        .await
        .expect_err("cross-role cursor rejected");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.cursor_scope_mismatch");
        assert!(err.detail.contains("resetCursor=true"));
        assert!(err.detail.contains("lastConfirmedVersion=2"));
    }

    // 3. Altered filter reusing prior cursor -> 409 cursor_scope_mismatch.
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let err = storage::query(
            db.tx(),
            &f.ctx,
            UNPROCESSED_REPORT_QUERY,
            &json!({
                "intentKey": "intent-page-1",
                "cursor": cursor,
                "limit": 2,
                "disposition": "REJECTED"
            })
            .to_string(),
        )
        .await
        .expect_err("cross-filter cursor rejected");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.cursor_scope_mismatch");
    }

    // 4. Stale expectedVersion -> 409 version_changed.
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let err = storage::query(
            db.tx(),
            &f.ctx,
            UNPROCESSED_REPORT_QUERY,
            &json!({"intentKey": "intent-page-1", "expectedVersion": 1}).to_string(),
        )
        .await
        .expect_err("stale version rejected");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.version_changed");
        assert!(err.detail.contains("lastConfirmedVersion=2"));
    }

    // 5. Foreign organization is denied by tenant verification (403, zero leakage).
    let mut other_org = f.ctx.clone();
    other_org.org_id = OrgId::from_parts(1, 0, 999);
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let err = storage::query(
            db.tx(),
            &other_org,
            READ_ATTEMPT_QUERY,
            &json!({"intentKey": "intent-page-1"}).to_string(),
        )
        .await
        .expect_err("foreign org denied");
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "aifina.authz.access_denied");
    }

    // 6. Reset cursor + allowed filter reads page 1 and page 2 cleanly under version 2.
    let page2: UnprocessedPage = {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            UNPROCESSED_REPORT_QUERY,
            &json!({"intentKey": "intent-page-1", "cursor": cursor, "limit": 2}).to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(page2.items.len(), 1);
    assert!(!page2.has_more);
    assert!(page2.next_cursor.is_none());
    assert_eq!(page2.items[0].disposition, EntryDisposition::Rejected);

    // 7. Rollback posture keeps historical reads available.
    let rollback_policy = ImportContractPolicy::v2_enabled().rollback_disable_v2_announcement();
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let view = read_attempt(
            db.tx(),
            &f.ctx,
            &ReadAttemptRequest {
                intent_key: Some("intent-page-1".into()),
                attempt_id: None,
                expected_version: Some(2),
                filter: UnprocessedFilter::default(),
                cursor: None,
                limit: Some(10),
                contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
            },
            &rollback_policy,
        )
        .await?
        .expect("historical attempt readable after rollback");
        assert!(view.read_only_historical);
    }
    Ok(())
}

#[tokio::test]
async fn attempt_history_z108_z111_before_apply_and_z119_recovery_timing() -> TestResult {
    let (mut conn, f) = setup()?;
    let period = DateRange::new(BusinessDate::parse(DAY2)?, BusinessDate::parse(DAY2)?)?;

    // Empty database: unknown intent returns null.
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            READ_ATTEMPT_QUERY,
            &json!({"intentKey": "missing-intent"}).to_string(),
        )
        .await?;
        assert_eq!(raw, "null");
    }

    // Z111: queued review sync intent returns BEFORE_APPLY/QUEUED with 0 movements.
    let sync_body = json!({
        "connectionId": f.cid,
        "account20": ACC0,
        "period": period,
    })
    .to_string();
    let job_id: PaymentId = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let raw = enqueue_review_sync(
            db.tx(),
            &f.ctx,
            &sync_body,
            "intent-z111-pull",
            &ImportContractPolicy::v2_enabled(),
        )
        .await?;
        tx.commit()?;
        let v: serde_json::Value = serde_json::from_str(&raw)?;
        v["aggregateId"].as_str().unwrap().parse()?
    };
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            READ_ATTEMPT_QUERY,
            &json!({"intentKey": "intent-z111-pull"}).to_string(),
        )
        .await?;
        let view: AttemptHistoryView = serde_json::from_str(&raw)?;
        assert_eq!(view.stage, "BEFORE_APPLY");
        assert_eq!(view.status, "QUEUED");
        assert_eq!(view.attempt_id, job_id.as_str());
        assert!(view.movements.is_empty());
        assert!(view.counts.is_none());
    }

    // Z108/Z111: staged worker reply (empty day without balance pair -> MissingEvidence).
    let stored_jcs: String = conn.query_row(
        "SELECT request_jcs FROM bnk_sync_job WHERE org_id=?1 AND request_key='intent-z111-pull'",
        params![f.ctx.org_id.as_str()],
        |r| r.get(0),
    )?;
    let intent = super::super::intent::parse_review_intent(&stored_jcs)?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let staged = stage_worker_reply(
            db.tx(),
            &f.ctx,
            &f.cid,
            &job_id,
            "intent-z111-pull",
            &intent,
            &RawBankStatementBatch {
                account20: ACC0.into(),
                period,
                entries: Vec::new(),
            },
        )
        .await?;
        tx.execute(
            "UPDATE bnk_sync_job SET state='DONE', request_jcs=?3 WHERE org_id=?1 AND id=?2",
            params![f.ctx.org_id.as_str(), job_id.as_str(), staged],
        )?;
        tx.commit()?;
    }
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            READ_ATTEMPT_QUERY,
            &json!({"intentKey": "intent-z111-pull"}).to_string(),
        )
        .await?;
        let view: AttemptHistoryView = serde_json::from_str(&raw)?;
        assert_eq!(view.stage, "BEFORE_APPLY");
        assert_eq!(view.status, "PARSED_AWAITING_REVIEW");
        assert_eq!(view.coverage, Some(CoverageStatus::MissingEvidence));
        assert_eq!(view.preview_version, 1);
        assert!(view.movements.is_empty());
    }

    // Z119: abort after row 1 -> 0 partial effects; retry -> single receipt + recovery timing.
    let r = entry(
        "ext-r19",
        Some("sbp-r19"),
        DAY2,
        7_000_000,
        CurrencyCode::RUB,
        false,
        "Rent",
    )?;
    let u = entry(
        "ext-u19",
        Some("sbp-u19"),
        DAY2,
        7_000_000,
        CurrencyCode::RUB,
        false,
        "Service",
    )?;
    let req = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "3".repeat(64),
        intent_key: "intent-z119-hist".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r, u],
        selected_indices: vec![0, 1],
        line_reasons: BTreeMap::new(),
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 9_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let err = accept_selection_with_hook(db.tx(), &f.ctx, &req, |n| {
            if n == 1 {
                return Err(
                    ProblemDetails::from_code("aifina.test.abort", "crash").with_status(503)
                );
            }
            Ok(())
        })
        .await
        .expect_err("mid-tx abort");
        assert_eq!(err.status, 503);
    }
    assert_eq!(
        count_rows(&conn, "bnk_statement_tx", f.ctx.org_id.as_str())?,
        0
    );
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            READ_ATTEMPT_QUERY,
            &json!({"intentKey": "intent-z119-hist"}).to_string(),
        )
        .await?;
        assert_eq!(raw, "null");
    }

    let started = Instant::now();
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let _ = accept_selection(db.tx(), &f.ctx, &req).await?;
        tx.commit()?;
    }
    let recovered: AttemptHistoryView = {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            READ_ATTEMPT_QUERY,
            &json!({"intentKey": "intent-z119-hist"}).to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    let elapsed = started.elapsed();
    assert!(elapsed.as_secs() < 5, "recovery exceeded 5s: {elapsed:?}");
    assert_eq!(recovered.movements.len(), 2);
    assert_eq!(recovered.counts.unwrap().added, 2);

    // B29A-01: Reading by the original pre-apply job's attemptId after accept_selection
    // must resolve to the accepted receipt (AFTER_APPLY / ACCEPTED), not stale BEFORE_APPLY.
    let mut after_req = req;
    after_req.intent_key = "intent-z111-pull".into();
    after_req.source_sha256 = "4".repeat(64);
    after_req.expected_preview_version = 1;
    let accepted_after = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &after_req).await?;
        tx.commit()?;
        rec
    };
    let by_old_attempt_id: AttemptHistoryView = {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            READ_ATTEMPT_QUERY,
            &json!({"attemptId": job_id}).to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(by_old_attempt_id.stage, "AFTER_APPLY");
    assert_eq!(by_old_attempt_id.status, "ACCEPTED");
    assert_eq!(
        by_old_attempt_id.attempt_id,
        accepted_after.receipt_id.as_str()
    );
    Ok(())
}
