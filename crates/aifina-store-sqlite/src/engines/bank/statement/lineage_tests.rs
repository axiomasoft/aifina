use super::{MOVEMENT_HISTORY_QUERY, MovementHistoryPage};
use crate::engines::bank::{
    statement::{
        accept::{AcceptSelectionRequest, accept_selection},
        import_poll,
        tests::{Db, setup_file},
        transactions,
    },
    storage,
};
use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money, OrgId};
use aifina_ports::{
    BankStatementEntryStatus as Status, RawBankStatementBatch, RawBankStatementEntry,
};
use aifina_treasury::statement_import::{CoverageStatus, INTERACTIVE_IMPORT_VERSION};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Instant;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const DAY1: &str = "2026-12-21";
const DAY2: &str = "2026-12-22";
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
        counterparty_name: "Synthetic Party".into(),
        counterparty_inn: "0000000000".into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    })
}

fn tx_count(conn: &Connection, org: &str, acc: &str) -> Result<i64, Err> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bnk_statement_tx WHERE org_id=?1 AND account_id=?2",
        params![org, acc],
        |r| r.get(0),
    )?)
}

fn import_count(conn: &Connection, org: &str, acc: &str) -> Result<i64, Err> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM bnk_statement_import WHERE org_id=?1 AND account_id=?2",
        params![org, acc],
        |r| r.get(0),
    )?)
}

