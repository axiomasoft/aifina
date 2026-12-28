use super::{
    DECIDE_COMMAND, DisputeDecision, DisputeKind, DisputeRecord, DisputeStatus, OPEN_COMMAND,
    READ_QUERY,
};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::{
    statement::{Account, intent, merge},
    storage::{DISPUTE_ACCEPT_ENABLED, enqueue, query, transition},
};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, SessionId, TenantCtx, WireMoney,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use aifina_treasury::{
    adapters::bank::{command_ability, query_ability},
    statement_import::REQUEST_SYNC_COMMAND,
    sync_worker::{Progress, Reply, Transition},
};

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;
const ACC20: &str = "40702810200000000001";
const DAY1: &str = "2026-12-21";

fn make_ctx(org: &OrgId, actor_n: u64, role: &str) -> Result<TenantCtx, Err> {
    Ok(serde_json::from_value(json!({
        "tenantId": "ten_01J00000000000000000000001",
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, actor_n),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": role,
        "policyEpoch": 1,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?)
}

fn setup() -> Result<(Connection, TenantCtx, TenantCtx, PaymentId, PrefixedUlid), Err> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 1)?;
    let tenant = "ten_01J00000000000000000000001";
    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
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
        "INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref,token_generation,fencing_token_seq) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_01J00000000000000000000001',2,5)",
        params![org_a.as_str(), cid.as_str(), PrefixedUlid::from_parts("ext", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![org_a.as_str(), acc.as_str(), cid.as_str(), ACC20],
    )?;
    tx.commit()?;
    Ok((
        conn,
        make_ctx(&org_a, 1, "chief_accountant")?,
        make_ctx(&org_b, 2, "chief_accountant")?,
        cid,
        acc,
    ))
}

fn entry(ext: &str, mutable: bool, minor: i64) -> Result<RawBankStatementEntry, Err> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: mutable,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: BusinessDate::parse(DAY1)?,
        amount: Money::new(minor, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Counterparty".into(),
        counterparty_inn: "7707083893".into(),
        purpose: "Payment".into(),
        occurrence_seq: 0,
    })
}

/// Seed a real staged review-mode worker reply so disputes bind to server-stored facts (DSP-02).
async fn stage_source(
    conn: &mut Connection,
    ctx: &TenantCtx,
    cid: &PaymentId,
    intent_key: &str,
    now_ms: i64,
    entries: Vec<RawBankStatementEntry>,
) -> TestResult {
    let d1 = BusinessDate::parse(DAY1)?;
    let period = DateRange::new(d1, d1)?;
    let body = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": period,
        "contractVersion": "2"
    })
    .to_string();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    enqueue(
        &mut SqlTx(&tx),
        ctx,
        REQUEST_SYNC_COMMAND,
        &body,
        intent_key,
        now_ms,
    )
    .await?;
    let claimed = transition(
        &mut SqlTx(&tx),
        ctx,
        Transition::Claim(intent_key.to_owned()),
        now_ms,
    )
    .await?;
    let work = match claimed {
        Progress::Ready(w) => w,
        _ => return Err("expected Ready reservation".into()),
    };
    let batch = RawBankStatementBatch {
        account20: ACC20.into(),
        period,
        entries,
    };
    let res = transition(
        &mut SqlTx(&tx),
        ctx,
        Transition::Complete(work, Reply::Statement(Box::new(batch))),
        now_ms + 50,
    )
    .await?;
    assert!(matches!(res, Progress::Applied));
    tx.commit()?;
    Ok(())
}

fn tx_count(conn: &Connection) -> Result<i64, Err> {
    Ok(conn.query_row("SELECT count(*) FROM bnk_statement_tx", [], |r| r.get(0))?)
}

#[test]
fn dsp01_dispute_commands_and_query_registered_in_bank_permissions() {
    assert_eq!(
        command_ability(OPEN_COMMAND),
        Some("bank.statement.import_match")
    );
    assert_eq!(command_ability(DECIDE_COMMAND), Some("bank.statement.post"));
    assert_eq!(query_ability(READ_QUERY), Some("bank.statement.read"));
}

