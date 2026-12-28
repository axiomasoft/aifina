use super::{REVIEW_ONLY_MODE, lookup_by_intent};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::storage::{enqueue, query, transition};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use aifina_treasury::{
    statement_import::{ImportContractPolicy, LOOKUP_BY_INTENT_QUERY, REQUEST_SYNC_COMMAND},
    sync_worker::{Progress, Reply, Transition},
};

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;
const ACC20: &str = "40702810200000000001";
const DAY1: &str = "2026-12-21";
const DAY2: &str = "2026-12-22";

fn setup() -> Result<(Connection, TenantCtx, TenantCtx, PaymentId), Err> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 1)?;
    let tenant = "ten_01J00000000000000000000001";
    let make_ctx = |org: &OrgId| -> Result<TenantCtx, Err> {
        Ok(serde_json::from_value(json!({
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
        }))?)
    };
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
    Ok((conn, make_ctx(&org_a)?, make_ctx(&org_b)?, cid))
}

fn counts(conn: &Connection) -> Result<(i64, i64, i64), Err> {
    Ok(conn.query_row(
        "SELECT (SELECT count(*) FROM bnk_sync_job), (SELECT count(*) FROM bnk_statement_tx), (SELECT count(*) FROM bnk_daily_balance)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

#[tokio::test]
async fn z111_and_z119_enqueue_recovers_after_drop_and_rejects_date_change() -> TestResult {
    let (mut conn, ctx_a, ctx_b, cid) = setup()?;
    let body = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY1 },
        "contractVersion": "2"
    })
    .to_string();

    // 1. Unknown version is rejected before any write.
    let bad_ver = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY1 },
        "contractVersion": "99"
    })
    .to_string();
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            REQUEST_SYNC_COMMAND,
            &bad_ver,
            "k-ver",
            1000,
        )
        .await
        .expect_err("unknown version must fail");
        assert_eq!(err.status, 426);
        assert_eq!(err.code, "aifina.bank.unsupported_import_version");
    }
    assert_eq!(counts(&conn)?, (0, 0, 0));

    // 2. Initial enqueue writes exactly one QUEUED job with zero account turnover.
    let job_id = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out: Value = serde_json::from_str(
            &enqueue(
                &mut SqlTx(&tx),
                &ctx_a,
                REQUEST_SYNC_COMMAND,
                &body,
                "intent-1",
                1000,
            )
            .await?,
        )?;
        assert_eq!(out["status"], "QUEUED");
        assert_eq!(out["mode"], REVIEW_ONLY_MODE);
        assert_eq!(out["replayed"], false);
        tx.commit()?;
        out["aggregateId"]
            .as_str()
            .ok_or("missing job id")?
            .to_owned()
    };
    assert_eq!(counts(&conn)?, (1, 0, 0));

    // 3. Simulated drop & clean lookup recovers the same job without creating another.
    {
        let tx = conn.transaction()?;
        let found: Value = serde_json::from_str(
            &query(
                &mut SqlTx(&tx),
                &ctx_a,
                LOOKUP_BY_INTENT_QUERY,
                &json!({ "intentKey": "intent-1" }).to_string(),
            )
            .await?,
        )?;
        assert_eq!(found["aggregateId"], job_id);
        assert_eq!(found["status"], "QUEUED");
        assert_eq!(found["mode"], REVIEW_ONLY_MODE);

        // Cross-org lookup returns null.
        let foreign = lookup_by_intent(
            &mut SqlTx(&tx),
            &ctx_b,
            &json!({ "intentKey": "intent-1" }).to_string(),
        )
        .await?;
        assert_eq!(foreign, "null");
    }

    // 4. Replay with identical body returns the existing job (no second job).
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let replay: Value = serde_json::from_str(
            &enqueue(
                &mut SqlTx(&tx),
                &ctx_a,
                REQUEST_SYNC_COMMAND,
                &body,
                "intent-1",
                1100,
            )
            .await?,
        )?;
        assert_eq!(replay["aggregateId"], job_id);
        assert_eq!(replay["replayed"], true);
        tx.commit()?;
    }
    assert_eq!(counts(&conn)?, (1, 0, 0));

    // 5. Competing request with same intentKey and changed date conflicts (409).
    let changed_date = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY2 },
        "contractVersion": "2"
    })
    .to_string();
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            REQUEST_SYNC_COMMAND,
            &changed_date,
            "intent-1",
            1200,
        )
        .await
        .expect_err("changed date must conflict");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
    }
    assert_eq!(counts(&conn)?, (1, 0, 0));

    // 6. Rollback: disabling v2 on the live router blocks new jobs while keeping historical lookup readable.
    let disabled = ImportContractPolicy::v2_enabled().rollback_disable_v2_announcement();
    crate::engines::bank::storage::ACTIVE_IMPORT_POLICY
        .scope(disabled, async {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let err = enqueue(
                &mut SqlTx(&tx),
                &ctx_a,
                REQUEST_SYNC_COMMAND,
                &body,
                "intent-2",
                1300,
            )
            .await
            .expect_err("disabled write version must fail on production router");
            assert_eq!(err.status, 409);
            assert_eq!(err.code, "aifina.bank.import_version_disabled");

            let read_back: Value = serde_json::from_str(
                &query(
                    &mut SqlTx(&tx),
                    &ctx_a,
                    LOOKUP_BY_INTENT_QUERY,
                    &json!({ "intentKey": "intent-1" }).to_string(),
                )
                .await?,
            )?;
            assert_eq!(read_back["aggregateId"], job_id);
            assert_eq!(read_back["status"], "QUEUED");
            Ok::<(), Err>(())
        })
        .await?;
    assert_eq!(counts(&conn)?, (1, 0, 0));
    Ok(())
}

