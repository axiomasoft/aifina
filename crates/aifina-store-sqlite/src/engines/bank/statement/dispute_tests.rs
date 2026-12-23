use super::{
    DisputeDecision, DisputeKind, DisputeStatus, DisputeUpdate, apply_decision, open_dispute,
    read_dispute,
};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::statement::{Account, merge};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;
const ACC20: &str = "40702810200000000001";
const DAY1: &str = "2026-12-21";

fn setup() -> Result<(Connection, TenantCtx, TenantCtx, PaymentId, PrefixedUlid), Err> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 1)?;
    let tenant = "ten_01J00000000000000000000001";
    let make_ctx = |org: &OrgId, actor_n: u64| -> Result<TenantCtx, Err> {
        Ok(serde_json::from_value(json!({
            "tenantId": tenant,
            "orgId": org,
            "actorId": ActorId::from_parts(1, 0, actor_n),
            "actorKind": "human",
            "sessionId": SessionId::generate(),
            "activeRoleId": "accountant",
            "policyEpoch": 1,
            "staffEpoch": 1,
            "correlationId": CommandReceiptId::generate(),
            "visibleDirectionIds": "*",
            "readSensitive": true
        }))?)
    };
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
        "INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_01J00000000000000000000001')",
        params![org_a.as_str(), cid.as_str(), PrefixedUlid::from_parts("ext", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![org_a.as_str(), acc.as_str(), cid.as_str(), ACC20],
    )?;
    tx.commit()?;
    Ok((conn, make_ctx(&org_a, 1)?, make_ctx(&org_b, 2)?, cid, acc))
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

fn tx_count(conn: &Connection) -> Result<i64, Err> {
    Ok(conn.query_row("SELECT count(*) FROM bnk_statement_tx", [], |r| r.get(0))?)
}

#[tokio::test]
async fn z113_dispute_links_second_occurrence_only_with_bank_evidence() -> TestResult {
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

    // Open dispute for ambiguous partial row -> still only 2 movements in bnk_statement_tx.
    let dispute = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let d = open_dispute(
            &mut SqlTx(&tx),
            &ctx_a,
            &cid,
            &acc_id,
            1,
            DisputeKind::AmbiguousMatch,
            entry("tmp-partial-99", true, 7_000_000)?,
        )
        .await?;
        tx.commit()?;
        d
    };
    assert_eq!(tx_count(&conn)?, 2);

    // Empty evidence cannot confirm the link.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = apply_decision(
            &mut SqlTx(&tx),
            &ctx_a,
            DisputeUpdate {
                dispute_id: dispute.dispute_id.clone(),
                expected_source_version: 1,
                expected_revision: 0,
                decision: DisputeDecision::LinkExisting {
                    target_tx_id: occ2_id.clone(),
                    bank_evidence_ref: "  ".into(),
                },
                reason: "Unproven".into(),
                proposed_article: None,
                proposed_amount_minor: None,
                now_ms: 1000,
                period_closed: false,
                accept_enabled: true,
            },
        )
        .await
        .expect_err("empty evidence must fail");
        assert_eq!(err.status, 422);
    }

    // With bank confirmation referencing second occurrence -> LINKED_EXISTING, still 2 movements.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = apply_decision(
            &mut SqlTx(&tx),
            &ctx_a,
            DisputeUpdate {
                dispute_id: dispute.dispute_id.clone(),
                expected_source_version: 1,
                expected_revision: 0,
                decision: DisputeDecision::LinkExisting {
                    target_tx_id: occ2_id.clone(),
                    bank_evidence_ref: "bank-confirm-occ-2".into(),
                },
                reason: "Bank confirmed replay of second occurrence".into(),
                proposed_article: None,
                proposed_amount_minor: None,
                now_ms: 1100,
                period_closed: false,
                accept_enabled: true,
            },
        )
        .await?;
        tx.commit()?;
        assert_eq!(updated.status, DisputeStatus::LinkedExisting);
        assert_eq!(updated.current_revision, 1);
    }
    assert_eq!(tx_count(&conn)?, 2);
    let tx = conn.transaction()?;
    let reread = read_dispute(&mut SqlTx(&tx), &ctx_a, &dispute.dispute_id, true)
        .await?
        .ok_or("missing dispute")?;
    assert_eq!(reread.revisions.len(), 1);
    assert!(matches!(
        &reread.revisions[0].decision,
        DisputeDecision::LinkExisting { target_tx_id, .. } if target_tx_id == &occ2_id
    ));
    Ok(())
}

#[tokio::test]
async fn z114_amount_conflict_stays_open_and_cross_org_is_hidden() -> TestResult {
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
    let dispute = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let d = open_dispute(
            &mut SqlTx(&tx),
            &ctx_a,
            &cid,
            &acc_id,
            1,
            DisputeKind::AmountConflict,
            entry("r-1", false, 7_000_001)?,
        )
        .await?;
        tx.commit()?;
        d
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = apply_decision(
            &mut SqlTx(&tx),
            &ctx_a,
            DisputeUpdate {
                dispute_id: dispute.dispute_id.clone(),
                expected_source_version: 1,
                expected_revision: 0,
                decision: DisputeDecision::LinkExisting {
                    target_tx_id: r_id,
                    bank_evidence_ref: "ref-r".into(),
                },
                reason: "Attempt to link conflicting amount".into(),
                proposed_article: None,
                proposed_amount_minor: None,
                now_ms: 1200,
                period_closed: false,
                accept_enabled: true,
            },
        )
        .await
        .expect_err("amount conflict must be rejected");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.bank.amount_conflict")
        );
        assert!(
            read_dispute(&mut SqlTx(&tx), &ctx_b, &dispute.dispute_id, true)
                .await?
                .is_none()
        );
    }
    let stored_minor: i64 = conn.query_row(
        "SELECT amount_minor FROM bnk_statement_tx LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(stored_minor, 7_000_000);
    Ok(())
}

