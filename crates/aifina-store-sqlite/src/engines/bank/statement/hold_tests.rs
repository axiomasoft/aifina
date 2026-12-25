use super::{PARSED_AWAITING_REVIEW, REVIEW_ONLY_MODE};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::{
    statement::{Account, merge},
    storage::{enqueue, query, transition},
};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, SessionId, TenantCtx,
};
use aifina_ports::{
    BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry, bank::SettledRail,
};
use aifina_treasury::{
    statement_import::{LOOKUP_BY_INTENT_QUERY, REQUEST_SYNC_COMMAND},
    sync_worker::{Progress, Reply, Transition},
};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;
const ACC20: &str = "40702810200000000001";
const DAY1: &str = "2026-12-21";
const DAY2: &str = "2026-12-22";

fn setup() -> Result<(Connection, TenantCtx, PaymentId, PrefixedUlid), Err> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let org = OrgId::from_parts(1, 0, 1);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 1)?;
    let tenant = "ten_01J00000000000000000000001";
    let ctx: TenantCtx = serde_json::from_value(json!({
        "tenantId": tenant,
        "orgId": org,
        "actorId": ActorId::generate(),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": "standalone_owner",
        "policyEpoch": 1,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?;
    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    tx.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![org.as_str(), tenant],
    )?;
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref,token_generation,fencing_token_seq) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_01J00000000000000000000001',2,5)",
        params![org.as_str(), cid.as_str(), PrefixedUlid::from_parts("ext", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![org.as_str(), acc.as_str(), cid.as_str(), ACC20],
    )?;
    tx.commit()?;
    Ok((conn, ctx, cid, acc))
}

fn counts(conn: &Connection) -> Result<(i64, i64, i64, i64), Err> {
    Ok(conn.query_row(
        "SELECT (SELECT count(*) FROM bnk_sync_job WHERE request_key NOT LIKE 'tx_src:%'),
                (SELECT count(*) FROM bnk_statement_import),
                (SELECT count(*) FROM bnk_statement_tx),
                (SELECT count(*) FROM bnk_daily_balance)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?)
}

fn make_entry(
    ext: &str,
    mutable: bool,
    sbp: &str,
    day: BusinessDate,
    purpose: &str,
) -> Result<RawBankStatementEntry, Err> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: mutable,
        rrn: None,
        sbp_trx_id: Some(sbp.into()),
        settled_rail: Some(SettledRail::Sbp),
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: day,
        amount: Money::new(7_000_000, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Counterparty".into(),
        counterparty_inn: "7707083893".into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    })
}