#[tokio::test]
async fn z111_and_z119_post_done_replay_isolation_restart_and_race() -> TestResult {
    let dir = std::env::temp_dir().join(format!("aifina_b23a_{}", PaymentId::generate().as_str()));
    std::fs::create_dir_all(&dir)?;
    let db_path = dir.join("bank.sqlite");
    let org_a = OrgId::from_parts(1, 0, 1);
    let cid = PaymentId::from_parts(1, 0, 9);
    let foreign_cid = PaymentId::from_parts(1, 0, 99);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 1)?;
    let tenant = "ten_01J00000000000000000000001";
    let make_ctx = |actor_n: u64| -> Result<TenantCtx, Err> {
        Ok(serde_json::from_value(json!({
            "tenantId": tenant,
            "orgId": org_a,
            "actorId": ActorId::from_parts(1, 0, actor_n),
            "actorKind": "human",
            "sessionId": SessionId::generate(),
            "activeRoleId": "standalone_owner",
            "policyEpoch": 1,
            "staffEpoch": 1,
            "correlationId": CommandReceiptId::generate(),
            "visibleDirectionIds": "*",
            "readSensitive": true
        }))?)
    };
    let ctx_owner = make_ctx(1)?;
    let ctx_other = make_ctx(2)?;

    {
        let mut conn = Connection::open(&db_path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        let tx = conn.transaction()?;
        for spec in aifina_schema_gen::baseline_table_specs() {
            tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
                &spec,
            )?)?;
        }
        tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
        tx.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![org_a.as_str(), tenant],
        )?;
        tx.execute(
            "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
            params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref,token_generation,fencing_token_seq) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_01J00000000000000000000001',2,5)",
            params![org_a.as_str(), cid.as_str(), PrefixedUlid::from_parts("ext", 1, 0, 1)?.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref,token_generation,fencing_token_seq) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_01J00000000000000000000002',2,5)",
            params![org_a.as_str(), foreign_cid.as_str(), PrefixedUlid::from_parts("ext", 1, 0, 2)?.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
            params![org_a.as_str(), acc.as_str(), cid.as_str(), ACC20],
        )?;
        tx.commit()?;
    }

    let body = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY1 },
        "contractVersion": "2"
    })
    .to_string();
    let changed_date = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY2 },
        "contractVersion": "2"
    })
    .to_string();

    // 1. Pre-enqueue abort rolls back completely (0 jobs).
    {
        let mut conn = Connection::open(&db_path)?;
        conn.execute_batch("PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _ = enqueue(
            &mut SqlTx(&tx),
            &ctx_owner,
            REQUEST_SYNC_COMMAND,
            &body,
            "intent-drop",
            1000,
        )
        .await?;
        drop(tx);
        assert_eq!(counts(&conn)?, (0, 0, 0));
    }

    // 2. Two independent connections race: conn1 creates, conn2 replays identical or conflicts on changed date.
    let job_id = {
        let mut conn1 = Connection::open(&db_path)?;
        let mut conn2 = Connection::open(&db_path)?;
        conn1.execute_batch("PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;")?;
        conn2.execute_batch("PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;")?;
        let tx1 = conn1.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out1: Value = serde_json::from_str(
            &enqueue(
                &mut SqlTx(&tx1),
                &ctx_owner,
                REQUEST_SYNC_COMMAND,
                &body,
                "intent-restart",
                1000,
            )
            .await?,
        )?;
        tx1.commit()?;
        let job_id = out1["aggregateId"]
            .as_str()
            .ok_or("missing job id")?
            .to_owned();

        let tx2 = conn2.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let replay: Value = serde_json::from_str(
            &enqueue(
                &mut SqlTx(&tx2),
                &ctx_owner,
                REQUEST_SYNC_COMMAND,
                &body,
                "intent-restart",
                1010,
            )
            .await?,
        )?;
        assert_eq!(replay["aggregateId"], job_id);
        assert_eq!(replay["replayed"], true);
        let conflict = enqueue(
            &mut SqlTx(&tx2),
            &ctx_owner,
            REQUEST_SYNC_COMMAND,
            &changed_date,
            "intent-restart",
            1020,
        )
        .await
        .expect_err("changed date must fail");
        assert_eq!(conflict.status, 409);

        // Second actor in same org MUST NOT see or hijack the owner's job.
        let other_read = query(
            &mut SqlTx(&tx2),
            &ctx_other,
            LOOKUP_BY_INTENT_QUERY,
            &json!({ "intentKey": "intent-restart" }).to_string(),
        )
        .await
        .expect_err("other actor must be denied");
        assert_eq!(other_read.status, 403);
        assert!(!other_read.detail.contains(&job_id));
        let other_enqueue = enqueue(
            &mut SqlTx(&tx2),
            &ctx_other,
            REQUEST_SYNC_COMMAND,
            &body,
            "intent-restart",
            1030,
        )
        .await
        .expect_err("other actor enqueue must be denied");
        assert_eq!(other_enqueue.status, 403);

        // Complete the job with a valid worker reply (INT-01: original_intent MUST survive DONE).
        let claim = transition(
            &mut SqlTx(&tx2),
            &ctx_owner,
            Transition::Claim("intent-restart".into()),
            1050,
        )
        .await?;
        let work = match claim {
            Progress::Ready(w) => w,
            _ => return Err("expected Ready reservation".into()),
        };
        let d1 = BusinessDate::parse(DAY1)?;
        let batch = RawBankStatementBatch {
            account20: ACC20.into(),
            period: DateRange::new(d1, d1)?,
            entries: vec![RawBankStatementEntry {
                external_entry_id: "r-1".into(),
                provider_tx_id_mutable: false,
                rrn: None,
                sbp_trx_id: Some("sbp-r".into()),
                settled_rail: None,
                status: BankStatementEntryStatus::PostedSettled,
                booking_date: d1,
                amount: Money::new(7_000_000, CurrencyCode::RUB)?,
                is_credit: false,
                counterparty_name: "Landlord".into(),
                counterparty_inn: "7707083893".into(),
                purpose: "Rent".into(),
                occurrence_seq: 0,
            }],
        };
        let done = transition(
            &mut SqlTx(&tx2),
            &ctx_owner,
            Transition::Complete(work, Reply::Statement(Box::new(batch))),
            1100,
        )
        .await?;
        assert!(matches!(done, Progress::Applied));

        // Enqueue a LEGACY_SYNC job and verify interactive lookup does NOT leak it.
        let legacy_body = json!({
            "connectionId": foreign_cid,
            "account20": ACC20,
            "period": { "start": DAY1, "end": DAY1 }
        })
        .to_string();
        let _ = legacy_body;
        let leg = enqueue(
            &mut SqlTx(&tx2),
            &ctx_owner,
            super::super::SYNC,
            &body_without_version(&cid),
            "legacy-only-key",
            1200,
        )
        .await?;
        assert!(leg.contains("QUEUED"));
        tx2.commit()?;
        job_id
    };

    // 3. Real restart: fresh connection recovers DONE job, identical replay succeeds with replayed=true,
    //    changed date still returns 409, LEGACY_SYNC key returns "null" (no mode disclosure).
    {
        let mut conn3 = Connection::open(&db_path)?;
        conn3.execute_batch("PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON;")?;
        let tx3 = conn3.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let replay: Value = serde_json::from_str(
            &enqueue(
                &mut SqlTx(&tx3),
                &ctx_owner,
                REQUEST_SYNC_COMMAND,
                &body,
                "intent-restart",
                1300,
            )
            .await?,
        )?;
        assert_eq!(replay["aggregateId"], job_id);
        assert_eq!(replay["status"], "DONE");
        assert_eq!(replay["replayed"], true);
        assert_eq!(replay["batchVersion"], 1);

        let mismatch = enqueue(
            &mut SqlTx(&tx3),
            &ctx_owner,
            REQUEST_SYNC_COMMAND,
            &changed_date,
            "intent-restart",
            1310,
        )
        .await
        .expect_err("changed date after DONE must still conflict");
        assert_eq!(mismatch.status, 409);

        let hidden_legacy = query(
            &mut SqlTx(&tx3),
            &ctx_owner,
            LOOKUP_BY_INTENT_QUERY,
            &json!({ "intentKey": "legacy-only-key" }).to_string(),
        )
        .await?;
        assert_eq!(hidden_legacy, "null");

        // Revoke account access -> lookup must deny without leaking job ID or items.
        tx3.execute(
            "UPDATE bnk_account SET connection_id=?1 WHERE org_id=?2 AND id=?3",
            params![foreign_cid.as_str(), org_a.as_str(), acc.as_str()],
        )?;
        let revoked = query(
            &mut SqlTx(&tx3),
            &ctx_owner,
            LOOKUP_BY_INTENT_QUERY,
            &json!({ "intentKey": "intent-restart" }).to_string(),
        )
        .await
        .expect_err("revoked connection access must fail closed");
        assert_eq!(revoked.status, 403);
        assert!(!revoked.detail.contains(&job_id));
        tx3.rollback()?;
    }

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

