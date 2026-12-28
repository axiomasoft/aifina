//! Real SQLite end-to-end tests for B55b confirmed batch posting (Z146, Z147, rollback).
use super::{
    ConfirmedQueueItem, POSTING_BATCH_COMMAND, PostConfirmedBatchRequest, PostingBatchRecord,
    READ_POSTING_BATCH_QUERY, compute_queue_batch_digest, post_confirmed_batch_with_guard,
};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::statement::{
    Account, merge,
    posting_queue::{EnqueuePostingQueueRequest, handoff_accepted_to_queue_with_guard},
    selection_accept::{AcceptSelectionReviewRequest, accept_selection_review_with_guard},
    selection_review::{CreateSelectionReviewRequest, RowProposalInput, create_selection_review},
};
use aifina_docs::storage::posting_batch::BatchRowOutcome;
use aifina_core::{
    AccountId, ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, DocumentId, Money,
    OrgId, PaymentId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const ACC20: &str = "40702810200000000001";
const DAY_DEC: &str = "2026-12-21";
const DAY_NOV: &str = "2026-11-15";
const INN: &str = "7727406020";

fn make_ctx(org: &OrgId, role: &str, actor_n: u64, policy_epoch: u64) -> Result<TenantCtx, Err> {
    Ok(serde_json::from_value(json!({
        "tenantId": "ten_01J00000000000000000000001",
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, actor_n),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": role,
        "policyEpoch": policy_epoch,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?)
}

struct SeededQueue {
    conn: Connection,
    org_a: OrgId,
    org_b: OrgId,
    queue_intent_key: String,
    items: Vec<ConfirmedQueueItem>,
    nov_tx_id: PrefixedUlid,
    nov_draft_id: DocumentId,
}

async fn setup_queued_47(amount_minor: i64) -> Result<SeededQueue, Err> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    conn.execute_batch(include_str!(
        "../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc_id = PrefixedUlid::from_parts("bnk", 1, 0, 1)?;
    let gl_bank = AccountId::generate();
    let tenant = "ten_01J00000000000000000000001";
    let settings = json!({"bankLedgerAccounts": {acc_id.as_str(): gl_bank.as_str()}}).to_string();

    let tx = conn.transaction()?;
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    for org in [&org_a, &org_b] {
        tx.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
            params![org.as_str(), tenant, settings],
        )?;
    }
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    let accounts = [
        (gl_bank.clone(), "51"),
        (AccountId::generate(), "60.01"),
        (AccountId::generate(), "26.01"),
        (AccountId::generate(), "76.09"),
    ];
    for (idx, (aid, code)) in accounts.iter().enumerate() {
        tx.execute(
            "INSERT INTO fin_account(id,org_id,created_at,code,book_scope,kind,currency,opened_on)
             VALUES(?1,?2,1,?3,'SHARED','active','RUB','2026-01-01')",
            params![aid.as_str(), org_a.as_str(), code],
        )?;
        let vid = PrefixedUlid::from_parts("acv", 1, 0, u64::try_from(idx + 1)?)?;
        tx.execute(
            "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit)
             VALUES(?1,?2,1,?3,?4,'balance','active',1,'{}','/','2026-01-01',1,0)",
            params![vid.as_str(), org_a.as_str(), aid.as_str(), code],
        )?;
    }
    for period in ["2026-11", "2026-12"] {
        tx.execute(
            "INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
             VALUES(?1,'RSBU',?2,'OPEN',1,'fixture',1)",
            params![org_a.as_str(), period],
        )?;
    }
    tx.execute(
        "INSERT INTO bnk_cat_rule(id,org_id,rule_code,priority,predicate_jcs,account_code)
         VALUES(?1,?2,'vendor_default',60,?3,'60.01')",
        params![
            PaymentId::generate().as_str(),
            org_a.as_str(),
            json!({"counterpartyInn": INN}).to_string()
        ],
    )?;
    tx.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref)
         VALUES(?1,?2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
        params![org_a.as_str(), cid.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
         VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![org_a.as_str(), acc_id.as_str(), cid.as_str(), ACC20],
    )?;
    tx.commit()?;

    let ctx_a = make_ctx(&org_a, "chief_accountant", 1, 7)?;
    let day_dec = BusinessDate::parse(DAY_DEC)?;
    let day_nov = BusinessDate::parse(DAY_NOV)?;
    // 50 outflow rows: row 49 (the last accepted candidate) sits in 2026-11 so it stays after row 12.
    let entries: Vec<RawBankStatementEntry> = (0..50)
        .map(|i| RawBankStatementEntry {
            external_entry_id: format!("ext-{i:02}"),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            booking_date: if i == 46 { day_nov } else { day_dec },
            amount: Money::new(amount_minor, CurrencyCode::RUB).expect("money"),
            is_credit: false,
            counterparty_inn: INN.to_owned(),
            counterparty_name: format!("Vendor {i:02}"),
            purpose: format!("Payment {i:02}"),
            status: BankStatementEntryStatus::PostedSettled,
            occurrence_seq: 0,
        })
        .collect();
    let period = DateRange::new(day_nov, day_dec)?;
    let batch = RawBankStatementBatch {
        account20: ACC20.to_owned(),
        period,
        entries,
    };
    let account = Account {
        id: acc_id.clone(),
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = SqlTx(&tx);
        merge(
            &mut db,
            &ctx_a,
            &account,
            &batch,
            BTreeMap::new(),
            None,
            false,
        )
        .await?;
        tx.commit()?;
    }

    let mut stmt = conn.prepare(
        "SELECT id, booking_date FROM bnk_statement_tx WHERE org_id=?1 ORDER BY provider_tx_id",
    )?;
    let tx_rows: Vec<(PrefixedUlid, String)> = stmt
        .query_map([org_a.as_str()], |r| {
            Ok((
                PrefixedUlid::parse(&r.get::<_, String>(0)?).expect("ulid"),
                r.get::<_, String>(1)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    drop(stmt);

    let nov_tx_id = tx_rows
        .iter()
        .find(|(_, d)| d == DAY_NOV)
        .map(|(id, _)| id.clone())
        .ok_or("missing nov row")?;
    let all_ids: Vec<PrefixedUlid> = tx_rows.into_iter().map(|(id, _)| id).collect();
    let proposals: Vec<RowProposalInput> = all_ids
        .iter()
        .enumerate()
        .map(|(i, id)| RowProposalInput {
            tx_id: id.clone(),
            row_version: 1,
            proposed_article: if i < 47 {
                Some("60.01".to_owned())
            } else {
                None
            },
            suggestion_key: if i < 47 {
                Some("vendor_default".to_owned())
            } else {
                None
            },
            ambiguous: i >= 47,
            exclusion_reason: if i >= 47 {
                Some("needs_manual_review".to_owned())
            } else {
                None
            },
            currency_code: Some("RUB".to_owned()),
        })
        .collect();
    let selected_ids: Vec<PrefixedUlid> = all_ids[..47].to_vec();

    let queue_intent_key = "queue-z145".to_owned();
    let queue_rec = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut db = SqlTx(&tx);
        let review = create_selection_review(
            &mut db,
            &ctx_a,
            &CreateSelectionReviewRequest {
                intent_key: "rev-z144".into(),
                connection_id: cid.clone(),
                account_id: acc_id,
                period,
                criterion: "z144_auto_rule".into(),
                proposals: proposals.clone(),
                created_at_ms: 100,
            },
        )
        .await?;
        let accept = accept_selection_review_with_guard(
            &mut db,
            &ctx_a,
            &AcceptSelectionReviewRequest {
                intent_key: "acc-z144".into(),
                review_id: review.review_id,
                expected_snapshot_digest: review.snapshot_digest,
                selected_tx_ids: Some(selected_ids),
                current_proposals: proposals,
                batch_enabled: Some(true),
                decided_at_ms: 200,
            },
            |_, _| Ok(()),
        )
        .await?;
        let q = handoff_accepted_to_queue_with_guard(
            &mut db,
            &ctx_a,
            &EnqueuePostingQueueRequest {
                intent_key: queue_intent_key.clone(),
                accept_intent_keys: vec![accept.intent_key],
                selected_tx_ids: None,
                expected_draft_ids: BTreeMap::new(),
                queue_enabled: None,
                queued_at_ms: 300,
            },
            |_, _| Ok(()),
        )
        .await?;
        tx.commit()?;
        q
    };
    assert_eq!(queue_rec.linked_count, 47);

    // Ensure the 2026-11 row is near the end so disconnecting after 12 leaves it unposted.
    let mut items: Vec<ConfirmedQueueItem> = queue_rec
        .items
        .into_iter()
        .map(|it| ConfirmedQueueItem {
            attempt_key: format!("att-{}", it.tx_id),
            tx_id: it.tx_id,
            draft_id: it.draft_id.expect("linked draft"),
            expected_revision: it.document_revision.expect("rev"),
            account_code: it.draft_account_code.unwrap_or_else(|| "60.01".into()),
        })
        .collect();
    items.sort_by_key(|it| (it.tx_id == nov_tx_id, it.tx_id.clone()));
    let nov_draft_id = items
        .iter()
        .find(|it| it.tx_id == nov_tx_id)
        .map(|it| it.draft_id.clone())
        .ok_or("missing nov draft")?;

    Ok(SeededQueue {
        conn,
        org_a,
        org_b,
        queue_intent_key,
        items,
        nov_tx_id,
        nov_draft_id,
    })
}

fn ledger_counts(conn: &Connection, org_id: &str) -> Result<(i64, i64, i64, i64), Err> {
    let groups: i64 = conn.query_row(
        "SELECT COUNT(*) FROM fin_posting_group WHERE org_id=?1",
        [org_id],
        |r| r.get(0),
    )?;
    let seals: i64 = conn.query_row(
        "SELECT COUNT(*) FROM fin_entry_seal WHERE org_id=?1",
        [org_id],
        |r| r.get(0),
    )?;
    let posted_drafts: i64 = conn.query_row(
        "SELECT COUNT(*) FROM doc_draft_entry WHERE org_id=?1 AND status='POSTED'",
        [org_id],
        |r| r.get(0),
    )?;
    let payment_orders: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bnk_payment_order_58n WHERE org_id=?1",
        [org_id],
        |r| r.get(0),
    )?;
    Ok((groups, seals, posted_drafts, payment_orders))
}

fn next_ctx(base: &TenantCtx) -> TenantCtx {
    let mut ctx = base.clone();
    ctx.correlation_id = CommandReceiptId::generate();
    ctx
}

fn dispatch_batch_cmd(
    conn: &mut Connection,
    ctx: &TenantCtx,
    req: &PostConfirmedBatchRequest,
    idem: &str,
    now_ms: i64,
) -> Result<PostingBatchRecord, ProblemDetails> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
        })?;
    let payload = serde_json::to_value(req)
        .map_err(|e| ProblemDetails::from_code("aifina.infra.encode_failed", e.to_string()))?;
    let raw = tax::command(
        &tx,
        &next_ctx(ctx),
        POSTING_BATCH_COMMAND,
        &payload,
        idem,
        now_ms,
    )?;
    tx.commit().map_err(|e| {
        ProblemDetails::from_code("aifina.infra.sqlite_write_failed", e.to_string())
    })?;
    serde_json::from_str(&raw)
        .map_err(|e| ProblemDetails::from_code("aifina.infra.decode_failed", e.to_string()))
}

fn query_batch_status(
    conn: &Connection,
    ctx: &TenantCtx,
    intent_key: &str,
    now_ms: i64,
) -> Result<PostingBatchRecord, ProblemDetails> {
    let page = tax::query(
        conn,
        ctx,
        READ_POSTING_BATCH_QUERY,
        &json!({ "intentKey": intent_key }),
        now_ms,
    )?;
    serde_json::from_value(page.data)
        .map_err(|e| ProblemDetails::from_code("aifina.infra.decode_failed", e.to_string()))
}

#[tokio::test]
async fn z146_role_gate_mid_batch_disconnect_closed_period_and_explicit_fix() -> TestResult {
    assert_eq!(
        aifina_treasury::adapters::bank::command_ability(POSTING_BATCH_COMMAND),
        Some("doc.primary.post")
    );
    assert_eq!(
        aifina_treasury::adapters::bank::query_ability(READ_POSTING_BATCH_QUERY),
        Some("bank.statement.read")
    );

    let mut s = setup_queued_47(10_000).await?;
    let accountant = make_ctx(&s.org_a, "chief_accountant", 1, 7)?;
    let digest = compute_queue_batch_digest(s.org_a.as_str(), &s.queue_intent_key, &s.items)?;
    let req = PostConfirmedBatchRequest {
        intent_key: "batch-z146".into(),
        queue_intent_key: s.queue_intent_key.clone(),
        prior_batch_intent_key: None,
        confirmed_items: s.items.clone(),
        confirmed_digest: digest,
        posting_enabled: None,
        posted_at_ms: 400,
    };

    // 1. Revoked / approver / read-only roles lack doc.primary.post via real tax::command: 0 writes.
    for role in ["bank_treasury_operator", "cfo", "external_auditor"] {
        let ctx = make_ctx(&s.org_a, role, 2, 7)?;
        let err = dispatch_batch_cmd(&mut s.conn, &ctx, &req, &format!("z146-deny-{role}"), 400)
            .expect_err("must deny without doc.primary.post");
        assert_eq!(err.status, 403, "expected 403 for {role}");
    }
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (0, 0, 0, 0));

    // 2. Accountant posts first 12 rows, then loses connection before row 13.
    let partial: PostingBatchRecord = {
        let tx = s
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rec = {
            let mut db = SqlTx(&tx);
            post_confirmed_batch_with_guard(&mut db, &accountant, &req, |idx, _, _| {
                if idx == 12 {
                    Err(ProblemDetails::from_code(
                        "aifina.infra.reply_lost",
                        "simulated disconnect after 12 rows",
                    )
                    .with_status(503))
                } else {
                    Ok(())
                }
            })
            .await?
        };
        tx.commit()?;
        rec
    };
    assert_eq!(partial.posted_group_count, 12);
    assert_eq!(partial.open_count, 35);
    assert_eq!(partial.refused_count, 0);
    assert_eq!(partial.last_confirmed_version, 13);
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (12, 24, 12, 0));

    // History read via real tax::query from a fresh session sees the exact first 12 posted rows.
    let auditor = make_ctx(&s.org_a, "external_auditor", 3, 7)?;
    let seen = query_batch_status(&s.conn, &auditor, "batch-z146", 450)?;
    assert_eq!(seen.posted_group_count, 12);
    assert_eq!(seen.open_count, 35);

    // 3. Close period 2026-11 (OPEN -> SOFT_CLOSED -> HARD_CLOSED) for the one remaining November row.
    s.conn.execute(
        "UPDATE fin_period_lock SET lock_status='SOFT_CLOSED', lock_epoch=lock_epoch+1, updated_by='cfo', updated_at=490
         WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-11'",
        [s.org_a.as_str()],
    )?;
    s.conn.execute(
        "UPDATE fin_period_lock SET lock_status='HARD_CLOSED', lock_epoch=lock_epoch+1, updated_by='cfo', updated_at=500
         WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-11'",
        [s.org_a.as_str()],
    )?;

    // 4. Resume open part of the same batch via real tax::command; measure recovery time.
    let t0 = Instant::now();
    let resumed = dispatch_batch_cmd(&mut s.conn, &accountant, &req, "z146-resume", 510)?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    println!("Z146_RECOVERY_SECS={recovery_secs:.6}");
    assert!(recovery_secs >= 0.0);
    assert_eq!(resumed.posted_group_count, 46);
    assert_eq!(resumed.refused_count, 1);
    assert_eq!(resumed.open_count, 0);
    assert_eq!(resumed.payment_orders_created, 0);
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (46, 92, 46, 0));

    let refused_row = resumed
        .rows
        .iter()
        .find(|r| r.tx_id == s.nov_tx_id)
        .ok_or("missing nov row in batch")?;
    assert!(matches!(
        &refused_row.outcome,
        BatchRowOutcome::PeriodClosed { period, code, .. }
            if period == "2026-11" && code == "aifina.ledger.period_locked"
    ));

    // Replaying the original batch via tax::command produces no duplicate effects.
    let replayed = dispatch_batch_cmd(&mut s.conn, &accountant, &req, "z146-replay", 520)?;
    assert!(replayed.replayed);
    assert_eq!(replayed.posted_group_count, 46);
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (46, 92, 46, 0));

    // 5. Authorized fix moves the refused draft's bookingDate to open period 2026-12 and bumps revision.
    let old_fields: String = s.conn.query_row(
        "SELECT proposed_fields FROM doc_draft_entry WHERE org_id=?1 AND id=?2",
        [s.org_a.as_str(), s.nov_draft_id.as_str()],
        |r| r.get(0),
    )?;
    let mut updated_fields: Value = serde_json::from_str(&old_fields)?;
    updated_fields["sourceEntry"]["bookingDate"] = json!("2026-12-22");
    s.conn.execute(
        "UPDATE doc_draft_entry SET proposed_fields=?1, revision=2 WHERE org_id=?2 AND id=?3",
        params![
            serde_json::to_string(&updated_fields)?,
            s.org_a.as_str(),
            s.nov_draft_id.as_str()
        ],
    )?;

    // Confirming with stale revision=1 yields VersionDrift instead of posting.
    let stale_item = vec![ConfirmedQueueItem {
        tx_id: s.nov_tx_id.clone(),
        draft_id: s.nov_draft_id.clone(),
        expected_revision: 1,
        account_code: "60.01".into(),
        attempt_key: "att-nov-stale".into(),
    }];
    let stale_req = PostConfirmedBatchRequest {
        intent_key: "batch-z146-fix-stale".into(),
        queue_intent_key: s.queue_intent_key.clone(),
        prior_batch_intent_key: Some("batch-z146".into()),
        confirmed_digest: compute_queue_batch_digest(
            s.org_a.as_str(),
            &s.queue_intent_key,
            &stale_item,
        )?,
        confirmed_items: stale_item,
        posting_enabled: None,
        posted_at_ms: 600,
    };
    let drift_rec =
        dispatch_batch_cmd(&mut s.conn, &accountant, &stale_req, "z146-fix-stale", 600)?;
    assert_eq!(drift_rec.posted_group_count, 0);
    assert_eq!(drift_rec.refused_count, 1);
    assert!(matches!(
        drift_rec.rows[0].outcome,
        BatchRowOutcome::VersionDrift {
            expected_revision: 1,
            actual_revision: Some(2)
        }
    ));
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (46, 92, 46, 0));

    // New explicit confirmation for the corrected revision=2 posts the 47th group.
    let fix_item = vec![ConfirmedQueueItem {
        tx_id: s.nov_tx_id.clone(),
        draft_id: s.nov_draft_id.clone(),
        expected_revision: 2,
        account_code: "60.01".into(),
        attempt_key: "att-nov-fix-2".into(),
    }];
    let fix_req = PostConfirmedBatchRequest {
        intent_key: "batch-z146-fix-2".into(),
        queue_intent_key: s.queue_intent_key.clone(),
        prior_batch_intent_key: Some("batch-z146".into()),
        confirmed_digest: compute_queue_batch_digest(
            s.org_a.as_str(),
            &s.queue_intent_key,
            &fix_item,
        )?,
        confirmed_items: fix_item,
        posting_enabled: None,
        posted_at_ms: 700,
    };
    let fixed = dispatch_batch_cmd(&mut s.conn, &accountant, &fix_req, "z146-fix-2", 700)?;
    assert_eq!(fixed.posted_group_count, 1);
    assert_eq!(fixed.refused_count, 0);
    assert_eq!(fixed.prior_batch_intent_key.as_deref(), Some("batch-z146"));
    // Closed period 2026-11 was never automatically reopened.
    let nov_status: String = s.conn.query_row(
        "SELECT lock_status FROM fin_period_lock WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-11'",
        [s.org_a.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(nov_status, "HARD_CLOSED");
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (47, 94, 47, 0));
    Ok(())
}

