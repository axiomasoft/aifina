//! Real file-backed SQLite tests verifying B42B-01:
//! `treasury.payment_request.settle` works both WITHOUT forward migration `0018`
//! (compatible mode) and WITH `0018` (atomic dual-counter update + idempotent replay).
use aifina_core::{
    AccountId, ActorId, CommandReceiptId, OrgId, PartyId, PaymentId, PrefixedUlid, SessionId,
    TenantCtx,
};
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs, budget_version_tables};
use aifina_store_sqlite::{adapters::tax, engines::bank::treasury_requests::SETTLE};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde_json::{Value, json};
use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TENANT: &str = "ten_01J00000000000000000000001";
const DAY: &str = "2026-12-21";
const INN: &str = "7727406020";
const PAYER_ACC20: &str = "40702810200000000001";
const PAYEE_ACC20: &str = "40702810500000000002";

fn open_wal(path: &Path) -> Result<Connection, Box<dyn std::error::Error>> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
    )?;
    Ok(conn)
}

fn make_ctx(org: &OrgId) -> Result<TenantCtx, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(json!({
        "tenantId": TENANT,
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, 2),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": "chief_accountant",
        "policyEpoch": 7,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?)
}

fn seed_db(
    path: &Path,
    install_0018: bool,
    split_status: &str,
) -> Result<(OrgId, PrefixedUlid, PaymentId, PrefixedUlid), Box<dyn std::error::Error>> {
    let org = OrgId::from_parts(1, 0, 1);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc_id = PrefixedUlid::from_parts("bnk", 1, 0, 1)?;
    let imp_id = PrefixedUlid::from_parts("imp", 1, 0, 1)?;
    let gl_id = AccountId::generate();
    let payee_id = PartyId::from_parts(1, 0, 1);
    let lim_id = PrefixedUlid::from_parts("lim", 1, 0, 1)?;
    let req_id = PaymentId::from_parts(1, 0, 1);
    let tx_id = PrefixedUlid::from_parts("txn", 1, 0, 1)?;

    let mut conn = open_wal(path)?;
    let tx = conn.transaction()?;
    for spec in baseline_table_specs() {
        tx.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    let settings = json!({"bankLedgerAccounts": {acc_id.as_str(): gl_id.as_str()}}).to_string();
    tx.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
        params![org.as_str(), TENANT, settings],
    )?;
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'51','active','RUB','2026-01-01')",
        params![gl_id.as_str(), org.as_str()],
    )?;
    tx.execute(
        "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'LEGAL_ENTITY','Landlord LLC','landlord llc','{}',1,0,'/')",
        params![org.as_str(), payee_id.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
        params![org.as_str(), cid.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![org.as_str(), acc_id.as_str(), cid.as_str(), PAYER_ACC20],
    )?;
    tx.execute(
        "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,?5,?5)",
        params![org.as_str(), imp_id.as_str(), acc_id.as_str(), "a".repeat(64), DAY],
    )?;
    let dir_id = PrefixedUlid::from_parts("dir", 1, 0, 1)?;
    let art_id = PrefixedUlid::from_parts("art", 1, 0, 1)?;
    tx.execute(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',1,'/')",
        params![org.as_str(), dir_id.as_str()],
    )?;
    tx.execute(
        "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',1,'/',0,'CF_OP','DEDUCTIBLE_100')",
        params![org.as_str(), art_id.as_str()],
    )?;
    tx.execute(
        "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',18000000,18000000,0,'BLOCKING_ESCALATE')",
        params![org.as_str(), lim_id.as_str()],
    )?;
    tx.execute(
        "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2026-12')",
        params![org.as_str(), lim_id.as_str(), dir_id.as_str(), art_id.as_str()],
    )?;
    let initiator = ActorId::from_parts(1, 0, 1);
    tx.execute(
        "INSERT INTO trs_payment_request(
            org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,
            payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,
            amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,'RUB',?8,5,1,18000000,'{}',0,'APPROVED_IN_CALENDAR',0)",
        params![
            org.as_str(),
            req_id.as_str(),
            lim_id.as_str(),
            acc_id.as_str(),
            payee_id.as_str(),
            initiator.as_str(),
            PAYEE_ACC20,
            DAY
        ],
    )?;
    let form = json!({
        "kind": "COMMERCIAL",
        "orderId": req_id,
        "documentNumber": "1",
        "documentDate": DAY,
        "payerAccount20": PAYER_ACC20,
        "payeeAccount20": PAYEE_ACC20,
        "payeeBik9": "044525225",
        "payeeInn": INN,
        "payeeName": "Landlord LLC",
        "amount": {"minor": "18000000", "currency": "RUB"},
        "vatCode": "NONE",
        "purpose": "Rent December 2026",
        "priority58n": 5
    })
    .to_string();
    tx.execute(
        "INSERT INTO bnk_payment_order_58n(
            org_id,id,account_id,payee_party_id,order_kind,document_number,document_date,
            amount_minor,currency_code,state,external_draft_id,bank_signoff_url,purpose_24,payee_account,payee_bic,
            payer_status_101,payer_kpp_102,payee_kpp_103,kbk_104,municipality_105,uin_22,order_jcs
         ) VALUES(?1,?2,?3,?4,'COMMERCIAL','1',?5,18000000,'RUB','EXPORTED_FOR_HUMAN_SIGN_IN_BANK','ext-rent-r','https://bank.example/sign/ext-rent-r','Rent December 2026',?6,'044525225',NULL,NULL,NULL,NULL,NULL,NULL,?7)",
        params![org.as_str(), req_id.as_str(), acc_id.as_str(), payee_id.as_str(), DAY, PAYEE_ACC20, form],
    )?;
    let fp = aifina_core::jcs_sha256_hex(&("ext-rent-r", 7_000_000_i64, "Rent December 2026"))?;
    tx.execute(
        "INSERT INTO bnk_statement_tx(
            org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
            provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,
            status,counterparty_name,counterparty_inn,purpose
         ) VALUES(?1,?2,?3,?4,?5,7000000,'RUB',0,'ext-rent-r',0,?6,0,'slot-r','POSTED_SETTLED','Landlord LLC',?7,'Rent December 2026')",
        params![org.as_str(), tx_id.as_str(), acc_id.as_str(), imp_id.as_str(), DAY, fp, INN],
    )?;
    if install_0018 {
        let ddl = budget_version_tables::upgrade_sql(false)?;
        tx.execute_batch(&ddl)?;
        if split_status == "VERIFIED" {
            tx.execute(
                "UPDATE trs_budget_counter SET split_status='VERIFIED', request_reserved_minor=18000000, execution_reserved_minor=18000000, executed_minor=0, legacy_unsplit_reserved_minor=NULL, updated_at_ms=1000 WHERE org_id=?1 AND id=?2",
                params![org.as_str(), lim_id.as_str()],
            )?;
        }
    }
    tx.commit()?;
    Ok((org, lim_id, req_id, tx_id))
}