fn body_without_version(cid: &PaymentId) -> String {
    json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY1 }
    })
    .to_string()
}

#[tokio::test]
async fn z111_stale_connection_and_wrong_period_replies_leave_zero_rows() -> TestResult {
    let (mut conn, ctx_a, _, cid) = setup()?;
    let d1 = BusinessDate::parse(DAY1)?;
    let d2 = BusinessDate::parse(DAY2)?;
    let sync_body = json!({
        "connectionId": cid,
        "account20": ACC20,
        "period": { "start": DAY1, "end": DAY1 }
    })
    .to_string();
    let work = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        enqueue(
            &mut SqlTx(&tx),
            &ctx_a,
            super::super::SYNC,
            &sync_body,
            "legacy-1",
            1000,
        )
        .await?;
        let claim = transition(
            &mut SqlTx(&tx),
            &ctx_a,
            Transition::Claim("legacy-1".into()),
            1000,
        )
        .await?;
        tx.commit()?;
        match claim {
            Progress::Ready(w) => w,
            _ => return Err("expected Ready reservation".into()),
        }
    };
    let entry = RawBankStatementEntry {
        external_entry_id: "r-1".into(),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: Some("sbp-r".into()),
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: d2,
        amount: Money::new(7_000_000, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Landlord".into(),
        counterparty_inn: "7707083893".into(),
        purpose: "Rent".into(),
        occurrence_seq: 0,
    };

    // Wrong period reply is rejected without writing any statement rows.
    let wrong_period = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d2, d2)?,
        entries: vec![entry.clone()],
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = match transition(
            &mut SqlTx(&tx),
            &ctx_a,
            Transition::Complete(work.clone(), Reply::Statement(Box::new(wrong_period))),
            1100,
        )
        .await
        {
            Err(e) => e,
            Ok(_) => return Err("wrong period must fail".into()),
        };
        assert_eq!(err.code, "aifina.bank.invalid_request");
    }
    assert_eq!(counts(&conn)?, (1, 0, 0));

    // Late worker reply from an older connection generation/fence is ignored (Idle).
    let mut stale = work;
    stale.lease.expected_generation = 1;
    let right_period = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d1, d1)?,
        entries: vec![RawBankStatementEntry {
            booking_date: d1,
            ..entry
        }],
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let progress = transition(
            &mut SqlTx(&tx),
            &ctx_a,
            Transition::Complete(stale, Reply::Statement(Box::new(right_period))),
            1200,
        )
        .await?;
        assert!(matches!(progress, Progress::Idle));
        tx.commit()?;
    }
    assert_eq!(counts(&conn)?, (1, 0, 0));
    Ok(())
}