#[tokio::test]
async fn z113_dispute_binds_to_verified_source_line_and_links_second_occurrence() -> TestResult {
    let (mut conn, ctx_a, _, cid, acc_id) = setup()?;
    let d1 = BusinessDate::parse(DAY1)?;
    let account = Account {
        id: acc_id.clone(),
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    let batch = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d1, d1)?,
        entries: vec![
            entry("tmp-1", true, 7_000_000)?,
            entry("tmp-2", true, 7_000_000)?,
        ],
    };
    let occ2_id: PrefixedUlid = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        merge(
            &mut SqlTx(&tx),
            &ctx_a,
            &account,
            &batch,
            BTreeMap::new(),
            None,
            false,
        )
        .await?;
        let id: String = tx.query_row(
            "SELECT id FROM bnk_statement_tx ORDER BY occurrence_seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        tx.commit()?;
        id.parse()?
    };
    assert_eq!(tx_count(&conn)?, 2);

    // Stage the ambiguous partial row in bnk_sync_job so the server loads it verbatim.
    stage_source(
        &mut conn,
        &ctx_a,
        &cid,
        "src-z113",
        1000,
        vec![entry("tmp-partial-99", true, 7_000_000)?],
    )
    .await?;

    // Wrong source version or unknown line index rejected before writing.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let bad_ver = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            OPEN_COMMAND,
            &json!({
                "sourceIntentKey": "src-z113",
                "accountId": acc_id,
                "lineIndex": 0,
                "expectedSourceVersion": 99,
                "kind": DisputeKind::AmbiguousMatch,
            })
            .to_string(),
            "dsp-bad-ver",
            1100,
        )
        .await
        .expect_err("wrong source version must fail");
        assert_eq!(bad_ver.status, 409);

        let bad_idx = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            OPEN_COMMAND,
            &json!({
                "sourceIntentKey": "src-z113",
                "accountId": acc_id,
                "lineIndex": 5,
                "expectedSourceVersion": 1,
                "kind": DisputeKind::AmbiguousMatch,
            })
            .to_string(),
            "dsp-bad-idx",
            1100,
        )
        .await
        .expect_err("out-of-range line index must fail");
        assert_eq!(bad_idx.status, 404);
    }

    // Open dispute via live storage router -> binds to verified server line 0 (zero new movements).
    let dispute: DisputeRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            OPEN_COMMAND,
            &json!({
                "sourceIntentKey": "src-z113",
                "accountId": acc_id,
                "lineIndex": 0,
                "expectedSourceVersion": 1,
                "kind": DisputeKind::AmbiguousMatch,
            })
            .to_string(),
            "dsp-open-z113",
            1100,
        )
        .await?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(dispute.source_intent_key, "src-z113");
    assert_eq!(dispute.source_line_index, 0);
    assert_eq!(dispute.bank_fact.external_entry_id, "tmp-partial-99");
    assert_eq!(tx_count(&conn)?, 2);

    // Link existing second occurrence with bank confirmation via live storage router.
    let updated: DisputeRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            DECIDE_COMMAND,
            &json!({
                "disputeId": dispute.dispute_id,
                "expectedSourceVersion": 1,
                "expectedRevision": 0,
                "decision": DisputeDecision::LinkExisting {
                    target_tx_id: occ2_id.clone(),
                    bank_evidence_ref: "bank-confirm-occ-2".into(),
                },
                "reason": "Bank confirmed replay of second occurrence",
            })
            .to_string(),
            "dsp-decide-z113",
            1200,
        )
        .await?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(updated.status, DisputeStatus::LinkedExisting);
    assert_eq!(updated.current_revision, 1);
    assert_eq!(tx_count(&conn)?, 2);

    // Read back and trace back to the original staged source entry.
    let tx = conn.transaction()?;
    let reread: DisputeRecord = serde_json::from_str(
        &query(
            &mut SqlTx(&tx),
            &ctx_a,
            READ_QUERY,
            &json!({ "disputeId": dispute.dispute_id }).to_string(),
        )
        .await?,
    )?;
    assert_eq!(reread.source_intent_key, "src-z113");
    assert_eq!(reread.source_line_index, 0);
    assert!(matches!(
        &reread.revisions[0].decision,
        DisputeDecision::LinkExisting { target_tx_id, .. } if target_tx_id == &occ2_id
    ));
    let _ = intent::PARSED_AWAITING_REVIEW;
    Ok(())
}