#[tokio::test]
async fn z111_review_worker_holds_reply_atomically_with_zero_movements() -> TestResult {
    let (mut conn, ctx, cid, _) = setup()?;
    let d1 = BusinessDate::parse(DAY1)?;
    let body = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY1 },
        "contractVersion": "2"
    })
    .to_string();
    let work = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        enqueue(
            &mut SqlTx(&tx),
            &ctx,
            REQUEST_SYNC_COMMAND,
            &body,
            "hold-intent-1",
            1000,
        )
        .await?;
        let claimed = transition(
            &mut SqlTx(&tx),
            &ctx,
            Transition::Claim("hold-intent-1".into()),
            1000,
        )
        .await?;
        tx.commit()?;
        match claimed {
            Progress::Ready(w) => w,
            _ => return Err("expected Ready reservation".into()),
        }
    };
    let batch = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d1, d1)?,
        entries: vec![
            make_entry("r-1", false, "sbp-r", d1, "Rent")?,
            make_entry("u-1", false, "sbp-u", d1, "Service")?,
        ],
    };

    // 1. Stale worker generation is ignored without writing anything.
    let mut stale = work.clone();
    stale.lease.expected_generation = 1;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let res = transition(
            &mut SqlTx(&tx),
            &ctx,
            Transition::Complete(stale, Reply::Statement(Box::new(batch.clone()))),
            1100,
        )
        .await?;
        assert!(matches!(res, Progress::Idle));
        tx.commit()?;
    }

    // 2. Crash simulation between state='DONE' and saving staged payload rolls back completely.
    conn.execute_batch(
        "CREATE TRIGGER crash_on_stage_save BEFORE UPDATE OF request_jcs ON bnk_sync_job
         BEGIN SELECT RAISE(ABORT, 'simulated crash'); END;",
    )?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = match transition(
            &mut SqlTx(&tx),
            &ctx,
            Transition::Complete(work.clone(), Reply::Statement(Box::new(batch.clone()))),
            1200,
        )
        .await
        {
            Err(e) => e,
            Ok(_) => return Err("simulated crash must abort transaction".into()),
        };
        assert!(!err.detail.is_empty());
    }
    let state_after_crash: String =
        conn.query_row("SELECT state FROM bnk_sync_job", [], |r| r.get(0))?;
    assert_eq!(state_after_crash, "DISPATCHING");
    assert_eq!(counts(&conn)?, (1, 0, 0, 0));

    // 3. Remove fault trigger; valid worker reply commits staged preview with ZERO movements.
    conn.execute_batch("DROP TRIGGER crash_on_stage_save;")?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let res = transition(
            &mut SqlTx(&tx),
            &ctx,
            Transition::Complete(work.clone(), Reply::Statement(Box::new(batch.clone()))),
            1300,
        )
        .await?;
        assert!(matches!(res, Progress::Applied));
        tx.commit()?;
    }
    assert_eq!(counts(&conn)?, (1, 0, 0, 0));

    // 4. Clean session reads back held preview awaiting comparison (not a movement) WITH full raw batch.
    {
        let tx = conn.transaction()?;
        let found: Value = serde_json::from_str(
            &query(
                &mut SqlTx(&tx),
                &ctx,
                LOOKUP_BY_INTENT_QUERY,
                &json!({ "intentKey": "hold-intent-1" }).to_string(),
            )
            .await?,
        )?;
        assert_eq!(found["status"], "DONE");
        assert_eq!(found["mode"], REVIEW_ONLY_MODE);
        assert_eq!(found["stageStatus"], PARSED_AWAITING_REVIEW);
        assert_eq!(found["batchVersion"], 1);
        assert_eq!(
            found["rawBatch"]["entries"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(found["rawBatch"]["entries"][0]["sbpTrxId"], "sbp-r");
        assert_eq!(found["rawBatch"]["entries"][1]["sbpTrxId"], "sbp-u");
        assert_eq!(found["attempt"]["state"], "PARSED");
        assert_eq!(found["attempt"]["previewVersion"], 1);
        assert_eq!(
            found["attempt"]["accounts"][0]["totalsByCurrency"]["RUB"]["newOutflow"]["minor"],
            "14000000"
        );
    }

    // 5. Duplicate worker delivery after commit is ignored (Progress::Idle).
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let res = transition(
            &mut SqlTx(&tx),
            &ctx,
            Transition::Complete(work, Reply::Statement(Box::new(batch))),
            1400,
        )
        .await?;
        assert!(matches!(res, Progress::Idle));
        tx.commit()?;
    }
    assert_eq!(counts(&conn)?, (1, 0, 0, 0));
    Ok(())
}