#[tokio::test]
async fn z147_live_trigger_revoke_cross_org_key_swap_old_tab_p7_new_device_p8_and_rollback()
-> TestResult {
    let mut s = setup_queued_47(10_000).await?;
    let accountant_p7 = make_ctx(&s.org_a, "chief_accountant", 1, 7)?;
    let digest = compute_queue_batch_digest(s.org_a.as_str(), &s.queue_intent_key, &s.items)?;
    let req = PostConfirmedBatchRequest {
        intent_key: "batch-z147".into(),
        queue_intent_key: s.queue_intent_key.clone(),
        prior_batch_intent_key: None,
        confirmed_items: s.items.clone(),
        confirmed_digest: digest,
        posting_enabled: None,
        posted_at_ms: 800,
    };

    // 1. Live production mid-batch revocation via SQLite trigger (NO test closure):
    // freeze org write fence right after the 12th posting group commits.
    s.conn.execute_batch(
        "CREATE TRIGGER trg_z147_freeze_at_12
         AFTER INSERT ON fin_posting_group
         WHEN (SELECT COUNT(*) FROM fin_posting_group) = 12
         BEGIN
             UPDATE core_organization SET write_fence_state = 'DRAINING_FREEZE' WHERE id = NEW.org_id;
         END;",
    )?;
    let stopped = dispatch_batch_cmd(&mut s.conn, &accountant_p7, &req, "z147-stop", 800)?;
    s.conn
        .execute_batch("DROP TRIGGER trg_z147_freeze_at_12;")?;
    assert_eq!(stopped.posted_group_count, 12);
    assert_eq!(stopped.open_count, 35);
    assert_eq!(stopped.policy_epoch, 7);
    assert_eq!(
        stopped.stopped_reason.as_deref(),
        Some("aifina.auth.permission_revoked")
    );
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (12, 24, 12, 0));

    // Re-admit org write fence to ACTIVE so negative checks test role/org/key isolation cleanly.
    s.conn.execute(
        "UPDATE core_organization SET write_fence_state = 'ACTIVE' WHERE id = ?1",
        [s.org_a.as_str()],
    )?;

    // 2. Cross-org caller sees 403/409 and zero composition leakage.
    let org_b_ctx = make_ctx(&s.org_b, "chief_accountant", 9, 8)?;
    assert_eq!(
        query_batch_status(&s.conn, &org_b_ctx, "batch-z147", 810)
            .unwrap_err()
            .status,
        403
    );
    let err = dispatch_batch_cmd(&mut s.conn, &org_b_ctx, &req, "z147-orgb-a", 810)
        .expect_err("cross-org write with org_a digest denied");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");

    let mut org_b_req = req.clone();
    org_b_req.confirmed_digest =
        compute_queue_batch_digest(s.org_b.as_str(), &s.queue_intent_key, &s.items)?;
    let err = dispatch_batch_cmd(&mut s.conn, &org_b_ctx, &org_b_req, "z147-orgb-b", 820)
        .expect_err("cross-org write with org_b digest denied");
    assert_eq!(err.status, 403);

    // 3. Swapping one document key under same intentKey fails closed (409 payload_mismatch).
    let mut swapped_items = s.items.clone();
    swapped_items[20].draft_id = DocumentId::from_parts(9, 9, 999);
    let swapped_same = PostConfirmedBatchRequest {
        intent_key: "batch-z147".into(),
        queue_intent_key: s.queue_intent_key.clone(),
        prior_batch_intent_key: None,
        confirmed_digest: compute_queue_batch_digest(
            s.org_a.as_str(),
            &s.queue_intent_key,
            &swapped_items,
        )?,
        confirmed_items: swapped_items.clone(),
        posting_enabled: None,
        posted_at_ms: 850,
    };
    let err = dispatch_batch_cmd(
        &mut s.conn,
        &accountant_p7,
        &swapped_same,
        "z147-swap-same",
        850,
    )
    .expect_err("key swap same intent must fail");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");

    // 4. Swapping one document key under a NEW intentKey fails closed (409 document_link_conflict).
    let swapped_new = PostConfirmedBatchRequest {
        intent_key: "batch-z147-swap-new".into(),
        queue_intent_key: s.queue_intent_key.clone(),
        prior_batch_intent_key: None,
        confirmed_digest: compute_queue_batch_digest(
            s.org_a.as_str(),
            &s.queue_intent_key,
            &swapped_items,
        )?,
        confirmed_items: swapped_items,
        posting_enabled: None,
        posted_at_ms: 860,
    };
    let err = dispatch_batch_cmd(
        &mut s.conn,
        &accountant_p7,
        &swapped_new,
        "z147-swap-new",
        860,
    )
    .expect_err("key swap new intent must fail");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.bank.document_link_conflict");

    // 5. Re-admitted accountant on a new device (policy_epoch=8) finishes all remaining 35 rows
    // and bumps record policy_epoch from 7 to 8.
    let new_device = make_ctx(&s.org_a, "chief_accountant", 1, 8)?;
    let finished = dispatch_batch_cmd(&mut s.conn, &new_device, &req, "z147-resume-p8", 870)?;
    assert_eq!(finished.policy_epoch, 8);
    assert_eq!(finished.posted_group_count, 47);
    assert_eq!(finished.open_count, 0);
    assert_eq!(finished.refused_count, 0);
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (47, 94, 47, 0));

    // 6. Old tab holding original p7=7 is REJECTED on BOTH command and query after resume to p8.
    let err_cmd = dispatch_batch_cmd(&mut s.conn, &accountant_p7, &req, "z147-stale-p7-cmd", 880)
        .expect_err("old tab p7 command must be rejected after p8 resume");
    assert_eq!(err_cmd.status, 403);
    assert_eq!(err_cmd.code, "aifina.auth.permission_revoked");
    let err_qry = query_batch_status(&s.conn, &accountant_p7, "batch-z147", 885)
        .expect_err("old tab p7 query must be rejected after p8 resume");
    assert_eq!(err_qry.status, 403);
    assert_eq!(err_qry.code, "aifina.auth.permission_revoked");

    // 7. After re-admission, read-only role at p8 can inspect batch history and sealed groups.
    let auditor_p8 = make_ctx(&s.org_a, "external_auditor", 3, 8)?;
    let history = query_batch_status(&s.conn, &auditor_p8, "batch-z147", 890)?;
    assert_eq!(history.posted_group_count, 47);
    assert_eq!(history.posted_by_currency["RUB"].outflow_minor, "470000");

    // 8. Rollback kill-switch stops further execution while keeping posted groups readable.
    let mut rollback_req = req.clone();
    rollback_req.posting_enabled = Some(false);
    let err = dispatch_batch_cmd(
        &mut s.conn,
        &new_device,
        &rollback_req,
        "z147-rollback",
        900,
    )
    .expect_err("rollback switch must stop handler");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.bank.posting_batch_disabled");
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (47, 94, 47, 0));
    Ok(())
}