#[tokio::test]
async fn z114_amount_conflict_uses_string_money_and_isolates_orgs() -> TestResult {
    let (mut conn, ctx_a, ctx_b, cid, acc_id) = setup()?;
    let d1 = BusinessDate::parse(DAY1)?;
    let account = Account {
        id: acc_id.clone(),
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    let batch = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d1, d1)?,
        entries: vec![entry("r-1", false, 7_000_000)?],
    };
    let r_id: PrefixedUlid = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        merge(
            &mut SqlTx(&tx),
            &ctx_a,
            &account,
            &batch,
            BTreeMap::new(),
            None,
            false,
        )
        .await?;
        let id: String =
            tx.query_row("SELECT id FROM bnk_statement_tx LIMIT 1", [], |r| r.get(0))?;
        tx.commit()?;
        id.parse()?
    };
    stage_source(
        &mut conn,
        &ctx_a,
        &cid,
        "src-z114",
        2000,
        vec![entry("r-1", false, 7_000_001)?],
    )
    .await?;
    let dispute: DisputeRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            OPEN_COMMAND,
            &json!({
                "sourceIntentKey": "src-z114",
                "accountId": acc_id,
                "lineIndex": 0,
                "expectedSourceVersion": 1,
                "kind": DisputeKind::AmountConflict,
            })
            .to_string(),
            "dsp-open-z114",
            2100,
        )
        .await?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            DECIDE_COMMAND,
            &json!({
                "disputeId": dispute.dispute_id,
                "expectedSourceVersion": 1,
                "expectedRevision": 0,
                "decision": DisputeDecision::LinkExisting {
                    target_tx_id: r_id,
                    bank_evidence_ref: "ref-r".into(),
                },
                "reason": "Attempt to link conflicting amount",
            })
            .to_string(),
            "dsp-link-bad",
            2200,
        )
        .await
        .expect_err("amount conflict must fail");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.bank.amount_conflict")
        );
        // DSP-03: money inside conflict detail MUST be decimal-string WireMoney objects.
        let detail: Value = serde_json::from_str(&err.detail)?;
        assert_eq!(detail["targetAmount"]["minor"], "7000000");
        assert_eq!(detail["targetAmount"]["currency"], "RUB");
        assert_eq!(detail["disputeAmount"]["minor"], "7000001");
        assert_eq!(detail["disputeAmount"]["currency"], "RUB");

        // Cross-org read returns "null".
        let cross = query(
            &mut SqlTx(&tx),
            &ctx_b,
            READ_QUERY,
            &json!({ "disputeId": dispute.dispute_id }).to_string(),
        )
        .await?;
        assert_eq!(cross, "null");
    }
    Ok(())
}