#[tokio::test]
async fn z111_crash_recovery_reopen_dispatch_stop_and_legacy_done() -> TestResult {
    let dir = std::env::temp_dir().join(format!("aifina_b23b_{}", PaymentId::generate().as_str()));
    std::fs::create_dir_all(&dir)?;
    let db_path = dir.join("hold.sqlite");
    let org = OrgId::from_parts(1, 0, 1);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 1)?;
    let tenant = "ten_01J00000000000000000000001";
    let ctx: TenantCtx = serde_json::from_value(json!({
        "tenantId": tenant,
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, 1),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": "standalone_owner",
        "policyEpoch": 1,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?;
    let d1 = BusinessDate::parse(DAY1)?;
    let batch = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d1, d1)?,
        entries: vec![
            make_entry("r-1", false, "sbp-r", d1, "Rent")?,
            make_entry("u-1", false, "sbp-u", d1, "Service")?,
        ],
    };
    let body = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY1 },
        "contractVersion": "2"
    })
    .to_string();

    // Seed file DB and inject crash between DONE and request_jcs write.
    let work = {
        let mut conn = Connection::open(&db_path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        let tx = conn.transaction()?;
        for spec in aifina_schema_gen::baseline_table_specs() {
            tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
        }
        tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
        tx.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![org.as_str(), tenant],
        )?;
        tx.execute(
            "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
            params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref,token_generation,fencing_token_seq) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_01J00000000000000000000001',2,5)",
            params![org.as_str(), cid.as_str(), PrefixedUlid::from_parts("ext", 1, 0, 1)?.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
            params![org.as_str(), acc.as_str(), cid.as_str(), ACC20],
        )?;
        tx.commit()?;

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        enqueue(
            &mut SqlTx(&tx),
            &ctx,
            REQUEST_SYNC_COMMAND,
            &body,
            "hold-crash-1",
            1000,
        )
        .await?;
        let claimed = transition(
            &mut SqlTx(&tx),
            &ctx,
            Transition::Claim("hold-crash-1".into()),
            1000,
        )
        .await?;
        tx.commit()?;

        conn.execute_batch(
            "CREATE TRIGGER crash_save BEFORE UPDATE OF request_jcs ON bnk_sync_job
             BEGIN SELECT RAISE(ABORT, 'crash'); END;",
        )?;
        let w = match claimed {
            Progress::Ready(w) => w,
            _ => return Err("expected Ready".into()),
        };
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = transition(
            &mut SqlTx(&tx),
            &ctx,
            Transition::Complete(w.clone(), Reply::Statement(Box::new(batch.clone()))),
            1100,
        )
        .await;
        assert!(err.is_err());
        drop(tx);
        conn.execute_batch("DROP TRIGGER crash_save;")?;
        w
    };

    // Reopen fresh connection: confirm DISPATCHING (no false readiness), then finish exactly once.
    {
        let mut conn2 = Connection::open(&db_path)?;
        conn2.execute_batch("PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;")?;
        let state: String = conn2.query_row("SELECT state FROM bnk_sync_job", [], |r| r.get(0))?;
        assert_eq!(state, "DISPATCHING");
        let tx2 = conn2.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let applied = transition(
            &mut SqlTx(&tx2),
            &ctx,
            Transition::Complete(work, Reply::Statement(Box::new(batch))),
            1200,
        )
        .await?;
        assert!(matches!(applied, Progress::Applied));
        tx2.commit()?;
    }

    // Third fresh session: raw_batch survived restart; dispatch stop blocks new review claims
    // while leaving staged batch readable AND legacy DONE semantics intact.
    {
        let mut conn3 = Connection::open(&db_path)?;
        conn3.execute_batch("PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;")?;
        let tx3 = conn3.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let read_back: Value = serde_json::from_str(
            &query(
                &mut SqlTx(&tx3),
                &ctx,
                LOOKUP_BY_INTENT_QUERY,
                &json!({ "intentKey": "hold-crash-1" }).to_string(),
            )
            .await?,
        )?;
        assert_eq!(read_back["status"], "DONE");
        assert_eq!(
            read_back["rawBatch"]["entries"].as_array().map(Vec::len),
            Some(2)
        );
        let counts_in_tx: (i64, i64, i64, i64) = tx3.query_row(
            "SELECT (SELECT count(*) FROM bnk_sync_job WHERE request_key NOT LIKE 'tx_src:%'),
                    (SELECT count(*) FROM bnk_statement_import),
                    (SELECT count(*) FROM bnk_statement_tx),
                    (SELECT count(*) FROM bnk_daily_balance)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        assert_eq!(counts_in_tx, (1, 0, 0, 0));

        // Enqueue a second review job and a legacy SYNC job, then halt review worker dispatch.
        enqueue(
            &mut SqlTx(&tx3),
            &ctx,
            REQUEST_SYNC_COMMAND,
            &body,
            "hold-stopped",
            2000,
        )
        .await?;
        let legacy_body = json!({
            "connectionId": cid,
            "account20": ACC20,
            "period": { "start": DAY1, "end": DAY1 }
        })
        .to_string();
        enqueue(
            &mut SqlTx(&tx3),
            &ctx,
            super::super::SYNC,
            &legacy_body,
            "legacy-ok",
            2000,
        )
        .await?;
        crate::engines::bank::storage::REVIEW_DISPATCH_ENABLED
            .scope(false, async {
                let halted = transition(
                    &mut SqlTx(&tx3),
                    &ctx,
                    Transition::Claim("hold-stopped".into()),
                    2100,
                )
                .await?;
                assert!(matches!(halted, Progress::Idle));

                // Legacy SYNC job still claims and completes with receipt ID in request_jcs + 1 movement.
                let leg_claim = transition(
                    &mut SqlTx(&tx3),
                    &ctx,
                    Transition::Claim("legacy-ok".into()),
                    2200,
                )
                .await?;
                let leg_work = match leg_claim {
                    Progress::Ready(w) => w,
                    _ => return Err("legacy SYNC must still claim".into()),
                };
                let leg_done = transition(
                    &mut SqlTx(&tx3),
                    &ctx,
                    Transition::Complete(
                        leg_work,
                        Reply::Statement(Box::new(RawBankStatementBatch {
                            account20: ACC20.into(),
                            period: DateRange::new(d1, d1)?,
                            entries: vec![make_entry("leg-r", false, "sbp-leg-r", d1, "Legacy")?],
                        })),
                    ),
                    2300,
                )
                .await?;
                assert!(matches!(leg_done, Progress::Applied));
                Ok::<(), Err>(())
            })
            .await?;
        tx3.commit()?;
        let leg_state: String = conn3.query_row(
            "SELECT state FROM bnk_sync_job WHERE request_key='legacy-ok'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(leg_state, "DONE");
        let tx_count: i64 =
            conn3.query_row("SELECT count(*) FROM bnk_statement_tx", [], |r| r.get(0))?;
        assert_eq!(tx_count, 1);
    }

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn z112_review_preview_detects_reversed_sbp_replays_and_overlap() -> TestResult {
    let (mut conn, ctx, cid, acc_id) = setup()?;
    let d1 = BusinessDate::parse(DAY1)?;
    let d2 = BusinessDate::parse(DAY2)?;
    let account = Account {
        id: acc_id,
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    let seeded = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d1, d1)?,
        entries: vec![
            make_entry("file-r", false, "r", d1, "Rent")?,
            make_entry("file-u", false, "u", d1, "Service")?,
        ],
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        merge(
            &mut SqlTx(&tx),
            &ctx,
            &account,
            &seeded,
            BTreeMap::new(),
            None,
            false,
        )
        .await?;
        tx.commit()?;
    }
    assert_eq!(counts(&conn)?, (0, 1, 2, 0));

    // Poll 1: reversed [U, R] with changed mutable external IDs and same rail refs u, r.
    async fn run_review(
        conn: &mut Connection,
        ctx: &TenantCtx,
        cid: &PaymentId,
        key: &str,
        now: i64,
        period: DateRange,
        entries: Vec<RawBankStatementEntry>,
    ) -> Result<Value, Err> {
        let body = json!({
            "connectionId": cid,
            "account20": ACC20,
            "period": period,
            "contractVersion": "2"
        })
        .to_string();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        enqueue(&mut SqlTx(&tx), ctx, REQUEST_SYNC_COMMAND, &body, key, now).await?;
        let work =
            match transition(&mut SqlTx(&tx), ctx, Transition::Claim(key.to_owned()), now).await? {
                Progress::Ready(w) => w,
                _ => return Err("expected Ready".into()),
            };
        let batch = RawBankStatementBatch {
            account20: ACC20.into(),
            period,
            entries,
        };
        transition(
            &mut SqlTx(&tx),
            ctx,
            Transition::Complete(work, Reply::Statement(Box::new(batch))),
            now + 100,
        )
        .await?;
        let out: Value = serde_json::from_str(
            &query(
                &mut SqlTx(&tx),
                ctx,
                LOOKUP_BY_INTENT_QUERY,
                &json!({ "intentKey": key }).to_string(),
            )
            .await?,
        )?;
        tx.commit()?;
        Ok(out)
    }

    let p1 = run_review(
        &mut conn,
        &ctx,
        &cid,
        "z112-poll-1",
        2000,
        DateRange::new(d1, d1)?,
        vec![
            make_entry("tmp-u-2", true, "u", d1, "Service")?,
            make_entry("tmp-r-2", true, "r", d1, "Rent")?,
        ],
    )
    .await?;
    let a1 = &p1["attempt"]["accounts"][0];
    assert_eq!(
        a1["totalsByCurrency"]["RUB"]["duplicateOutflow"]["minor"],
        "14000000"
    );
    assert_eq!(a1["totalsByCurrency"]["RUB"]["newOutflow"]["minor"], "0");
    assert_eq!(a1["items"][0]["disposition"], "DUPLICATE");
    assert_eq!(a1["items"][1]["disposition"], "DUPLICATE");
    assert_eq!(counts(&conn)?, (1, 1, 2, 0));

    // Poll 2 (after GCRA interval): overlapping dates containing only U -> 1 duplicate, 0 new debits.
    let p2 = run_review(
        &mut conn,
        &ctx,
        &cid,
        "z112-poll-2",
        2500,
        DateRange::new(d1, d2)?,
        vec![make_entry("tmp-u-3", true, "u", d1, "Service")?],
    )
    .await?;
    let a2 = &p2["attempt"]["accounts"][0];
    assert_eq!(
        a2["totalsByCurrency"]["RUB"]["duplicateOutflow"]["minor"],
        "7000000"
    );
    assert_eq!(a2["totalsByCurrency"]["RUB"]["newOutflow"]["minor"], "0");
    assert_eq!(a2["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(a2["items"][0]["disposition"], "DUPLICATE");
    assert_eq!(counts(&conn)?, (2, 1, 2, 0));
    Ok(())
}
