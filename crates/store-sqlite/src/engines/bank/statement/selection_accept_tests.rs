//! Real SQLite tests for B54b unchanged-row acceptance (Z144, Z145, Z147, rollback).
//! Exercises the real `aifina_tax::command` / `aifina_tax::query` bus and live DB mid-batch revocation.
use super::{
    ACCEPT_REVIEW_COMMAND, READ_ACCEPT_QUERY, SelectionAcceptRecord, SelectionRowOutcome,
    accept_command,
};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::statement::{
    Account, merge,
    selection_review::{CREATE_REVIEW_COMMAND, RowProposalInput, SelectionReviewSnapshot},
};
use futures_util::FutureExt;
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, ProblemDetails, SessionId, TenantCtx,
};
use aifina_ports::{
    BankStatementEntryStatus, DualDbSqlTx, RawBankStatementBatch, RawBankStatementEntry, SqlParam,
    SqlRow,
};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use serde_json::json;
use std::collections::BTreeMap;
use std::future::{Future, ready};
use aifina_tax::ports::{Param, TaxStorePort};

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

/// Test adapter wrapping a real SQLite transaction that freezes `core_organization.write_fence_state`
/// after `revoke_after_checks` per-row authority checks so the production `accept_command` loop
/// observes a real DB revocation mid-batch without any test hook in production code.
struct FenceRevokingTx<'a> {
    inner: &'a Transaction<'a>,
    org_id: String,
    fence_checks: usize,
    revoke_after_checks: usize,
    revoked: bool,
}

fn sync_poll<T>(fut: impl Future<Output = T>) -> T {
    fut.now_or_never().expect("sqlite tx future must be ready")
}

impl DualDbSqlTx for FenceRevokingTx<'_> {
    fn lock_entity(
        &mut self,
        org_id: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(sync_poll(SqlTx(self.inner).lock_entity(org_id, key)))
    }

    fn query_rows(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        ready(sync_poll(SqlTx(self.inner).query_rows(sql, args)))
    }

    fn execute(
        &mut self,
        sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        ready(sync_poll(SqlTx(self.inner).execute(sql, args)))
    }

    fn verify_org(
        &mut self,
        ctx: &TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(sync_poll(SqlTx(self.inner).verify_org(ctx)))
    }
}