fn run_settle(
    conn: &mut Connection,
    ctx: &TenantCtx,
    req_id: &PaymentId,
    tx_id: &PrefixedUlid,
    idem: &str,
) -> Result<String, aifina_core::ProblemDetails> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| aifina_core::ProblemDetails::from_code("db.err", e.to_string()))?;
    let payload = json!({"operation": "settle", "id": req_id, "statementId": tx_id});
    let res = tax::command(&tx, ctx, SETTLE, &payload, idem, 1_766_300_000);
    if res.is_ok() {
        tx.commit()
            .map_err(|e| aifina_core::ProblemDetails::from_code("db.err", e.to_string()))?;
    }
    res
}

#[test]
fn settle_runs_without_0018_in_compatible_mode() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("no_0018.sqlite");
    let (org, lim_id, req_id, tx_id) = seed_db(&db_path, false, "VERIFIED")?;
    let ctx = make_ctx(&org)?;
    let mut conn = open_wal(&db_path)?;

    let out: Value = serde_json::from_str(&run_settle(&mut conn, &ctx, &req_id, &tx_id, "k-1")?)?;
    assert_eq!(out["status"], "PARTIALLY_PAID");
    assert_eq!(out["paid"]["minor"], "7000000");

    let (reserved, consumed): (i64, i64) = conn.query_row(
        "SELECT reserved_minor, consumed_minor FROM trs_bdds_limit WHERE org_id=?1 AND id=?2",
        params![org.as_str(), lim_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!((reserved, consumed), (11_000_000, 7_000_000));

    // Idempotent replay after closing/reopening WAL SQLite with fresh correlationId and same idempotency key.
    drop(conn);
    let t0 = std::time::Instant::now();
    let mut conn = open_wal(&db_path)?;
    let replay_ctx = make_ctx(&org)?;
    let replay: Value =
        serde_json::from_str(&run_settle(&mut conn, &replay_ctx, &req_id, &tx_id, "k-1")?)?;
    eprintln!(
        "B42b compat recovery_secs={:.6}",
        t0.elapsed().as_secs_f64()
    );
    assert_eq!(replay["status"], "PARTIALLY_PAID");
    assert_eq!(replay["paid"]["minor"], "7000000");
    Ok(())
}

#[test]
fn settle_updates_dual_counter_with_0018_and_blocks_unsplit_hold() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("with_0018.sqlite");
    let (org, lim_id, req_id, tx_id) = seed_db(&db_path, true, "VERIFIED")?;
    let ctx = make_ctx(&org)?;
    let mut conn = open_wal(&db_path)?;

    let out: Value = serde_json::from_str(&run_settle(&mut conn, &ctx, &req_id, &tx_id, "k-2")?)?;
    assert_eq!(out["status"], "PARTIALLY_PAID");
    assert_eq!(out["replayed"], false);
    assert_eq!(out["requestReserved"]["minor"], "11000000");
    assert_eq!(out["executionReserved"]["minor"], "11000000");
    assert_eq!(out["executed"]["minor"], "7000000");

    let (req_res, exec_res, executed): (i64, i64, i64) = conn.query_row(
        "SELECT request_reserved_minor, execution_reserved_minor, executed_minor FROM trs_budget_counter WHERE org_id=?1 AND id=?2",
        params![org.as_str(), lim_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(
        (req_res, exec_res, executed),
        (11_000_000, 11_000_000, 7_000_000)
    );

    // Replay with new idempotency key and fresh correlationId hits the domain replay path: replayed=true, zero drift.
    let retry_ctx = make_ctx(&org)?;
    let replay: Value = serde_json::from_str(&run_settle(
        &mut conn,
        &retry_ctx,
        &req_id,
        &tx_id,
        "k-2-retry",
    )?)?;
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["requestReserved"]["minor"], "11000000");
    assert_eq!(replay["executionReserved"]["minor"], "11000000");
    assert_eq!(replay["executed"]["minor"], "7000000");

    // UNSPLIT_LEGACY_HOLD from default backfill blocks settlement cleanly with 409.
    let hold_path = dir.path().join("hold_0018.sqlite");
    let (h_org, _, h_req, h_tx) = seed_db(&hold_path, true, "UNSPLIT_LEGACY_HOLD")?;
    let h_ctx = make_ctx(&h_org)?;
    let mut h_conn = open_wal(&hold_path)?;
    let err = run_settle(&mut h_conn, &h_ctx, &h_req, &h_tx, "k-hold")
        .err()
        .ok_or("expected 409 for UNSPLIT_LEGACY_HOLD")?;
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.treasury.budget_unsplit_legacy_hold");
    Ok(())
}
