//! Real file-backed SQLite tests for Z122 categorize-to-draft idempotency, RBAC, closed period, and recovery.
use super::categorize;
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::statement::{Account, CATEGORIZE, TRANSACTIONS, merge, rows};
use aifina_core::{
    AccountId, ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, DocumentId, Money,
    OrgId, PaymentId, PrefixedUlid, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;
use aifina_treasury::adapters::bank::command_ability;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const ACC20: &str = "40702810200000000001";
const DAY: &str = "2026-12-21";
const INN: &str = "7727406020";

fn open_wal(path: &Path) -> Result<Connection, Err> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
    )?;
    Ok(conn)
}

fn make_ctx(tenant: &str, org: &OrgId, role: &str, n: u64) -> Result<TenantCtx, Err> {
    Ok(serde_json::from_value(json!({
        "tenantId": tenant,
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, n),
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

async fn setup(db_path: &Path) -> Result<(TenantCtx, TenantCtx, TenantCtx, String, String), Err> {
    let mut conn = open_wal(db_path)?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc = PrefixedUlid::from_parts("bnk", 1, 0, 1)?;
    let gl = AccountId::generate();
    let tenant = "ten_01J00000000000000000000001";
    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    let settings = json!({"bankLedgerAccounts": {acc.as_str(): gl.as_str()}}).to_string();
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
    tx.execute(
        "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'60.01','active','RUB','2026-01-01')",
        params![AccountId::generate().as_str(), org_a.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_cat_rule(id,org_id,rule_code,priority,predicate_jcs,account_code) VALUES(?1,?2,'rent',60,?3,'60.01')",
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
        params![org_a.as_str(), acc.as_str(), cid.as_str(), ACC20],
    )?;
    tx.commit()?;

    let ctx_a = make_ctx(tenant, &org_a, "chief_accountant", 1)?;
    let ctx_auditor = make_ctx(tenant, &org_a, "external_auditor", 3)?;
    let ctx_b = make_ctx(tenant, &org_b, "chief_accountant", 2)?;
    let day = BusinessDate::parse(DAY)?;
    let batch = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(day, day)?,
        entries: vec![
            RawBankStatementEntry {
                external_entry_id: "ref-r".into(),
                provider_tx_id_mutable: false,
                rrn: None,
                sbp_trx_id: None,
                settled_rail: None,
                status: BankStatementEntryStatus::PostedSettled,
                booking_date: day,
                amount: Money::new(7_000_000, CurrencyCode::RUB)?,
                is_credit: false,
                counterparty_name: "Landlord".into(),
                counterparty_inn: INN.into(),
                purpose: "Rent December 2026".into(),
                occurrence_seq: 0,
            },
            RawBankStatementEntry {
                external_entry_id: "ref-u".into(),
                provider_tx_id_mutable: false,
                rrn: None,
                sbp_trx_id: None,
                settled_rail: None,
                status: BankStatementEntryStatus::PostedSettled,
                booking_date: day,
                amount: Money::new(7_000_000, CurrencyCode::RUB)?,
                is_credit: false,
                counterparty_name: "Landlord".into(),
                counterparty_inn: INN.into(),
                purpose: "One-off service".into(),
                occurrence_seq: 0,
            },
        ],
    };
    let account = Account {
        id: acc,
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut store = SqlTx(&tx);
    let _ = merge(
        &mut store,
        &ctx_a,
        &account,
        &batch,
        std::collections::BTreeMap::new(),
        None,
        true,
    )
    .await?;
    tx.commit()?;

    let r_id: String = conn.query_row(
        "SELECT id FROM bnk_statement_tx WHERE org_id=?1 AND provider_tx_id='ref-r'",
        params![org_a.as_str()],
        |r| r.get(0),
    )?;
    let u_id: String = conn.query_row(
        "SELECT id FROM bnk_statement_tx WHERE org_id=?1 AND provider_tx_id='ref-u'",
        params![org_a.as_str()],
        |r| r.get(0),
    )?;
    Ok((ctx_a, ctx_auditor, ctx_b, r_id, u_id))
}

#[tokio::test]
async fn z122_categorize_creates_one_draft_for_r_preserves_edit_on_replay_and_isolates_u()
-> TestResult {
    // Ability guard: categorize requires write permission, while reading history uses read.
    assert_eq!(command_ability(CATEGORIZE), Some("bank.statement.post"));
    assert_ne!(command_ability(TRANSACTIONS), Some("bank.statement.post"));

    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("draft_link.sqlite");
    let (ctx_a, ctx_auditor, ctx_b, r_id, u_id) = setup(&db_path).await?;
    let mut conn = open_wal(&db_path)?;

    // Read-only role (external_auditor) gets real 403 on categorize, yet can read transactions.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = categorize(
            &mut SqlTx(&tx),
            &ctx_auditor,
            &json!({"txId": r_id}).to_string(),
            90,
        )
        .await
        .expect_err("read-only role must receive 403 on categorize");
        assert_eq!(err.status, 403);
        let history = rows::load(
            &mut SqlTx(&tx),
            &ctx_auditor,
            "",
            vec![ctx_auditor.org_id.as_str().into()],
        )
        .await?;
        assert_eq!(
            history.len(),
            2,
            "read-only role keeps access to statement history"
        );
    }

    // Cross-org call must fail without creating any draft.
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = categorize(
            &mut SqlTx(&tx),
            &ctx_b,
            &json!({"txId": r_id}).to_string(),
            100,
        )
        .await
        .expect_err("foreign org must not categorize R");
        assert_eq!(err.status, 422);
    }

    // Create draft for R; verify single DRAFT row, revision 1, no posting, no bank order, no U link.
    let first: Value = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = categorize(
            &mut SqlTx(&tx),
            &ctx_a,
            &json!({"txId": r_id}).to_string(),
            100,
        )
        .await?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    let draft_id = first["aggregateId"]
        .as_str()
        .ok_or("missing aggregateId")?
        .to_owned();
    assert_eq!(first["draft"]["statementTxId"], r_id);
    assert_eq!(first["draft"]["accountCode"], "60.01");
    assert_eq!(first["revision"], 1);
    assert_eq!(first["status"], "DRAFT");
    assert_eq!(first["replayed"], false);

    let count_for = |conn: &Connection, fp: &str| -> Result<i64, Err> {
        Ok(conn.query_row(
            "SELECT count(*) FROM doc_draft_entry WHERE org_id=?1 AND source='BANK_STATEMENT' AND deal_fingerprint=?2",
            params![ctx_a.org_id.as_str(), fp],
            |r| r.get(0),
        )?)
    };
    assert_eq!(count_for(&conn, &r_id)?, 1);
    assert_eq!(count_for(&conn, &u_id)?, 0);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM fin_journal_entry", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM bnk_payment_order_58n", [], |r| r
            .get::<_, i64>(0))?,
        0
    );

    // Simulate user correcting proposed article on the saved draft (revision 2).
    let mut edited = first["draft"].clone();
    edited["accountCode"] = json!("76.09");
    conn.execute(
        "UPDATE doc_draft_entry SET proposed_fields=?1, revision=2 WHERE org_id=?2 AND id=?3",
        params![edited.to_string(), ctx_a.org_id.as_str(), draft_id],
    )?;

    // Restart WAL DB and measure recovery time in seconds on replay.
    drop(conn);
    let t0 = Instant::now();
    let mut conn = open_wal(&db_path)?;
    let replay: Value = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = categorize(
            &mut SqlTx(&tx),
            &ctx_a,
            &json!({"txId": r_id}).to_string(),
            101,
        )
        .await?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    let recovery_secs = t0.elapsed().as_secs_f64();
    eprintln!("B30 SQLite categorize recovery_secs={recovery_secs:.6}");
    assert_eq!(replay["aggregateId"], draft_id);
    assert_eq!(replay["draft"]["accountCode"], "76.09");
    assert_eq!(replay["revision"], 2);
    assert_eq!(replay["status"], "DRAFT");
    assert_eq!(replay["replayed"], true);
    assert_eq!(count_for(&conn, &r_id)?, 1);
    assert_eq!(count_for(&conn, &u_id)?, 0);

    // Competing proposal from a second session exposes current revision + field-level diff without overwriting.
    let competing: Value = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = categorize(
            &mut SqlTx(&tx),
            &ctx_a,
            &json!({"txId": r_id, "proposedAccountCode": "91.02"}).to_string(),
            102,
        )
        .await?;
        tx.commit()?;
        serde_json::from_str(&raw)?
    };
    assert_eq!(competing["aggregateId"], draft_id);
    assert_eq!(competing["revision"], 2);
    assert_eq!(competing["status"], "DRAFT");
    assert_eq!(competing["replayed"], true);
    assert_eq!(competing["draft"]["accountCode"], "76.09");
    assert_eq!(
        competing["differences"],
        json!([{"field": "accountCode", "existing": "76.09", "proposed": "91.02"}])
    );

    // Closed period in fin_period_lock blocks both new draft creation (U) and competing proposals (R).
    conn.execute(
        "INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
         VALUES(?1,'RSBU','2026-12','HARD_CLOSED',1,'cfo',103)",
        params![ctx_a.org_id.as_str()],
    )?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err_new = categorize(
            &mut SqlTx(&tx),
            &ctx_a,
            &json!({"txId": u_id}).to_string(),
            104,
        )
        .await
        .expect_err("closed period must block new draft creation");
        assert_eq!(
            (err_new.status, err_new.code.as_str()),
            (409, "aifina.ledger.period_closed")
        );
        let err_diff = categorize(
            &mut SqlTx(&tx),
            &ctx_a,
            &json!({"txId": r_id, "proposedAccountCode": "91.02"}).to_string(),
            105,
        )
        .await
        .expect_err("closed period must block competing proposal on existing draft");
        assert_eq!(
            (err_diff.status, err_diff.code.as_str()),
            (409, "aifina.ledger.period_closed")
        );
    }
    assert_eq!(count_for(&conn, &u_id)?, 0);
    assert_eq!(count_for(&conn, &r_id)?, 1);

    // Out-of-band duplicate draft for R must fail closed with 409 instead of silently picking one.
    conn.execute(
        "INSERT INTO doc_draft_entry(org_id,id,created_at,status,source,proposed_fields,revision,deal_fingerprint,bec_quarantine_flag) VALUES(?1,?2,102,'DRAFT','BANK_STATEMENT',?3,1,?4,FALSE)",
        params![ctx_a.org_id.as_str(), DocumentId::generate().as_str(), edited.to_string(), r_id],
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let err = categorize(
        &mut SqlTx(&tx),
        &ctx_a,
        &json!({"txId": r_id}).to_string(),
        106,
    )
    .await
    .expect_err("ambiguous duplicate draft link must fail closed");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.bank.ambiguous_draft_link")
    );
    Ok(())
}
