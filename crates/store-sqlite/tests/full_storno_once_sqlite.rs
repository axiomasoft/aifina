//! Real SQLite storage verification for single-shot full red storno (K16/K17/K18 + rollback).
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, JournalEntryId, Money, OrgId,
    PrefixedUlid, QtyMicro, SessionId, TenantCtx, TenantId, canonicalize_jcs_string,
};
use aifina_ledger::{
    adapters::{
        journal::{FullStornoDispatchPayload, RED_STORNO_ONCE},
        queries::query as parse_query,
    },
    application::red_storno_service::{
        FullStornoReceipt, FullStornoRecoveryStatus, FullStornoRequest, StockCompensationCheck,
        StockPositionCheck, StornoSourceExpectation,
    },
    domain::{
        coa::{BookScope, LegInput, LegSide},
        journal::{
            JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
            storno::StornoMode,
        },
    },
};
use rusqlite::params;
use serde_json::{Value, json};
use aifina_store_sqlite::{
    adapters::{journal, metadata::query_metadata},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::journal_fixture::{self, CASH_VERSION, RECEIVABLE_VERSION};
use zeroize::Zeroizing;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NOW_MS: i64 = 1_772_800_000_000;
const LINE1_MINOR: i64 = 10_000; // 100,00 RUB (1 unit)
const LINE2_MINOR: i64 = 24_050; // 240,50 RUB (1 unit)
const RECEIPT_TOTAL_MINOR: i64 = 34_050; // 340,50 RUB

fn make_ctx(org_seed: u64, role: &str) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(1, 0, org_seed),
        tenant_id: TenantId::from_parts(1, 0, 12),
        actor_id: ActorId::from_parts(1, 0, 13),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 14),
        active_role_id: role.into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

async fn open_seeded_db()
-> Result<(tempfile::TempDir, SqliteLifecycleHost, TenantCtx), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        dir.path().join("full_storno_once.db"),
        &Zeroizing::new([9; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let ctx = make_ctx(11, "standalone_owner");
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(db)?;
    journal::apply_journal_migration(db)?;
    db.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,'Test Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
        params![
            ctx.org_id.as_str(),
            ctx.tenant_id.as_str(),
            canonicalize_jcs_string(&json!({}))?,
        ],
    )?;
    db.execute_batch(&journal_fixture::cash_and_receivable_accounts(
        ctx.org_id.as_str(),
        "RUB",
    ))?;
    tx.commit()?;
    Ok((dir, host, ctx))
}