#[tokio::test]
async fn z110_z112_lineage_links_file_and_api_without_third_movement() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("bank_lineage_z110_z112.db");
    let (mut conn, f) = setup_file(&db_path)?;
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY1)?)?;
    let r = payment("file-r", Some("sbp-r"), true, DAY1, 7_000_000, "Rent R")?;
    let u = payment("file-u", Some("sbp-u"), true, DAY1, 7_000_000, "Service U")?;

    let req1 = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "a".repeat(64),
        intent_key: "intent-lin-z110-1".into(),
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
        // Attach journal link to R.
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

    // Z110: Replay identical bytes with a new intent_key -> 2 duplicates, 0 added, R journal kept.
    let mut replay_req = req1;
    replay_req.intent_key = "intent-lin-z110-2".into();
    replay_req.expected_preview_version = 2;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec2 = accept_selection(db.tx(), &f.ctx, &replay_req).await?;
        assert_eq!(rec2.added_ids.len(), 0);
        assert_eq!(rec2.duplicate_ids.len(), 2);
        tx.commit()?;
    }
    assert_eq!(
        import_count(&conn, f.ctx.org_id.as_str(), f.account.id.as_str())?,
        1
    );
    assert_eq!(
        tx_count(&conn, f.ctx.org_id.as_str(), f.account.id.as_str())?,
        2
    );

    // Z112: Reverse-order API poll with changed mutable external IDs and preserved sbp_trx_id,
    // then overlapping batch containing only U.
    let u_api = payment(
        "api-u-v2",
        Some("sbp-u"),
        true,
        DAY1,
        7_000_000,
        "Service U",
    )?;
    let r_api = payment("api-r-v2", Some("sbp-r"), true, DAY1, 7_000_000, "Rent R")?;
    let overlap_period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY2)?)?;
    let u_api_overlap = payment(
        "api-u-v3",
        Some("sbp-u"),
        true,
        DAY1,
        7_000_000,
        "Service U",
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
                entries: vec![u_api, r_api],
            },
        )
        .await?;
        let _ = import_poll(
            db.tx(),
            &f.ctx,
            &f.cid,
            &RawBankStatementBatch {
                account20: ACC0.into(),
                period: overlap_period,
                entries: vec![u_api_overlap],
            },
        )
        .await?;
        tx.commit()?;
    }
    assert_eq!(
        tx_count(&conn, f.ctx.org_id.as_str(), f.account.id.as_str())?,
        2
    );

    // Reopen file to verify durability and read legacy transactions projection untouched.
    drop(conn);
    let mut reopened = Connection::open(&db_path)?;
    reopened.execute_batch("PRAGMA foreign_keys=ON;")?;
    let legacy_txs: Vec<serde_json::Value> = {
        let tx = reopened.transaction()?;
        let mut db = Db::new(&tx, &f);
        serde_json::from_str(&transactions(db.tx(), &f.ctx).await?)?
    };
    assert_eq!(legacy_txs.len(), 2);
    assert!(
        legacy_txs
            .iter()
            .all(|v| v.get("accountId").is_some() && v.get("entry").is_some())
    );

    // Query full lineage history: R and U have distinct IDs, R retains journal link,
    // and U links both FILE and API_POLL sources (zero PII leaked).
    let page: MovementHistoryPage = {
        let tx = reopened.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            MOVEMENT_HISTORY_QUERY,
            &json!({
                "accountId": f.account.id,
                "period": period,
                "limit": 10
            })
            .to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(page.total_matching, 2);
    assert_ne!(page.items[0].id, page.items[1].id);
    let r_item = page
        .items
        .iter()
        .find(|i| i.id == receipt1.added_ids[0])
        .expect("R item");
    let u_item = page
        .items
        .iter()
        .find(|i| i.id == receipt1.added_ids[1])
        .expect("U item");
    assert_eq!(r_item.journal_entry_id.as_deref(), Some(f.j[0].as_str()));
    assert!(
        r_item
            .sources
            .iter()
            .any(|s| s.source_kind == "FILE" && !s.replay)
    );
    assert!(
        r_item
            .sources
            .iter()
            .any(|s| s.source_kind == "API_POLL" && s.replay)
    );
    assert!(
        u_item
            .sources
            .iter()
            .any(|s| s.source_kind == "FILE" && !s.replay)
    );
    assert_eq!(
        u_item
            .sources
            .iter()
            .filter(|s| s.source_kind == "API_POLL" && s.replay)
            .count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn z127_z128_window_one_snapshot_drift_org_switch_basis_revoke_and_rollback() -> TestResult {
    let (mut conn, f) = setup_file(
        tempfile::tempdir()?
            .path()
            .join("bank_z127_z128.db")
            .as_path(),
    )?;
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY1)?)?;
    let r = payment("file-r", Some("sbp-r"), true, DAY1, 7_000_000, "Rent R")?;
    let u = payment("file-u", Some("sbp-u"), true, DAY1, 7_000_000, "Service U")?;

    let req = AcceptSelectionRequest {
        connection_id: f.cid.clone(),
        account_id: f.account.id.clone(),
        period,
        source_sha256: "b".repeat(64),
        intent_key: "intent-lin-z127-1".into(),
        expected_preview_version: 1,
        is_partial_source: false,
        entries: vec![r],
        selected_indices: vec![0],
        line_reasons: BTreeMap::new(),
        unknown_accounts: Vec::new(),
        requested_coverage: CoverageStatus::Complete,
        accepted_at_ms: 2_000,
        accept_enabled: true,
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
    };
    let r_id = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let rec = accept_selection(db.tx(), &f.ctx, &req).await?;
        tx.execute(
            "UPDATE bnk_statement_tx SET journal_entry_id=?3 WHERE org_id=?1 AND id=?2",
            params![
                f.ctx.org_id.as_str(),
                rec.added_ids[0].as_str(),
                f.j[0].as_str()
            ],
        )?;
        tx.commit()?;
        rec.added_ids[0].clone()
    };

    // Add U to have 2 rows for window size = 1.
    let u_id = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = Db::new(&tx, &f);
        let _ = import_poll(
            db.tx(),
            &f.ctx,
            &f.cid,
            &RawBankStatementBatch {
                account20: ACC0.into(),
                period,
                entries: vec![u],
            },
        )
        .await?;
        let rows = db.load(&f.account.id).await?;
        tx.commit()?;
        rows.into_iter().find(|x| x.id != r_id).expect("U row").id
    };

    // Window size = 1: fetch first row and capture continuation cursor.
    let page1: MovementHistoryPage = {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            MOVEMENT_HISTORY_QUERY,
            &json!({
                "accountId": f.account.id,
                "period": period,
                "limit": 1,
                "focusTxId": u_id
            })
            .to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(page1.items.len(), 1);
    assert_eq!(page1.total_matching, 2);
    assert!(page1.has_more);
    let cursor = page1.next_cursor.expect("page 2 cursor");
    let snap_v1 = page1.snapshot_version;

    // Fetch second row with stable cursor.
    let started = Instant::now();
    let page2: MovementHistoryPage = {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            MOVEMENT_HISTORY_QUERY,
            &json!({
                "accountId": f.account.id,
                "period": period,
                "limit": 1,
                "cursor": cursor,
                "focusTxId": u_id
            })
            .to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    let recovery = started.elapsed();
    assert!(
        recovery.as_secs() < 5,
        "window read exceeded 5s: {recovery:?}"
    );
    assert_eq!(page2.items.len(), 1);
    assert!(!page2.has_more);
    assert_ne!(page1.items[0].id, page2.items[0].id);
    assert!(page1.items[0].focus_matched || page2.items[0].focus_matched);

    // Z127: Foreign organization using cursor is rejected (403, zero leakage).
    let mut foreign_org = f.ctx.clone();
    foreign_org.org_id = OrgId::from_parts(1, 0, 777);
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let err = storage::query(
            db.tx(),
            &foreign_org,
            MOVEMENT_HISTORY_QUERY,
            &json!({
                "accountId": f.account.id,
                "period": period,
                "limit": 1,
                "cursor": cursor
            })
            .to_string(),
        )
        .await
        .expect_err("foreign org denied");
        assert_eq!(err.status, 403);
    }

    // Z128: Revoke sensitive basis read right -> journal link and sources disappear,
    // client flag canReadBasis=true CANNOT escalate past server read_sensitive=false.
    let mut limited = f.ctx.clone();
    limited.read_sensitive = false;
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &limited,
            MOVEMENT_HISTORY_QUERY,
            &json!({
                "accountId": f.account.id,
                "period": period,
                "limit": 10,
                "canReadBasis": true
            })
            .to_string(),
        )
        .await?;
        let limited_page: MovementHistoryPage = serde_json::from_str(&raw)?;
        let r_lim = limited_page
            .items
            .iter()
            .find(|i| i.id == r_id)
            .expect("R item");
        assert!(r_lim.journal_entry_id.is_none());
        assert!(r_lim.basis_access_denied);
        assert_eq!(
            r_lim.access_request_hint.as_deref(),
            Some("request_basis_access")
        );
        assert!(r_lim.sources.is_empty());
    }

    // Update snapshot (new API poll replay link on R) -> old cursor and expectedSnapshotVersion fail with 409.
    let r_api = payment("api-r-snap", Some("sbp-r"), true, DAY1, 7_000_000, "Rent R")?;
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
                entries: vec![r_api],
            },
        )
        .await?;
        tx.commit()?;
    }
    {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let err = storage::query(
            db.tx(),
            &f.ctx,
            MOVEMENT_HISTORY_QUERY,
            &json!({
                "accountId": f.account.id,
                "period": period,
                "expectedSnapshotVersion": snap_v1
            })
            .to_string(),
        )
        .await
        .expect_err("stale snapshot rejected");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.snapshot_changed");
        assert!(err.detail.contains("refreshAll=true"));
        assert!(err.detail.contains(&format!("returnDate={DAY1}")));

        let err_cur = storage::query(
            db.tx(),
            &f.ctx,
            MOVEMENT_HISTORY_QUERY,
            &json!({
                "accountId": f.account.id,
                "period": period,
                "limit": 1,
                "cursor": cursor
            })
            .to_string(),
        )
        .await
        .expect_err("stale cursor rejected");
        assert_eq!(err_cur.status, 409);
        assert_eq!(err_cur.code, "aifina.bank.cursor_scope_mismatch");
        assert!(err_cur.detail.contains("resetCursor=true"));
    }

    // Rollback check: disable lineage detail (includeSources=false) while keeping history intact.
    let disabled: MovementHistoryPage = {
        let tx = conn.transaction()?;
        let mut db = Db::new(&tx, &f);
        let raw = storage::query(
            db.tx(),
            &f.ctx,
            MOVEMENT_HISTORY_QUERY,
            &json!({
                "accountId": f.account.id,
                "period": period,
                "includeSources": false
            })
            .to_string(),
        )
        .await?;
        serde_json::from_str(&raw)?
    };
    assert!(disabled.sources_disabled);
    assert_eq!(disabled.total_matching, 2);
    assert!(
        disabled
            .items
            .iter()
            .all(|i| i.sources_disabled && i.sources.is_empty())
    );
    Ok(())
}