#[tokio::test]
async fn z118_combined_diff_wire_money_boundary_rbac_closed_period_and_rollback() -> TestResult {
    let (mut conn, ctx_a, _, cid, acc_id) = setup()?;
    let org_a = ctx_a.org_id.clone();
    stage_source(
        &mut conn,
        &ctx_a,
        &cid,
        "src-z118",
        3000,
        vec![entry("e-1", false, 7_000_000)?],
    )
    .await?;
    let dispute: DisputeRecord = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            OPEN_COMMAND,
            &json!({
                "sourceIntentKey": "src-z118",
                "accountId": acc_id,
                "lineIndex": 0,
                "expectedSourceVersion": 1,
                "kind": DisputeKind::FieldEditConflict,
            })
            .to_string(),
            "dsp-open-z118",
            3100,
        )
        .await?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };

    // Session 1 saves article proposal -> revision 1.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            DECIDE_COMMAND,
            &json!({
                "disputeId": dispute.dispute_id,
                "expectedSourceVersion": 1,
                "expectedRevision": 0,
                "decision": DisputeDecision::LeavePending,
                "reason": "Session 1 article proposal",
                "proposedArticle": "rent_60.01",
            })
            .to_string(),
            "dsp-rev1",
            3200,
        )
        .await?;
        let rev1: DisputeRecord = serde_json::from_str(&raw)?;
        assert_eq!(rev1.current_revision, 1);
        tx.commit()?;
    }

    // DSP-04 + DSP-03: Single combined request from device 2 (stale rev 0 + changed article +
    // JS-unsafe amount 9007199254740993 = 2^53 + 1 as decimal string WireMoney) returns unified diff!
    let unsafe_wire = WireMoney::new(9_007_199_254_740_993_i64, CurrencyCode::RUB);
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            DECIDE_COMMAND,
            &json!({
                "disputeId": dispute.dispute_id,
                "expectedSourceVersion": 1,
                "expectedRevision": 0,
                "decision": DisputeDecision::LeavePending,
                "reason": "Session 2 combined edit",
                "proposedArticle": "services_26",
                "proposedAmount": unsafe_wire,
            })
            .to_string(),
            "dsp-rev2-stale",
            3300,
        )
        .await
        .expect_err("combined stale edit must return field diff");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.bank.dispute_version_conflict")
        );
        let diff: Value = serde_json::from_str(&err.detail)?;
        assert_eq!(diff["lastProposedArticle"], "rent_60.01");
        assert_eq!(diff["incomingProposedArticle"], "services_26");
        assert_eq!(diff["bankAmount"]["minor"], "7000000");
        assert_eq!(diff["proposedAmount"]["minor"], "9007199254740993");
        assert_eq!(diff["amountChanged"], true);
        assert_eq!(diff["factImmutable"], true);
        assert_eq!(diff["currentRevision"], 1);
        // Round-trip WireMoney check: exact precision beyond JS MAX_SAFE_INTEGER.
        let rt: WireMoney = serde_json::from_value(diff["proposedAmount"].clone())?;
        assert_eq!(rt.minor, 9_007_199_254_740_993_i64);

        // Current revision attempting amount change still returns fact_immutable with WireMoney.
        let imm = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            DECIDE_COMMAND,
            &json!({
                "disputeId": dispute.dispute_id,
                "expectedSourceVersion": 1,
                "expectedRevision": 1,
                "decision": DisputeDecision::LeavePending,
                "reason": "Direct bank amount edit",
                "proposedAmount": WireMoney::new(7_000_001, CurrencyCode::RUB),
            })
            .to_string(),
            "dsp-imm",
            3350,
        )
        .await
        .expect_err("current-rev amount mutation must fail");
        assert_eq!(
            (imm.status, imm.code.as_str()),
            (409, "aifina.bank.fact_immutable")
        );
        let imm_json: Value = serde_json::from_str(&imm.detail)?;
        assert_eq!(imm_json["bankValue"]["minor"], "7000000");
        assert_eq!(imm_json["proposedValue"]["minor"], "7000001");
    }

    // DSP-01: Revoked role (`warehouse_marketplace`) denied on BOTH read and write via real RBAC.
    let revoked_ctx = make_ctx(&org_a, 1, "warehouse_marketplace")?;
    {
        let tx = conn.transaction()?;
        let denied_read = query(
            &mut SqlTx(&tx),
            &revoked_ctx,
            READ_QUERY,
            &json!({ "disputeId": dispute.dispute_id }).to_string(),
        )
        .await
        .expect_err("revoked role must be denied on read");
        assert_eq!(denied_read.status, 403);
        let denied_write = enqueue(
            &mut SqlTx(&tx),
            &revoked_ctx,
            DECIDE_COMMAND,
            &json!({
                "disputeId": dispute.dispute_id,
                "expectedSourceVersion": 1,
                "expectedRevision": 1,
                "decision": DisputeDecision::LeavePending,
                "reason": "Revoked write",
            })
            .to_string(),
            "dsp-revoked-w",
            3400,
        )
        .await
        .expect_err("revoked role must be denied on write");
        assert_eq!(denied_write.status, 403);
    }

    // DSP-01: Closed period enforced from real `fin_period_lock` table (not client boolean!).
    conn.execute(
        "INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
         VALUES(?1,'RSBU','2026-12','HARD_CLOSED',1,'cfo',3450)",
        params![org_a.as_str()],
    )?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let closed = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            DECIDE_COMMAND,
            &json!({
                "disputeId": dispute.dispute_id,
                "expectedSourceVersion": 1,
                "expectedRevision": 1,
                "decision": DisputeDecision::LeavePending,
                "reason": "Closed period write",
            })
            .to_string(),
            "dsp-closed",
            3500,
        )
        .await
        .expect_err("hard-closed period in fin_period_lock must reject");
        assert_eq!(
            (closed.status, closed.code.as_str()),
            (409, "aifina.ledger.period_closed")
        );
    }

    // DSP-01: Rollback gate on live router halts acceptance while keeping history readable.
    DISPUTE_ACCEPT_ENABLED
        .scope(false, async {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let halted = enqueue(
                &mut SqlTx(&tx),
                &ctx_a,
                DECIDE_COMMAND,
                &json!({
                    "disputeId": dispute.dispute_id,
                    "expectedSourceVersion": 1,
                    "expectedRevision": 1,
                    "decision": DisputeDecision::ConfirmSeparate {
                        evidence_ref: "doc-1".into(),
                    },
                    "reason": "Post-rollback write",
                })
                .to_string(),
                "dsp-rollback",
                3600,
            )
            .await
            .expect_err("rollback gate must halt writes");
            assert_eq!(
                (halted.status, halted.code.as_str()),
                (409, "aifina.bank.dispute_acceptance_disabled")
            );
            let hist: DisputeRecord = serde_json::from_str(
                &query(
                    &mut SqlTx(&tx),
                    &ctx_a,
                    READ_QUERY,
                    &json!({ "disputeId": dispute.dispute_id }).to_string(),
                )
                .await?,
            )?;
            assert_eq!(hist.current_revision, 1);
            assert_eq!(
                hist.revisions[0].proposed_article.as_deref(),
                Some("rent_60.01")
            );
            Ok::<(), Err>(())
        })
        .await?;
    Ok(())
}