fn two_line_receipt_posting() -> Result<PostingGroup, Box<dyn std::error::Error>> {
    let date = BusinessDate::parse("2026-03-06")?;
    let cur = CurrencyCode::RUB;
    let m1 = Money::new(LINE1_MINOR, cur)?;
    let m2 = Money::new(LINE2_MINOR, cur)?;
    let total = Money::new(RECEIPT_TOTAL_MINOR, cur)?;
    let zero = Money::zero(cur);
    let debit_acct = PrefixedUlid::parse(CASH_VERSION)?;
    let credit_acct = PrefixedUlid::parse(RECEIVABLE_VERSION)?;

    let mut entries = Vec::new();
    for book in [BookScope::Rsbu, BookScope::Mgmt] {
        entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines: vec![
                JournalLine {
                    leg: LegInput {
                        account_version_id: debit_acct.clone(),
                        side: LegSide::Debit,
                        amount: m1,
                        base_amount: m1,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(1_000_000),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
                JournalLine {
                    leg: LegInput {
                        account_version_id: debit_acct.clone(),
                        side: LegSide::Debit,
                        amount: m2,
                        base_amount: m2,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(1_000_000),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
                JournalLine {
                    leg: LegInput {
                        account_version_id: credit_acct.clone(),
                        side: LegSide::Credit,
                        amount: total,
                        base_amount: total,
                        hot_slots: Default::default(),
                        extra_dims: Default::default(),
                    },
                    nu_amount: zero,
                    qty_micro: QtyMicro(0),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                },
            ],
            pairs: vec![
                JournalPair {
                    debit_line_no: 1,
                    credit_line_no: 3,
                    base_amount: m1,
                    nu_amount: zero,
                },
                JournalPair {
                    debit_line_no: 2,
                    credit_line_no: 3,
                    base_amount: m2,
                    nu_amount: zero,
                },
            ],
        });
    }

    Ok(PostingGroup {
        document_id: None,
        economic_date: date,
        doc_signed_on: date,
        edo_received_on: None,
        occurred_on: date,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: cur,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries,
    })
}

fn approved_stock_fixture() -> Result<StockCompensationCheck, Box<dyn std::error::Error>> {
    Ok(StockCompensationCheck::Approved {
        compensation_method: "full_red_storno_and_lot_return".to_owned(),
        lot_check_passed: true,
        verified_positions: vec![
            StockPositionCheck {
                line_key: "line-1".to_owned(),
                warehouse_id: "wh-main".to_owned(),
                lot_id: "lot-01".to_owned(),
                qty_micro: QtyMicro(1_000_000),
                amount: Money::new(LINE1_MINOR, CurrencyCode::RUB)?,
                lot_available: true,
            },
            StockPositionCheck {
                line_key: "line-2".to_owned(),
                warehouse_id: "wh-second".to_owned(),
                lot_id: "lot-02".to_owned(),
                qty_micro: QtyMicro(1_000_000),
                amount: Money::new(LINE2_MINOR, CurrencyCode::RUB)?,
                lot_available: true,
            },
        ],
    })
}

fn storno_count(conn: &rusqlite::Connection, org_id: &str) -> Result<i64, rusqlite::Error> {
    conn.query_row(
        "SELECT COUNT(DISTINCT posting_group_id) FROM fin_journal_entry WHERE org_id=?1 AND entry_kind='storno'",
        [org_id],
        |r| r.get(0),
    )
}

fn outbox_count_for_key(
    conn: &rusqlite::Connection,
    org_id: &str,
    idem_key: &str,
) -> Result<i64, rusqlite::Error> {
    conn.query_row(
        "SELECT COUNT(*) FROM sync_outbox WHERE org_id=?1 AND idempotency_key=?2",
        params![org_id, idem_key],
        |r| r.get(0),
    )
}

#[tokio::test]
async fn sqlite_full_storno_once_production_dispatch_recovery_replay_and_isolation() -> TestResult {
    let (_dir, host, mut ctx) = open_seeded_db().await?;
    let org = ctx.org_id.as_str().to_owned();
    let org = org.as_str();
    let date = BusinessDate::parse("2026-03-06")?;

    // 1. Post the 2-line 340,50 RUB (100,00 + 240,50, 1 + 1 units) receipt across RSBU + MGMT.
    let posting_payload = serde_json::to_value(two_line_receipt_posting()?)?;
    let (rsbu_entry_id, mgmt_entry_id, original_group_id) = {
        let tx = host.begin_immediate_write().await?;
        let raw = journal::dispatch(
            tx.conn()?,
            &ctx,
            "ledger.post_manual_memo",
            &posting_payload,
            "post-receipt-34050-two-lines",
            NOW_MS,
        )?
        .ok_or("expected posting receipt")?;
        let v: Value = serde_json::from_str(&raw)?;
        let group_id = v["postingGroupId"]
            .as_str()
            .ok_or("missing postingGroupId")?
            .to_owned();
        let rsbu_id: String = tx.conn()?.query_row(
            "SELECT id FROM fin_journal_entry WHERE org_id=?1 AND posting_group_id=?2 AND book_code='RSBU'",
            params![org, &group_id],
            |r| r.get(0),
        )?;
        let mgmt_id: String = tx.conn()?.query_row(
            "SELECT id FROM fin_journal_entry WHERE org_id=?1 AND posting_group_id=?2 AND book_code='MGMT'",
            params![org, &group_id],
            |r| r.get(0),
        )?;
        tx.commit()?;
        (
            JournalEntryId::parse(&rsbu_id)?,
            JournalEntryId::parse(&mgmt_id)?,
            JournalEntryId::parse(&group_id)?,
        )
    };

    let idem_key = "storno-34050-once-key-1";
    let base_envelope = FullStornoDispatchPayload {
        request: FullStornoRequest {
            idempotency_key: idem_key.to_owned(),
            source: StornoSourceExpectation {
                org_id: ctx.org_id.clone(),
                entry_id: rsbu_entry_id.clone(),
                posting_group_id: original_group_id.clone(),
                source_document_id: None,
                expected_version: 1,
            },
            occurred_on: date,
            reason: "Полное сторно поступления 340,50 RUB перед заменой на 335,50 RUB".to_owned(),
            mode: StornoMode::RedNegative,
            tax_period_nu: None,
            vat_period: None,
            vat_sheet_kind: None,
        },
        stock_compensation: Some(approved_stock_fixture()?),
        current_source_version: Some(1),
    };
    let storno_payload = serde_json::to_value(&base_envelope)?;

    // 2. Admission checks on real SQLite before any commit (each leaves 0 stornos).
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;

        // 2a. CounterEntry mode rejected (422).
        let mut counter_env = base_envelope.clone();
        counter_env.request.mode = StornoMode::CounterEntry;
        let err = journal::dispatch(
            conn,
            &ctx,
            RED_STORNO_ONCE,
            &serde_json::to_value(&counter_env)?,
            idem_key,
            NOW_MS + 1,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.ledger.invalid_storno_mode");
        assert_eq!(err.status, 422);

        // 2b. Revoked permission (viewer role) rejected (403).
        let viewer_ctx = make_ctx(11, "viewer");
        let err = journal::dispatch(
            conn,
            &viewer_ctx,
            RED_STORNO_ONCE,
            &storno_payload,
            idem_key,
            NOW_MS + 2,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.authz.forbidden");
        assert_eq!(err.status, 403);

        // 2c. Foreign organization rejected (403).
        let foreign_ctx = make_ctx(99, "standalone_owner");
        let err = journal::dispatch(
            conn,
            &foreign_ctx,
            RED_STORNO_ONCE,
            &storno_payload,
            idem_key,
            NOW_MS + 3,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.authz.tenant_mismatch");
        assert_eq!(err.status, 403);

        // 2d. Stale source version rejected (409).
        let mut stale_env = base_envelope.clone();
        stale_env.current_source_version = Some(2);
        let err = journal::dispatch(
            conn,
            &ctx,
            RED_STORNO_ONCE,
            &serde_json::to_value(&stale_env)?,
            idem_key,
            NOW_MS + 4,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.ledger.stale_source_version");
        assert_eq!(err.status, 409);

        // 2e. F17c stock compensation blocked rejected (409).
        let mut blocked_env = base_envelope.clone();
        blocked_env.stock_compensation = Some(StockCompensationCheck::Blocked {
            reason: "lot-02 consumed".to_owned(),
            escalate_to: "methodologist".to_owned(),
        });
        let err = journal::dispatch(
            conn,
            &ctx,
            RED_STORNO_ONCE,
            &serde_json::to_value(&blocked_env)?,
            idem_key,
            NOW_MS + 5,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.ledger.storno_stock_compensation_blocked");
        assert_eq!(err.status, 409);

        // 2f. Closed period rejected (409 with fallback 2026-04).
        conn.execute(
            "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=lock_epoch+1 \
             WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-03'",
            [org],
        )?;
        conn.execute(
            "UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1 \
             WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-03'",
            [org],
        )?;
        let err = journal::dispatch(
            conn,
            &ctx,
            RED_STORNO_ONCE,
            &storno_payload,
            idem_key,
            NOW_MS + 6,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.ledger.period_closed");
        assert_eq!(err.status, 409);
        assert!(err.detail.contains("2026-04"));
        assert_eq!(storno_count(conn, org)?, 0);
        drop(tx);
    }

    // 3. Drop BEFORE commit (ROLLBACK): 0 stornos, recovery returns NotFound.
    {
        ctx.correlation_id = CommandReceiptId::generate();
        let tx = host.begin_immediate_write().await?;
        let raw = journal::dispatch(
            tx.conn()?,
            &ctx,
            RED_STORNO_ONCE,
            &storno_payload,
            idem_key,
            NOW_MS + 7,
        )?
        .ok_or("expected storno receipt before simulated drop")?;
        assert!(raw.contains(r#""totalDebit":{"currency":"RUB","minor":"-34050"}"#));
        drop(tx);
    }
    {
        let tx = host.begin_immediate_write().await?;
        assert_eq!(storno_count(tx.conn()?, org)?, 0);
        let rec = journal::recover_full_storno_by_key(
            tx.conn()?,
            &ctx,
            idem_key,
            date,
            approved_stock_fixture()?,
        )?;
        assert!(matches!(rec, FullStornoRecoveryStatus::NotFound));
        drop(tx);
    }

    // 4. Commit full red storno once via production dispatcher.
    let committed_receipt: FullStornoReceipt = {
        ctx.correlation_id = CommandReceiptId::generate();
        let tx = host.begin_immediate_write().await?;
        let raw = journal::dispatch(
            tx.conn()?,
            &ctx,
            RED_STORNO_ONCE,
            &storno_payload,
            idem_key,
            NOW_MS + 8,
        )?
        .ok_or("expected committed storno receipt")?;
        tx.commit()?;
        assert!(raw.contains(r#""totalDebit":{"currency":"RUB","minor":"-34050"}"#));
        assert!(raw.contains(r#""totalCredit":{"currency":"RUB","minor":"-34050"}"#));
        serde_json::from_str(&raw)?
    };
    assert!(!committed_receipt.replayed);
    assert_eq!(
        committed_receipt.total_debit,
        Money::new(-RECEIPT_TOTAL_MINOR, CurrencyCode::RUB)?
    );
    assert_eq!(
        committed_receipt.total_credit,
        Money::new(-RECEIPT_TOTAL_MINOR, CurrencyCode::RUB)?
    );

    // 5. Post-commit verification: lines/qty_micro, OSV == 0, same-key replay, payload_mismatch,
    //    cross-tenant & revoked-permission isolation, competing second author on MGMT book,
    //    and period closed AFTER commit!
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        assert_eq!(storno_count(conn, org)?, 1);
        assert_eq!(outbox_count_for_key(conn, org, idem_key)?, 1);

        // Verify signed storno line totals (-34050 / -34050) AND unit cancellation (-2_000_000 qty_micro).
        let (storno_dr, storno_cr, storno_qty): (i64, i64, i64) = conn.query_row(
            "SELECT \
               COALESCE(SUM(CASE WHEN side='debit' THEN base_amount_minor ELSE 0 END), 0), \
               COALESCE(SUM(CASE WHEN side='credit' THEN base_amount_minor ELSE 0 END), 0), \
               COALESCE(SUM(qty_micro), 0) \
             FROM fin_journal_line \
             WHERE org_id=?1 AND entry_id=?2",
            params![org, committed_receipt.storno_entry_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(storno_dr, -RECEIPT_TOTAL_MINOR);
        assert_eq!(storno_cr, -RECEIPT_TOTAL_MINOR);
        assert_eq!(storno_qty, -2_000_000);

        // Intermediate OSV across RSBU + MGMT nets strictly to zero.
        let sel = parse_query("fin.trial_balance", r#"{"currency":"RUB"}"#)?
            .ok_or("missing trial_balance selector")?;
        let tb = query_metadata(conn, &ctx, false, sel)?.data;
        let rows = tb.as_array().ok_or("trial_balance must be array")?;
        for row in rows {
            assert_eq!(row["turnoverDr"]["minor"], json!("0"), "non-zero dr: {row}");
            assert_eq!(row["turnoverCr"]["minor"], json!("0"), "non-zero cr: {row}");
            assert_eq!(row["balance"]["minor"], json!("0"), "non-zero bal: {row}");
        }

        // Same-key replay after commit returns replayed=true and adds 0 outbox/storno rows.
        ctx.correlation_id = CommandReceiptId::generate();
        let replay_raw = journal::dispatch(
            conn,
            &ctx,
            RED_STORNO_ONCE,
            &storno_payload,
            idem_key,
            NOW_MS + 9,
        )?
        .ok_or("expected replayed storno receipt")?;
        let replayed: FullStornoReceipt = serde_json::from_str(&replay_raw)?;
        assert!(replayed.replayed);
        assert_eq!(replayed.storno_entry_id, committed_receipt.storno_entry_id);
        assert_eq!(
            replayed.storno_posting_group_id,
            committed_receipt.storno_posting_group_id
        );
        assert_eq!(storno_count(conn, org)?, 1);
        assert_eq!(outbox_count_for_key(conn, org, idem_key)?, 1);

        // Mutated payload under the same key -> 409 payload_mismatch.
        let mut mutated_env = base_envelope.clone();
        mutated_env.request.vat_period = Some("2026-Q2".to_owned());
        let mismatch = journal::dispatch(
            conn,
            &ctx,
            RED_STORNO_ONCE,
            &serde_json::to_value(&mutated_env)?,
            idem_key,
            NOW_MS + 10,
        )
        .unwrap_err();
        assert_eq!(mismatch.code, "aifina.idempotency.payload_mismatch");
        assert_eq!(mismatch.status, 409);

        // Cross-tenant actor cannot replay OR recover committed key -> 403 tenant_mismatch.
        let foreign_ctx = make_ctx(99, "standalone_owner");
        let err = journal::dispatch(
            conn,
            &foreign_ctx,
            RED_STORNO_ONCE,
            &storno_payload,
            idem_key,
            NOW_MS + 11,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.authz.tenant_mismatch");
        assert_eq!(err.status, 403);
        let err = journal::recover_full_storno_by_key(
            conn,
            &foreign_ctx,
            idem_key,
            date,
            approved_stock_fixture()?,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.authz.tenant_mismatch");
        assert_eq!(err.status, 403);

        // Revoked permission actor cannot recover committed key -> 403 forbidden.
        let viewer_ctx = make_ctx(11, "viewer");
        let err = journal::recover_full_storno_by_key(
            conn,
            &viewer_ctx,
            idem_key,
            date,
            approved_stock_fixture()?,
        )
        .unwrap_err();
        assert_eq!(err.code, "aifina.authz.forbidden");
        assert_eq!(err.status, 403);

        // Competing second author with different key targeting MGMT book -> 409 storno_overflow.
        let mut competing_env = base_envelope.clone();
        competing_env.request.idempotency_key = "storno-34050-competing-mgmt".to_owned();
        competing_env.request.source.entry_id = mgmt_entry_id;
        let competing_err = journal::dispatch(
            conn,
            &ctx,
            RED_STORNO_ONCE,
            &serde_json::to_value(&competing_env)?,
            "storno-34050-competing-mgmt",
            NOW_MS + 12,
        )
        .unwrap_err();
        assert_eq!(competing_err.code, "aifina.ledger.storno_overflow");
        assert_eq!(competing_err.status, 409);
        assert_eq!(storno_count(conn, org)?, 1);

        // Close period AFTER commit -> same-key replay STILL returns accepted receipt,
        // and recovery reconciles net 0 while blocking replacement (2026-04 fallback).
        conn.execute(
            "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=lock_epoch+1 \
             WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-03'",
            [org],
        )?;
        conn.execute(
            "UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1 \
             WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-03'",
            [org],
        )?;
        let closed_replay_raw = journal::dispatch(
            conn,
            &ctx,
            RED_STORNO_ONCE,
            &storno_payload,
            idem_key,
            NOW_MS + 13,
        )?
        .ok_or("expected replayed storno receipt after period close")?;
        let closed_replayed: FullStornoReceipt = serde_json::from_str(&closed_replay_raw)?;
        assert!(closed_replayed.replayed);
        assert_eq!(
            closed_replayed.storno_entry_id,
            committed_receipt.storno_entry_id
        );
        assert_eq!(storno_count(conn, org)?, 1);

        let closed_recovery = journal::recover_full_storno_by_key(
            conn,
            &ctx,
            idem_key,
            date,
            approved_stock_fixture()?,
        )?;
        match closed_recovery {
            FullStornoRecoveryStatus::Committed(rec) => {
                assert!(rec.receipt.replayed);
                assert_eq!(rec.net_debit, Money::zero(CurrencyCode::RUB));
                assert_eq!(rec.net_credit, Money::zero(CurrencyCode::RUB));
                assert!(!rec.replacement_allowed);
                assert!(
                    rec.replacement_block_reason
                        .as_deref()
                        .unwrap_or("")
                        .contains("2026-04")
                );
            }
            FullStornoRecoveryStatus::NotFound => {
                return Err("expected committed storno on closed period recovery".into());
            }
        }

        // Compatible existing reader (rollback after write): both original and storno readable.
        let orig_sel = parse_query(
            "fin.journal_entry",
            &json!({"entryId": rsbu_entry_id.as_str()}).to_string(),
        )?
        .ok_or("missing journal_entry selector")?;
        let orig_view = query_metadata(conn, &ctx, false, orig_sel)?.data;
        assert!(!orig_view.is_null());

        let rev_sel = parse_query(
            "fin.journal_entry",
            &json!({"entryId": committed_receipt.storno_entry_id.as_str()}).to_string(),
        )?
        .ok_or("missing journal_entry selector")?;
        let rev_view = query_metadata(conn, &ctx, false, rev_sel)?.data;
        assert_eq!(
            rev_view["identities"][0]["reversal"]["entryId"],
            json!(rsbu_entry_id.as_str())
        );
        drop(tx);
    }

    Ok(())
}