impl TaxStorePort for FenceRevokingTx<'_> {
    const PERIOD_INPUTS: &'static str = <SqlTx<'_> as TaxStorePort>::PERIOD_INPUTS;

    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<Vec<BTreeMap<String, String>>, ProblemDetails>> + Send {
        if sql.contains("write_fence_state") {
            self.fence_checks += 1;
            // 1 initial load_org_fence + `revoke_after_checks` per-row checks -> freeze before next row.
            if !self.revoked && self.fence_checks == self.revoke_after_checks + 2 {
                if let Err(e) = self.inner.execute(
                    "UPDATE core_organization SET write_fence_state='DRAINING_FREEZE' WHERE id=?1",
                    params![self.org_id],
                ) {
                    return ready(Err(
                        ProblemDetails::from_code("test.sql", e.to_string()).with_status(500)
                    ));
                }
                self.revoked = true;
            }
        }
        ready(sync_poll(SqlTx(self.inner).rows(sql, args)))
    }

    fn module(
        &mut self,
        org: &str,
        pack: &str,
    ) -> impl Future<Output = Result<Vec<u8>, ProblemDetails>> + Send {
        ready(sync_poll(SqlTx(self.inner).module(org, pack)))
    }

    fn lock(
        &mut self,
        org: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(sync_poll(SqlTx(self.inner).lock(org, key)))
    }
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
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    aifina_tax::migrate(&tx).map_err(|e| format!("aifina_tax::migrate: {e}"))?;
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

    let ctx_a = make_ctx(&org_a, "primary_accountant", 1, 7)?;
    let ctx_b = make_ctx(&org_b, "primary_accountant", 2, 7)?;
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
async fn z144_z145_z147_accept_via_tax_bus_and_live_mid_batch_fence_revoke() -> TestResult {
    let (mut conn, ctx_a, ctx_b, cid, acc_id, tx_ids) = setup_50().await?;
    let org_a = ctx_a.org_id.clone();
    let day = BusinessDate::parse(DAY)?;
    let period = DateRange::new(day, day)?;
    let props = proposals_47_3(&tx_ids);

    // Take initial review snapshot through real aifina_tax::command (B54a).
    let fresh_a = || make_ctx(&org_a, "primary_accountant", 1, 7);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap_raw = aifina_tax::command(
        &tx,
        &fresh_a()?,
        CREATE_REVIEW_COMMAND,
        &json!({
            "connectionId": cid,
            "accountId": acc_id,
            "period": period,
            "criterion": "unambiguous_rule_suggestion",
            "intentKey": "rev_b54b_1",
            "proposals": props,
            "createdAtMs": 1_766_300_000_000i64
        }),
        "idem-rev-b54b-1",
        1_766_300_000_000,
    )?;
    tx.commit()?;
    let snap: SelectionReviewSnapshot = serde_json::from_str(&snap_raw)?;

    // Another session updates article on 1 selected candidate (row 46).
    let mut drifted = props.clone();
    let drifted_tx = drifted[46].tx_id.clone();
    drifted[46].proposed_article = Some("26.01".into());
    drifted[46].row_version = 2;

    // B54B-01: unauthorized role (cfo lacks bank.statement.import_match) rejected via aifina_tax::command.
    let ctx_cfo = make_ctx(&org_a, "cfo", 3, 7)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let err_cfo = aifina_tax::command(
        &tx,
        &ctx_cfo,
        ACCEPT_REVIEW_COMMAND,
        &json!({
            "reviewId": snap.review_id,
            "expectedSnapshotDigest": snap.snapshot_digest,
            "intentKey": "acc_cfo_denied",
            "currentProposals": drifted,
            "batchEnabled": true,
            "decidedAtMs": 1_766_300_001_000i64
        }),
        "idem-acc-cfo",
        1_766_300_001_000,
    )
    .expect_err("cfo lacks bank.statement.import_match");
    assert_eq!(err_cfo.status, 403);

    // Negative: attaching an excluded row after confirmation MUST fail with 409 via aifina_tax::command.
    let err_attach = aifina_tax::command(
        &tx,
        &fresh_a()?,
        ACCEPT_REVIEW_COMMAND,
        &json!({
            "reviewId": snap.review_id,
            "expectedSnapshotDigest": snap.snapshot_digest,
            "intentKey": "acc_bad_attach",
            "selectedTxIds": [tx_ids[47]],
            "currentProposals": drifted,
            "batchEnabled": true,
            "decidedAtMs": 1_766_300_001_000i64
        }),
        "idem-acc-attach",
        1_766_300_001_000,
    )
    .expect_err("attaching excluded row must fail");
    assert_eq!(err_attach.status, 409);
    assert_eq!(err_attach.code, "aifina.bank.selection_attach_forbidden");

    // Negative (rollback): disabling bulk action refuses batch without deleting anything.
    let err_disabled = aifina_tax::command(
        &tx,
        &fresh_a()?,
        ACCEPT_REVIEW_COMMAND,
        &json!({
            "reviewId": snap.review_id,
            "expectedSnapshotDigest": snap.snapshot_digest,
            "intentKey": "acc_disabled",
            "currentProposals": drifted,
            "batchEnabled": false,
            "decidedAtMs": 1_766_300_001_000i64
        }),
        "idem-acc-disabled",
        1_766_300_001_000,
    )
    .expect_err("disabled bulk action must refuse");
    assert_eq!(err_disabled.status, 409);
    tx.commit()?;

    // Z144: Accept only unchanged via real aifina_tax::command -> 46 accepted (460000), 1 stale (10000), 3 excluded (30000).
    let acc_payload = json!({
        "reviewId": snap.review_id,
        "expectedSnapshotDigest": snap.snapshot_digest,
        "intentKey": "acc_z144_1",
        "currentProposals": drifted,
        "batchEnabled": true,
        "decidedAtMs": 1_766_300_002_000i64
    });
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let raw_rec = aifina_tax::command(
        &tx,
        &fresh_a()?,
        ACCEPT_REVIEW_COMMAND,
        &acc_payload,
        "idem-acc-z144-1",
        1_766_300_002_000,
    )?;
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

    // Z145: Replay via aifina_tax::command returns same 46/1 without new effects; tampered body -> 409.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let replay_raw = aifina_tax::command(
        &tx,
        &fresh_a()?,
        ACCEPT_REVIEW_COMMAND,
        &acc_payload,
        "idem-acc-z144-1-replay",
        1_766_300_003_000,
    )?;
    let replay: SelectionAcceptRecord = serde_json::from_str(&replay_raw)?;
    assert!(replay.replayed);
    assert_eq!(replay.accepted_count, 46);
    let mut tampered = drifted.clone();
    tampered[0].proposed_article = Some("91.02".into());
    let err_tamper = aifina_tax::command(
        &tx,
        &fresh_a()?,
        ACCEPT_REVIEW_COMMAND,
        &json!({
            "reviewId": snap.review_id,
            "expectedSnapshotDigest": snap.snapshot_digest,
            "intentKey": "acc_z144_1",
            "currentProposals": tampered,
            "batchEnabled": true,
            "decidedAtMs": 1_766_300_003_000i64
        }),
        "idem-acc-z144-1-tamper",
        1_766_300_003_000,
    )
    .expect_err("tampered payload with same intentKey must fail");
    assert_eq!(err_tamper.status, 409);
    assert_eq!(err_tamper.code, "aifina.idempotency.payload_mismatch");
    tx.commit()?;

    // Z145: Re-review updated row separately and accept via standalone_owner on aifina_tax::command.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let snap2_raw = aifina_tax::command(
        &tx,
        &make_ctx(&org_a, "standalone_owner", 1, 7)?,
        CREATE_REVIEW_COMMAND,
        &json!({
            "connectionId": cid,
            "accountId": acc_id,
            "period": period,
            "criterion": "single_drifted_row_re_review",
            "intentKey": "rev_b54b_2",
            "proposals": drifted,
            "createdAtMs": 1_766_300_004_000i64
        }),
        "idem-rev-b54b-2",
        1_766_300_004_000,
    )?;
    let snap2: SelectionReviewSnapshot = serde_json::from_str(&snap2_raw)?;
    let rec2_raw = aifina_tax::command(
        &tx,
        &make_ctx(&org_a, "standalone_owner", 1, 7)?,
        ACCEPT_REVIEW_COMMAND,
        &json!({
            "reviewId": snap2.review_id,
            "expectedSnapshotDigest": snap2.snapshot_digest,
            "intentKey": "acc_z145_last",
            "selectedTxIds": [drifted_tx],
            "currentProposals": drifted,
            "batchEnabled": true,
            "decidedAtMs": 1_766_300_005_000i64
        }),
        "idem-acc-z145-last",
        1_766_300_005_000,
    )?;
    tx.commit()?;
    let rec2: SelectionAcceptRecord = serde_json::from_str(&rec2_raw)?;
    assert_eq!(rec2.accepted_count, 1);
    assert_eq!(rec2.accepted_by_currency["RUB"].outflow_minor, "10000");
    assert_eq!(rec.accepted_count + rec2.accepted_count, 47);
    assert_eq!(side_effects(&conn)?, (0, 0, 0));

    // Z147 (B54B-02): Real live DB write_fence_state revocation mid-batch inside production `accept_command`.
    let mid_raw_req = serde_json::to_string(&json!({
        "reviewId": snap2.review_id,
        "expectedSnapshotDigest": snap2.snapshot_digest,
        "intentKey": "acc_z147_mid",
        "currentProposals": drifted,
        "batchEnabled": true,
        "decidedAtMs": 1_766_300_006_000i64
    }))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut revoking_tx = FenceRevokingTx {
        inner: &tx,
        org_id: org_a.as_str().to_owned(),
        fence_checks: 0,
        revoke_after_checks: 12,
        revoked: false,
    };
    let mid_raw = accept_command(&mut revoking_tx, &ctx_a, &mid_raw_req).await?;
    assert!(
        revoking_tx.revoked,
        "mid-batch write_fence_state mutation must have fired"
    );
    tx.commit()?;
    let mid: SelectionAcceptRecord = serde_json::from_str(&mid_raw)?;
    assert_eq!(mid.accepted_count, 12);
    assert_eq!(mid.not_started_count, 35);
    assert_eq!(
        mid.stopped_reason.as_deref(),
        Some("aifina.auth.permission_revoked")
    );

    // Restore org fence to ACTIVE so subsequent reads test role/org authorization cleanly.
    conn.execute(
        "UPDATE core_organization SET write_fence_state='ACTIVE' WHERE id=?1",
        params![org_a.as_str()],
    )?;

    // Z147 (B54B-01): Fresh reads through real aifina_tax::query:
    // org B denied (403); p7 -> p8 revoked role (hr_payroll) denied (403); re-admitted primary_accountant reads 12/35.
    let err_xorg = aifina_tax::query(
        &conn,
        &ctx_b,
        READ_ACCEPT_QUERY,
        &json!({"intentKey": "acc_z147_mid"}),
        1_766_300_007_000,
    )
    .expect_err("org B must not read org A decision");
    assert_eq!(err_xorg.status, 403);

    let ctx_revoked_p8 = make_ctx(&org_a, "hr_payroll", 1, 8)?;
    let err_p8 = aifina_tax::query(
        &conn,
        &ctx_revoked_p8,
        READ_ACCEPT_QUERY,
        &json!({"intentKey": "acc_z147_mid"}),
        1_766_300_007_500,
    )
    .expect_err("revoked role on p8 must be denied");
    assert_eq!(err_p8.status, 403);

    let ctx_restored_p8 = make_ctx(&org_a, "primary_accountant", 1, 8)?;
    let status_val = aifina_tax::query(
        &conn,
        &ctx_restored_p8,
        READ_ACCEPT_QUERY,
        &json!({"intentKey": "acc_z147_mid"}),
        1_766_300_008_000,
    )?
    .data;
    let status: SelectionAcceptRecord = serde_json::from_value(status_val)?;
    assert_eq!(status.accepted_count, 12);
    assert_eq!(status.not_started_count, 35);
    assert_eq!(side_effects(&conn)?, (0, 0, 0));
    Ok(())
}