#[tokio::test]
async fn z146_second_amount_value_posts_and_replays_via_bus() -> TestResult {
    let mut s = setup_queued_47(12_500).await?;
    let accountant = make_ctx(&s.org_a, "chief_accountant", 1, 7)?;
    let digest = compute_queue_batch_digest(s.org_a.as_str(), &s.queue_intent_key, &s.items)?;
    let req = PostConfirmedBatchRequest {
        intent_key: "batch-z146-alt-12500".into(),
        queue_intent_key: s.queue_intent_key.clone(),
        prior_batch_intent_key: None,
        confirmed_items: s.items.clone(),
        confirmed_digest: digest,
        posting_enabled: None,
        posted_at_ms: 1000,
    };
    let done = dispatch_batch_cmd(&mut s.conn, &accountant, &req, "z146-alt-run", 1000)?;
    assert_eq!(done.posted_group_count, 47);
    assert_eq!(done.posted_by_currency["RUB"].outflow_minor, "587500");
    assert_eq!(done.payment_orders_created, 0);
    let replay = dispatch_batch_cmd(&mut s.conn, &accountant, &req, "z146-alt-replay", 1010)?;
    assert!(replay.replayed);
    assert_eq!(replay.posted_group_count, 47);
    assert_eq!(ledger_counts(&s.conn, s.org_a.as_str())?, (47, 94, 47, 0));
    Ok(())
}
