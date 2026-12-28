//! Real SQLite tests for B55a posting queue handoff (Z122, Z145, Z147, rollback, posted guard).
//! Exercises the real `tax::command` / `tax::query` bus, live DB mid-batch revocation, and stale-tab
//! `policy_epoch` rejection.
use super::{
    EnqueuePostingQueueRequest, POSTING_QUEUE_COMMAND, PostingQueueRecord, QueueItemStatus,
    READ_POSTING_QUEUE_QUERY, handoff_accepted_to_queue_with_guard,
};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::statement::{
    Account, draft, merge,
    selection_accept::{AcceptSelectionReviewRequest, accept_selection_review_with_guard},
    selection_review::{CreateSelectionReviewRequest, RowProposalInput, create_selection_review},
};
use aifina_core::{
    AccountId, ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, DocumentId, Money,
    OrgId, PaymentId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const ACC20: &str = "40702810200000000001";
const DAY: &str = "2026-12-21";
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

fn next_ctx(base: &TenantCtx) -> TenantCtx {
    let mut ctx = base.clone();
    ctx.correlation_id = CommandReceiptId::generate();
    ctx
}

async fn setup_rows(
    count: usize,
    amount_minor: i64,
) -> Result<
    (
        Connection,
        OrgId,
        OrgId,
        PaymentId,
        PrefixedUlid,
        Vec<PrefixedUlid>,
    ),
    Err,
> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc_id = PrefixedUlid::from_parts("bnk", 1, 0, 1)?;
    let gl = AccountId::generate();
    let tenant = "ten_01J00000000000000000000001";
    let settings = json!({"bankLedgerAccounts": {acc_id.as_str(): gl.as_str()}}).to_string();

    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    for org in [&org_a, &org_b] {
        tx.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
            params![org.as_str(), tenant, settings],
        )?;
    }
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'51','active','RUB','2026-01-01')",
        params![gl.as_str(), org_a.as_str()],
    )?;
    for code in ["60.01", "26.01", "76.09"] {
        tx.execute(
            "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,?3,'active','RUB','2026-01-01')",
            params![AccountId::generate().as_str(), org_a.as_str(), code],
        )?;
    }
    tx.execute(
        "INSERT INTO bnk_cat_rule(id,org_id,rule_code,priority,predicate_jcs,account_code) VALUES(?1,?2,'vendor_default',60,?3,'60.01')",
        params![
            PaymentId::generate().as_str(),
            org_a.as_str(),
            json!({"counterpartyInn": INN}).to_string()
        ],
    )?;
    tx.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
        params![org_a.as_str(), cid.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![org_a.as_str(), acc_id.as_str(), cid.as_str(), ACC20],
    )?;
    tx.commit()?;

    let ctx_a = make_ctx(&org_a, "chief_accountant", 1, 7)?;
    let day = BusinessDate::parse(DAY)?;
    let entries: Vec<RawBankStatementEntry> = (0..count)
        .map(|i| RawBankStatementEntry {
            external_entry_id: format!("ext-{i:02}"),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status: BankStatementEntryStatus::PostedSettled,
            booking_date: day,
            amount: Money::new(amount_minor, CurrencyCode::RUB).unwrap(),
            is_credit: false,
            counterparty_name: format!("Vendor {i:02}"),
            counterparty_inn: INN.into(),
            purpose: format!("Expense line {i:02}"),
            occurrence_seq: 0,
        })
        .collect();
    let batch = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(day, day)?,
        entries,
    };
    let account = Account {
        id: acc_id.clone(),
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    merge(
        &mut SqlTx(&tx),
        &ctx_a,
        &account,
        &batch,
        Default::default(),
        None,
        false,
    )
    .await?;
    tx.commit()?;

    let mut stmt = conn.prepare(
        "SELECT id FROM bnk_statement_tx WHERE org_id=?1 AND account_id=?2 ORDER BY provider_tx_id",
    )?;
    let tx_ids: Vec<PrefixedUlid> = stmt
        .query_map(params![org_a.as_str(), acc_id.as_str()], |r| {
            r.get::<_, String>(0)
        })?
        .map(|s| s.unwrap().parse().unwrap())
        .collect();
    drop(stmt);
    Ok((conn, org_a, org_b, cid, acc_id, tx_ids))
}