#[tokio::test]
async fn z118_concurrent_diff_fact_immutability_closed_period_revocation_and_rollback() -> TestResult
{
    let (mut conn, ctx_a, _, cid, acc_id) = setup()?;
    let dispute = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let d = open_dispute(
            &mut SqlTx(&tx),
            &ctx_a,
            &cid,
            &acc_id,
            1,
            DisputeKind::FieldEditConflict,
            entry("e-1", false, 7_000_000)?,
        )
        .await?;
        tx.commit()?;
        d
    };

    // Session 1 saves article proposal -> revision 1.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rev1 = apply_decision(
            &mut SqlTx(&tx),
            &ctx_a,
            DisputeUpdate {
                dispute_id: dispute.dispute_id.clone(),
                expected_source_version: 1,
                expected_revision: 0,
                decision: DisputeDecision::LeavePending,
                reason: "Session 1 article proposal".into(),
                proposed_article: Some("rent_60.01".into()),
                proposed_amount_minor: None,
                now_ms: 2000,
                period_closed: false,
                accept_enabled: true,
            },
        )
        .await?;
        tx.commit()?;
        assert_eq!(rev1.current_revision, 1);
    }

    // Session 2 races on stale revision 0 -> 409 carrying field-level diff without overwriting rev 1.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = apply_decision(
            &mut SqlTx(&tx),
            &ctx_a,
            DisputeUpdate {
                dispute_id: dispute.dispute_id.clone(),
                expected_source_version: 1,
                expected_revision: 0,
                decision: DisputeDecision::LeavePending,
                reason: "Session 2 competing edit".into(),
                proposed_article: Some("services_26".into()),
                proposed_amount_minor: None,
                now_ms: 2100,
                period_closed: false,
                accept_enabled: true,
            },
        )
        .await
        .expect_err("stale revision must conflict");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.bank.dispute_version_conflict")
        );
        let diff: Value = serde_json::from_str(&err.detail)?;
        assert_eq!(diff["lastProposedArticle"], "rent_60.01");
        assert_eq!(diff["incomingProposedArticle"], "services_26");
        assert_eq!(diff["currentRevision"], 1);

        // Attempt to mutate bank amount through a decision is forbidden.
        let amt_err = apply_decision(
            &mut SqlTx(&tx),
            &ctx_a,
            DisputeUpdate {
                dispute_id: dispute.dispute_id.clone(),
                expected_source_version: 1,
                expected_revision: 1,
                decision: DisputeDecision::LeavePending,
                reason: "Attempted amount edit".into(),
                proposed_article: None,
                proposed_amount_minor: Some(7_000_001),
                now_ms: 2200,
                period_closed: false,
                accept_enabled: true,
            },
        )
        .await
        .expect_err("bank fact mutation must fail");
        assert_eq!(
            (amt_err.status, amt_err.code.as_str()),
            (409, "aifina.bank.fact_immutable")
        );

        // Closed period rejects rewrite.
        let closed_err = apply_decision(
            &mut SqlTx(&tx),
            &ctx_a,
            DisputeUpdate {
                dispute_id: dispute.dispute_id.clone(),
                expected_source_version: 1,
                expected_revision: 1,
                decision: DisputeDecision::LeavePending,
                reason: "Closed period attempt".into(),
                proposed_article: None,
                proposed_amount_minor: None,
                now_ms: 2300,
                period_closed: true,
                accept_enabled: true,
            },
        )
        .await
        .expect_err("closed period must fail");
        assert_eq!(
            (closed_err.status, closed_err.code.as_str()),
            (409, "aifina.ledger.period_closed")
        );

        // Revoked role hides dispute completely.
        let denied = read_dispute(&mut SqlTx(&tx), &ctx_a, &dispute.dispute_id, false)
            .await
            .expect_err("revoked access must fail");
        assert_eq!(denied.status, 403);

        // Rollback blocks new acceptance while keeping revision 1 history readable.
        let rb = apply_decision(
            &mut SqlTx(&tx),
            &ctx_a,
            DisputeUpdate {
                dispute_id: dispute.dispute_id.clone(),
                expected_source_version: 1,
                expected_revision: 1,
                decision: DisputeDecision::ConfirmSeparate {
                    evidence_ref: "doc-1".into(),
                },
                reason: "Post-rollback write".into(),
                proposed_article: None,
                proposed_amount_minor: None,
                now_ms: 2400,
                period_closed: false,
                accept_enabled: false,
            },
        )
        .await
        .expect_err("rollback must block acceptance");
        assert_eq!(
            (rb.status, rb.code.as_str()),
            (409, "aifina.bank.dispute_acceptance_disabled")
        );

        // Restored access reads revision 1 with immutable bank fact untouched.
        let restored = read_dispute(&mut SqlTx(&tx), &ctx_a, &dispute.dispute_id, true)
            .await?
            .ok_or("missing dispute")?;
        assert_eq!(restored.current_revision, 1);
        assert_eq!(restored.bank_fact.amount.minor, 7_000_000);
        assert_eq!(
            restored.revisions[0].proposed_article.as_deref(),
            Some("rent_60.01")
        );
    }
    Ok(())
}
