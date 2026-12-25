//! Real SQLite tests for B54b unchanged-row acceptance (Z144, Z145, Z147, rollback).
use super::{
    ACCEPT_REVIEW_COMMAND, AcceptSelectionReviewRequest, READ_ACCEPT_QUERY, SelectionAcceptRecord,
    SelectionRowOutcome, accept_selection_review_with_guard, read_accept_status,
};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::{
    statement::{
        Account, merge,
        selection_review::{
            CreateSelectionReviewRequest, RowProposalInput, create_selection_review,
        },
    },
    storage,
};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const ACC20: &str = "40702810200000000001";
const DAY: &str = "2026-12-21";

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

async fn setup_50() -> Result<
    (
        Connection,
        TenantCtx,
        TenantCtx,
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
    let tenant = "ten_01J00000000000000000000001";
    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    for org in [&org_a, &org_b] {
        tx.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![org.as_str(), tenant],
        )?;
    }
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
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

    let ctx_a = make_ctx(&org_a, "approver", 1, 7)?;
    let ctx_b = make_ctx(&org_b, "approver", 2, 7)?;
    let day = BusinessDate::parse(DAY)?;
    let entries: Vec<RawBankStatementEntry> = (0..50)
        .map(|i| RawBankStatementEntry {
            external_entry_id: format!("ext-{i:02}"),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status: BankStatementEntryStatus::PostedSettled,
            booking_date: day,
            amount: Money::new(10_000, CurrencyCode::RUB).unwrap(),
            is_credit: false,
            counterparty_name: format!("Vendor {i:02}"),
            counterparty_inn: "0000000000".into(),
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
    Ok((conn, ctx_a, ctx_b, cid, acc_id, tx_ids))
}

fn proposals_47_3(tx_ids: &[PrefixedUlid]) -> Vec<RowProposalInput> {
    tx_ids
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
        .collect()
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
async fn z144_z145_z147_accept_unchanged_replay_attach_block_and_mid_batch_revoke() -> TestResult {
    let (mut conn, ctx_a, ctx_b, cid, acc_id, tx_ids) = setup_50().await?;
    let day = BusinessDate::parse(DAY)?;
    let period = DateRange::new(day, day)?;
    let props = proposals_47_3(&tx_ids);

    // Take initial review snapshot (47 candidates = 470000, 3 exclusions = 30000).
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap = create_selection_review(
        &mut SqlTx(&tx),
        &ctx_a,
        &CreateSelectionReviewRequest {
            connection_id: cid.clone(),
            account_id: acc_id.clone(),
            period,
            criterion: "unambiguous_rule_suggestion".into(),
            intent_key: "rev_b54b_1".into(),
            proposals: props.clone(),
            created_at_ms: 1_766_300_000_000,
        },
    )
    .await?;
    tx.commit()?;

    // Another session updates article on 1 selected candidate (row 46).
    let mut drifted = props.clone();
    let drifted_tx = drifted[46].tx_id.clone();
    drifted[46].proposed_article = Some("26.01".into());
    drifted[46].row_version = 2;

    // Negative: attaching an excluded row after confirmation MUST fail with 409.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let err_attach = accept_selection_review_with_guard(
        &mut SqlTx(&tx),
        &ctx_a,
        &AcceptSelectionReviewRequest {
            review_id: snap.review_id.clone(),
            expected_snapshot_digest: snap.snapshot_digest.clone(),
            intent_key: "acc_bad_attach".into(),
            selected_tx_ids: Some(vec![tx_ids[47].clone()]),
            current_proposals: drifted.clone(),
            batch_enabled: Some(true),
            decided_at_ms: 1_766_300_001_000,
        },
        |_, _| Ok(()),
    )
    .await
    .expect_err("attaching excluded row must fail");
    assert_eq!(err_attach.status, 409);
    assert_eq!(err_attach.code, "aifina.bank.selection_attach_forbidden");

    // Negative (rollback): disabling bulk action refuses batch without deleting anything.
    let err_disabled = accept_selection_review_with_guard(
        &mut SqlTx(&tx),
        &ctx_a,
        &AcceptSelectionReviewRequest {
            review_id: snap.review_id.clone(),
            expected_snapshot_digest: snap.snapshot_digest.clone(),
            intent_key: "acc_disabled".into(),
            selected_tx_ids: None,
            current_proposals: drifted.clone(),
            batch_enabled: Some(false),
            decided_at_ms: 1_766_300_001_000,
        },
        |_, _| Ok(()),
    )
    .await
    .expect_err("disabled bulk action must refuse");
    assert_eq!(err_disabled.status, 409);
    tx.commit()?;

    // Z144: Accept only unchanged via real bank::storage::command -> 46 accepted (460000), 1 stale (10000), 3 excluded (30000).
    let acc_payload = serde_json::to_string(&json!({
        "reviewId": snap.review_id,
        "expectedSnapshotDigest": snap.snapshot_digest,
        "intentKey": "acc_z144_1",
        "currentProposals": drifted,
        "batchEnabled": true,
        "decidedAtMs": 1_766_300_002_000i64
    }))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let raw_rec = storage::enqueue(
        &mut SqlTx(&tx),
        &ctx_a,
        ACCEPT_REVIEW_COMMAND,
        &acc_payload,
        "acc_z144_1",
        1_766_300_002_000,
    )
    .await?;
    tx.commit()?;
    let rec: SelectionAcceptRecord = serde_json::from_str(&raw_rec)?;
    assert!(!rec.replayed);
    assert_eq!(rec.accepted_count, 46);
    assert_eq!(rec.stale_count, 1);
    assert_eq!(rec.not_started_count, 0);
    assert_eq!(rec.accepted_by_currency["RUB"].outflow_minor, "460000");
    assert_eq!(rec.stale_by_currency["RUB"].outflow_minor, "10000");
    assert_eq!(rec.exclusions_by_currency["RUB"].count, 3);
    assert_eq!(rec.exclusions_by_currency["RUB"].outflow_minor, "30000");
    assert!(rec.items.iter().any(|i| i.tx_id == drifted_tx
        && i.outcome == SelectionRowOutcome::Stale
        && i.current_article.as_deref() == Some("26.01")));
    assert_eq!(side_effects(&conn)?, (0, 0, 0));

    // Z145: Replay returns exact same 46/1 decision without new effects; tampered body -> 409.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let replay_raw = storage::enqueue(
        &mut SqlTx(&tx),
        &ctx_a,
        ACCEPT_REVIEW_COMMAND,
        &acc_payload,
        "acc_z144_1",
        1_766_300_003_000,
    )
    .await?;
    let replay: SelectionAcceptRecord = serde_json::from_str(&replay_raw)?;
    assert!(replay.replayed);
    assert_eq!(replay.accepted_count, 46);
    let mut tampered = drifted.clone();
    tampered[0].proposed_article = Some("91.02".into());
    let err_tamper = storage::enqueue(
        &mut SqlTx(&tx),
        &ctx_a,
        ACCEPT_REVIEW_COMMAND,
        &serde_json::to_string(&json!({
            "reviewId": snap.review_id,
            "expectedSnapshotDigest": snap.snapshot_digest,
            "intentKey": "acc_z144_1",
            "currentProposals": tampered,
            "batchEnabled": true,
            "decidedAtMs": 1_766_300_003_000i64
        }))?,
        "acc_z144_1",
        1_766_300_003_000,
    )
    .await
    .expect_err("tampered payload with same intentKey must fail");
    assert_eq!(err_tamper.status, 409);
    assert_eq!(err_tamper.code, "aifina.idempotency.payload_mismatch");
    tx.commit()?;

    // Z145: Re-review updated row separately and accept it -> 46 + 1 = 47 accepted, 3 excluded open.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap2 = create_selection_review(
        &mut SqlTx(&tx),
        &ctx_a,
        &CreateSelectionReviewRequest {
            connection_id: cid,
            account_id: acc_id,
            period,
            criterion: "single_drifted_row_re_review".into(),
            intent_key: "rev_b54b_2".into(),
            proposals: drifted.clone(),
            created_at_ms: 1_766_300_004_000,
        },
    )
    .await?;
    let rec2 = accept_selection_review_with_guard(
        &mut SqlTx(&tx),
        &ctx_a,
        &AcceptSelectionReviewRequest {
            review_id: snap2.review_id.clone(),
            expected_snapshot_digest: snap2.snapshot_digest.clone(),
            intent_key: "acc_z145_last".into(),
            selected_tx_ids: Some(vec![drifted_tx]),
            current_proposals: drifted.clone(),
            batch_enabled: Some(true),
            decided_at_ms: 1_766_300_005_000,
        },
        |_, _| Ok(()),
    )
    .await?;
    tx.commit()?;
    assert_eq!(rec2.accepted_count, 1);
    assert_eq!(rec2.accepted_by_currency["RUB"].outflow_minor, "10000");
    assert_eq!(rec.accepted_count + rec2.accepted_count, 47);
    assert_eq!(side_effects(&conn)?, (0, 0, 0));

    // Z147: Mid-batch role revocation stops processing after 12 accepted rows; remaining stay not_started.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mid = accept_selection_review_with_guard(
        &mut SqlTx(&tx),
        &ctx_a,
        &AcceptSelectionReviewRequest {
            review_id: snap2.review_id,
            expected_snapshot_digest: snap2.snapshot_digest,
            intent_key: "acc_z147_mid".into(),
            selected_tx_ids: None,
            current_proposals: drifted,
            batch_enabled: Some(true),
            decided_at_ms: 1_766_300_006_000,
        },
        |idx, _| {
            if idx == 12 {
                Err(ProblemDetails::from_code(
                    "aifina.auth.permission_revoked",
                    "Role revoked mid-batch",
                )
                .with_status(403))
            } else {
                Ok(())
            }
        },
    )
    .await?;
    tx.commit()?;
    assert_eq!(mid.accepted_count, 12);
    assert_eq!(mid.not_started_count, 35);
    assert_eq!(
        mid.stopped_reason.as_deref(),
        Some("aifina.auth.permission_revoked")
    );

    // Separate read from a fresh transaction: org B denied (403); org A reads durable status.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let err_xorg = read_accept_status(&mut SqlTx(&tx), &ctx_b, "acc_z147_mid")
        .await
        .expect_err("org B must not read org A decision");
    assert_eq!(err_xorg.status, 403);
    let status_raw = storage::query(
        &mut SqlTx(&tx),
        &ctx_a,
        READ_ACCEPT_QUERY,
        &serde_json::to_string(&json!({"intentKey": "acc_z147_mid"}))?,
    )
    .await?;
    let status: SelectionAcceptRecord = serde_json::from_str(&status_raw)?;
    assert_eq!(status.accepted_count, 12);
    assert_eq!(status.not_started_count, 35);
    tx.commit()?;
    assert_eq!(side_effects(&conn)?, (0, 0, 0));
    Ok(())
}