fn side_effects(conn: &Connection) -> Result<(i64, i64, i64), Err> {
    Ok((
        conn.query_row("SELECT COUNT(*) FROM doc_draft_entry", [], |r| r.get(0))?,
        conn.query_row("SELECT COUNT(*) FROM fin_journal_entry", [], |r| r.get(0))?,
        conn.query_row("SELECT COUNT(*) FROM bnk_payment_order_58n", [], |r| {
            r.get(0)
        })?,
    ))
}

#[tokio::test]
async fn z122_handoff_preserves_edited_draft_isolates_u_and_allows_readonly_history() -> TestResult
{
    let (mut conn, org_a, _org_b, cid, acc_id, tx_ids) = setup_rows(2, 7_000_000).await?;
    let r_id = tx_ids[0].clone();
    let u_id = tx_ids[1].clone();
    let acct = make_ctx(&org_a, "chief_accountant", 1, 7)?;
    let auditor = make_ctx(&org_a, "external_auditor", 2, 7)?;
    let day = BusinessDate::parse(DAY)?;
    let period = DateRange::new(day, day)?;

    // Create B30 draft for R and simulate user editing the proposed article to 76.09 (revision 2).
    let first: Value = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = draft::categorize(
            &mut SqlTx(&tx),
            &acct,
            &json!({"txId": r_id}).to_string(),
            100,
        )
        .await?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    let r_draft_id = first["aggregateId"]
        .as_str()
        .ok_or("missing draft id")?
        .to_owned();
    let mut edited = first["draft"].clone();
    edited["accountCode"] = json!("76.09");
    conn.execute(
        "UPDATE doc_draft_entry SET proposed_fields=?1, revision=2 WHERE org_id=?2 AND id=?3",
        params![edited.to_string(), org_a.as_str(), r_draft_id],
    )?;

    // Selection review accepts only R; U remains excluded.
    let props = vec![
        RowProposalInput {
            tx_id: r_id.clone(),
            row_version: 2,
            proposed_article: Some("76.09".into()),
            suggestion_key: Some("sug_r".into()),
            ambiguous: false,
            exclusion_reason: None,
            currency_code: Some("RUB".into()),
        },
        RowProposalInput {
            tx_id: u_id.clone(),
            row_version: 1,
            proposed_article: None,
            suggestion_key: None,
            ambiguous: true,
            exclusion_reason: Some("needs_service_basis".into()),
            currency_code: Some("RUB".into()),
        },
    ];
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap = create_selection_review(
        &mut SqlTx(&tx),
        &acct,
        &CreateSelectionReviewRequest {
            connection_id: cid,
            account_id: acc_id,
            period,
            criterion: "single_r".into(),
            intent_key: "rev_z122".into(),
            proposals: props.clone(),
            created_at_ms: 1_766_300_000_000,
        },
    )
    .await?;
    accept_selection_review_with_guard(
        &mut SqlTx(&tx),
        &acct,
        &AcceptSelectionReviewRequest {
            review_id: snap.review_id,
            expected_snapshot_digest: snap.snapshot_digest,
            intent_key: "acc_z122".into(),
            selected_tx_ids: None,
            current_proposals: props,
            batch_enabled: Some(true),
            decided_at_ms: 1_766_300_001_000,
        },
        |_, _| Ok(()),
    )
    .await?;
    tx.commit()?;

    // Verify CommandBus/SemanticQuery capability registration (B55A-01).
    assert_eq!(
        aifina_treasury::adapters::bank::command_ability(POSTING_QUEUE_COMMAND),
        Some("bank.statement.post")
    );
    assert_eq!(
        aifina_treasury::adapters::bank::query_ability(READ_POSTING_QUEUE_QUERY),
        Some("bank.statement.read")
    );

    // Negative: read-only role cannot enqueue posting queue handoff via tax::command.
    let payload = json!({
        "intentKey": "pq_z122",
        "acceptIntentKeys": ["acc_z122"],
        "queuedAtMs": 1_766_300_002_000i64
    });
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = tax::command(
            &tx,
            &auditor,
            POSTING_QUEUE_COMMAND,
            &payload,
            "pq_z122_ro",
            1_766_300_002_000,
        )
        .expect_err("read-only role must not enqueue drafts");
        assert_eq!(err.status, 403);
    }

    // Negative: cannot attach excluded U into posting queue via tax::command.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = tax::command(
            &tx,
            &acct,
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z122_bad_u",
                "acceptIntentKeys": ["acc_z122"],
                "selectedTxIds": [u_id],
                "queuedAtMs": 1_766_300_002_000i64
            }),
            "pq_z122_bad_u",
            1_766_300_002_000,
        )
        .expect_err("excluded row U must not enter posting queue");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.selection_attach_forbidden");
    }

    // Accountant hands off R via tax::command; preserves edited draft 76.09 (rev 2), leaves U unlinked, 0 postings.
    let queued: PostingQueueRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = tax::command(
            &tx,
            &next_ctx(&acct),
            POSTING_QUEUE_COMMAND,
            &payload,
            "pq_z122_1",
            1_766_300_002_000,
        )?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    assert!(!queued.replayed);
    assert_eq!(queued.linked_count, 1);
    assert_eq!(queued.open_count, 0);
    assert_eq!(queued.journal_groups_created, 0);
    assert_eq!(queued.items[0].tx_id, r_id);
    assert_eq!(
        queued.items[0].draft_id.as_ref().map(DocumentId::as_str),
        Some(r_draft_id.as_str())
    );
    assert_eq!(queued.items[0].document_revision, Some(2));
    assert_eq!(queued.items[0].document_status.as_deref(), Some("DRAFT"));
    assert_eq!(queued.items[0].draft_account_code.as_deref(), Some("76.09"));
    assert_eq!(queued.items[0].journal_entry_id, None);
    assert_eq!(queued.open_exclusions.len(), 1);
    assert_eq!(queued.open_exclusions[0].tx_id, u_id);
    assert_eq!(side_effects(&conn)?, (1, 0, 0));

    // Replay via tax::command returns the exact same draft link without creating new effects.
    let replay: PostingQueueRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = tax::command(
            &tx,
            &next_ctx(&acct),
            POSTING_QUEUE_COMMAND,
            &payload,
            "pq_z122_2",
            1_766_300_003_000,
        )?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    assert!(replay.replayed);
    assert_eq!(replay.items[0].draft_id, queued.items[0].draft_id);
    assert_eq!(side_effects(&conn)?, (1, 0, 0));

    // Read-only role CAN read the saved queue history via tax::query without write command ability.
    let read_back: PostingQueueRecord = {
        let page = tax::query(
            &conn,
            &auditor,
            READ_POSTING_QUEUE_QUERY,
            &json!({"intentKey": "pq_z122"}),
            1_766_300_003_500,
        )?;
        serde_json::from_value(page.data)?
    };
    assert_eq!(read_back.linked_count, 1);
    assert_eq!(read_back.items[0].tx_id, r_id);
    assert_eq!(side_effects(&conn)?, (1, 0, 0));
    Ok(())
}

#[tokio::test]
async fn z145_z147_handoff_47_unique_drafts_resume_revoke_swap_and_rollback() -> TestResult {
    let (mut conn, org_a, org_b, cid, acc_id, tx_ids) = setup_rows(50, 10_000).await?;
    let acct_v7 = make_ctx(&org_a, "chief_accountant", 1, 7)?;
    let acct_v8 = make_ctx(&org_a, "chief_accountant", 1, 8)?;
    let org_b_acct = make_ctx(&org_b, "chief_accountant", 2, 7)?;
    let day = BusinessDate::parse(DAY)?;
    let period = DateRange::new(day, day)?;

    let props: Vec<RowProposalInput> = tx_ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            if i < 47 {
                RowProposalInput {
                    tx_id: id.clone(),
                    row_version: 1,
                    proposed_article: Some("60.01".into()),
                    suggestion_key: Some(format!("sug_{i:02}")),
                    ambiguous: false,
                    exclusion_reason: None,
                    currency_code: Some("RUB".into()),
                }
            } else {
                RowProposalInput {
                    tx_id: id.clone(),
                    row_version: 1,
                    proposed_article: None,
                    suggestion_key: None,
                    ambiguous: true,
                    exclusion_reason: Some("needs_manual_classification".into()),
                    currency_code: Some("RUB".into()),
                }
            }
        })
        .collect();
    let mut drifted = props.clone();
    let drifted_tx = drifted[46].tx_id.clone();
    drifted[46].proposed_article = Some("26.01".into());
    drifted[46].row_version = 2;

    // B54a + B54b: accept 46 unchanged, then re-review & accept row 46 separately (47 total, 3 open).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap1 = create_selection_review(
        &mut SqlTx(&tx),
        &acct_v7,
        &CreateSelectionReviewRequest {
            connection_id: cid.clone(),
            account_id: acc_id.clone(),
            period,
            criterion: "unambiguous_rule_suggestion".into(),
            intent_key: "rev_z145_1".into(),
            proposals: props,
            created_at_ms: 1_766_300_000_000,
        },
    )
    .await?;
    accept_selection_review_with_guard(
        &mut SqlTx(&tx),
        &acct_v7,
        &AcceptSelectionReviewRequest {
            review_id: snap1.review_id,
            expected_snapshot_digest: snap1.snapshot_digest,
            intent_key: "acc_z144_1".into(),
            selected_tx_ids: None,
            current_proposals: drifted.clone(),
            batch_enabled: Some(true),
            decided_at_ms: 1_766_300_001_000,
        },
        |_, _| Ok(()),
    )
    .await?;
    let snap2 = create_selection_review(
        &mut SqlTx(&tx),
        &acct_v7,
        &CreateSelectionReviewRequest {
            connection_id: cid,
            account_id: acc_id,
            period,
            criterion: "single_drifted_row".into(),
            intent_key: "rev_z145_2".into(),
            proposals: drifted.clone(),
            created_at_ms: 1_766_300_002_000,
        },
    )
    .await?;
    accept_selection_review_with_guard(
        &mut SqlTx(&tx),
        &acct_v7,
        &AcceptSelectionReviewRequest {
            review_id: snap2.review_id,
            expected_snapshot_digest: snap2.snapshot_digest,
            intent_key: "acc_z145_last".into(),
            selected_tx_ids: Some(vec![drifted_tx.clone()]),
            current_proposals: drifted,
            batch_enabled: Some(true),
            decided_at_ms: 1_766_300_003_000,
        },
        |_, _| Ok(()),
    )
    .await?;
    tx.commit()?;

    let req = EnqueuePostingQueueRequest {
        intent_key: "pq_z145".into(),
        accept_intent_keys: vec!["acc_z144_1".into(), "acc_z145_last".into()],
        selected_tx_ids: None,
        expected_draft_ids: BTreeMap::new(),
        queue_enabled: Some(true),
        queued_at_ms: 1_766_300_004_000,
    };

    // Step 2: Stop right after the 1st link, persist it, and re-read from a new transaction.
    let first_stop = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rec = handoff_accepted_to_queue_with_guard(&mut SqlTx(&tx), &acct_v7, &req, |i, _| {
            if i == 1 {
                Err(ProblemDetails::from_code(
                    "aifina.infra.reply_lost",
                    "Simulated stop after first link",
                )
                .with_status(503))
            } else {
                Ok(())
            }
        })
        .await?;
        tx.commit()?;
        rec
    };
    assert_eq!(first_stop.linked_count, 1);
    assert_eq!(first_stop.open_count, 46);
    assert_eq!(first_stop.last_confirmed_version, 2);
    assert_eq!(
        first_stop.stopped_reason.as_deref(),
        Some("aifina.infra.reply_lost")
    );
    assert_eq!(side_effects(&conn)?, (1, 0, 0));

    let reread_one: PostingQueueRecord = {
        let page = tax::query(
            &conn,
            &acct_v7,
            READ_POSTING_QUEUE_QUERY,
            &json!({"intentKey": "pq_z145"}),
            1_766_300_004_100,
        )?;
        serde_json::from_value(page.data)?
    };
    assert_eq!(reread_one.linked_count, 1);
    assert_eq!(reread_one.open_count, 46);
    assert_eq!(reread_one.linked_by_currency["RUB"].outflow_minor, "10000");
    assert_eq!(reread_one.exclusions_by_currency["RUB"].count, 3);
    assert_eq!(
        reread_one.exclusions_by_currency["RUB"].outflow_minor,
        "30000"
    );
    let first_tx_id = reread_one.items[0].tx_id.clone();
    let first_draft_id = reread_one.items[0]
        .draft_id
        .clone()
        .ok_or("missing first draft_id")?;

    // Z147 (live production path via tax::command, B55A-02): freeze org write fence inside SQLite
    // right after the 12th doc_draft_entry insert so enqueue_command stops mid-batch with no test hook.
    conn.execute_batch(
        "CREATE TRIGGER trg_z147_freeze_at_12
         AFTER INSERT ON doc_draft_entry
         WHEN (SELECT COUNT(*) FROM doc_draft_entry) = 12
         BEGIN
             UPDATE core_organization SET write_fence_state = 'DRAINING_FREEZE' WHERE id = NEW.org_id;
         END;",
    )?;
    let mid_stop: PostingQueueRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = tax::command(
            &tx,
            &next_ctx(&acct_v7),
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z145",
                "acceptIntentKeys": ["acc_z144_1", "acc_z145_last"],
                "queueEnabled": true,
                "queuedAtMs": 1_766_300_004_000i64
            }),
            "pq_z145_mid",
            1_766_300_004_200,
        )?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    conn.execute_batch("DROP TRIGGER trg_z147_freeze_at_12;")?;
    assert_eq!(mid_stop.linked_count, 12);
    assert_eq!(mid_stop.open_count, 35);
    assert_eq!(
        mid_stop.stopped_reason.as_deref(),
        Some("aifina.auth.permission_revoked")
    );
    assert_eq!(side_effects(&conn)?, (12, 0, 0));

    // Foreign org cannot read org A's queue via tax::query.
    {
        let err = tax::query(
            &conn,
            &org_b_acct,
            READ_POSTING_QUEUE_QUERY,
            &json!({"intentKey": "pq_z145"}),
            1_766_300_004_300,
        )
        .expect_err("org B must not read org A posting queue");
        assert_eq!(err.status, 403);
    }

    // Re-admit org A and resume from new device/epoch (p8) via tax::command:
    // completes ONLY the missing 35 rows -> 47 distinct drafts and raises policy_epoch to 8.
    conn.execute(
        "UPDATE core_organization SET write_fence_state = 'ACTIVE' WHERE id = ?1",
        params![org_a.as_str()],
    )?;
    let recovery_started = Instant::now();
    let done: PostingQueueRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = tax::command(
            &tx,
            &next_ctx(&acct_v8),
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z145",
                "acceptIntentKeys": ["acc_z144_1", "acc_z145_last"],
                "queueEnabled": true,
                "queuedAtMs": 1_766_300_004_000i64
            }),
            "pq_z145_resume_v8",
            1_766_300_004_400,
        )?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    let recovery_elapsed_s = recovery_started.elapsed().as_secs_f64();
    println!("B55A_RECOVERY_SECONDS={recovery_elapsed_s:.6}");
    assert!(!done.replayed);
    assert_eq!(done.policy_epoch, 8);
    assert_eq!(done.linked_count, 47);
    assert_eq!(done.open_count, 0);
    assert_eq!(done.stopped_reason, None);
    assert_eq!(done.journal_groups_created, 0);
    assert_eq!(done.exclusions_by_currency["RUB"].count, 3);
    assert_eq!(done.exclusions_by_currency["RUB"].outflow_minor, "30000");
    assert_eq!(done.items[0].draft_id.as_ref(), Some(&first_draft_id));
    let distinct_drafts: BTreeSet<&DocumentId> = done
        .items
        .iter()
        .filter(|it| it.status == QueueItemStatus::Linked)
        .filter_map(|it| it.draft_id.as_ref())
        .collect();
    assert_eq!(distinct_drafts.len(), 47);
    assert_eq!(side_effects(&conn)?, (47, 0, 0));

    // Z147 old-tab rejection: stale session p7 cannot replay or read queue resumed under p8.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = tax::command(
            &tx,
            &next_ctx(&acct_v7),
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z145",
                "acceptIntentKeys": ["acc_z144_1", "acc_z145_last"],
                "queueEnabled": true,
                "queuedAtMs": 1_766_300_004_500i64
            }),
            "pq_z145_stale_v7",
            1_766_300_004_500,
        )
        .expect_err("stale tab p7 must be rejected after p8 resume");
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "aifina.auth.permission_revoked");
    }
    {
        let err = tax::query(
            &conn,
            &acct_v7,
            READ_POSTING_QUEUE_QUERY,
            &json!({"intentKey": "pq_z145"}),
            1_766_300_004_600,
        )
        .expect_err("stale tab p7 must not read queue resumed under p8");
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "aifina.auth.permission_revoked");
    }

    // Confirm drifted row 46 carries accepted_article=26.01 in the queue link.
    let row_46 = done
        .items
        .iter()
        .find(|it| it.tx_id == drifted_tx)
        .ok_or("missing row 46")?;
    assert_eq!(row_46.accepted_article, "26.01");
    assert_eq!(row_46.document_status.as_deref(), Some("DRAFT"));

    // Replay via tax::command returns replayed=true with zero additional writes.
    let replay: PostingQueueRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = tax::command(
            &tx,
            &next_ctx(&acct_v8),
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z145",
                "acceptIntentKeys": ["acc_z144_1", "acc_z145_last"],
                "queueEnabled": true,
                "queuedAtMs": 1_766_300_005_000i64
            }),
            "pq_z145_replay_v8",
            1_766_300_005_000,
        )?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    assert!(replay.replayed);
    assert_eq!(replay.linked_count, 47);
    assert_eq!(side_effects(&conn)?, (47, 0, 0));

    // Z147 negative: tampering expectedDraftIds under same intentKey -> 409 payload_mismatch.
    let fake_doc = DocumentId::generate();
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = tax::command(
            &tx,
            &acct_v8,
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z145",
                "acceptIntentKeys": ["acc_z144_1", "acc_z145_last"],
                "expectedDraftIds": { first_tx_id.as_str(): fake_doc.as_str() },
                "queueEnabled": true,
                "queuedAtMs": 1_766_300_006_000i64
            }),
            "pq_z145_tamper",
            1_766_300_006_000,
        )
        .expect_err("tampered document key under same intentKey must fail");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
    }

    // Z147 negative: new intentKey trying to replace locked document key -> 409 document_link_conflict.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = tax::command(
            &tx,
            &acct_v8,
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z147_swap",
                "acceptIntentKeys": ["acc_z144_1", "acc_z145_last"],
                "expectedDraftIds": { first_tx_id.as_str(): fake_doc.as_str() },
                "queueEnabled": true,
                "queuedAtMs": 1_766_300_006_000i64
            }),
            "pq_z147_swap",
            1_766_300_006_000,
        )
        .expect_err("replacing locked draft key must fail closed");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.document_link_conflict");
    }

    // Rollback switch: disabling queue handler refuses writes while keeping history readable.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = tax::command(
            &tx,
            &acct_v8,
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z145_disabled",
                "acceptIntentKeys": ["acc_z144_1", "acc_z145_last"],
                "queueEnabled": false,
                "queuedAtMs": 1_766_300_007_000i64
            }),
            "pq_z145_disabled",
            1_766_300_007_000,
        )
        .expect_err("disabled queue handler must refuse writes");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.posting_queue_disabled");
        drop(tx);

        let page = tax::query(
            &conn,
            &acct_v8,
            READ_POSTING_QUEUE_QUERY,
            &json!({"intentKey": "pq_z145"}),
            1_766_300_007_100,
        )?;
        let parsed: PostingQueueRecord = serde_json::from_value(page.data)?;
        assert_eq!(parsed.linked_count, 47);
    }

    // Out-of-band document swap detection: replace row 0's doc_draft_entry ID and verify replay fails closed.
    let swapped_id = DocumentId::generate();
    conn.execute(
        "UPDATE doc_draft_entry SET id=?1 WHERE org_id=?2 AND id=?3",
        params![swapped_id.as_str(), org_a.as_str(), first_draft_id.as_str()],
    )?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = tax::command(
            &tx,
            &acct_v8,
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_z145",
                "acceptIntentKeys": ["acc_z144_1", "acc_z145_last"],
                "queueEnabled": true,
                "queuedAtMs": 1_766_300_008_000i64
            }),
            "pq_z145_oob_swap",
            1_766_300_008_000,
        )
        .expect_err("out-of-band draft replacement must fail closed");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.document_link_conflict");
    }
    // Restore original row 0 ID and test posted-draft guard (F16/F17 condition).
    conn.execute(
        "UPDATE doc_draft_entry SET id=?1, status='POSTED', journal_entry_id='jrn_01J00000000000000000000001' WHERE org_id=?2 AND id=?3",
        params![first_draft_id.as_str(), org_a.as_str(), swapped_id.as_str()],
    )?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = tax::command(
            &tx,
            &acct_v8,
            POSTING_QUEUE_COMMAND,
            &json!({
                "intentKey": "pq_after_posted",
                "acceptIntentKeys": ["acc_z144_1"],
                "selectedTxIds": [first_tx_id],
                "queueEnabled": true,
                "queuedAtMs": 1_766_300_009_000i64
            }),
            "pq_after_posted",
            1_766_300_009_000,
        )
        .expect_err("already-posted document must not be replaced or re-queued");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.draft_already_posted");
    }
    Ok(())
}
