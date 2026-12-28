//! Real file-backed SQLite tests for debit settlement basis, access control, replay, and recovery.
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::{storage, treasury_requests::SETTLE};
use aifina_core::{
    AccountId, ActorId, CommandReceiptId, OrgId, PartyId, PaymentId, PrefixedUlid, SessionId,
    TenantCtx,
};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const TENANT: &str = "ten_01J00000000000000000000001";
const DAY: &str = "2026-12-21";
const INN: &str = "7727406020";
const PAYER_ACC20: &str = "40702810200000000001";
const PAYEE_ACC20: &str = "40702810500000000002";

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

fn make_ctx(org: &OrgId, role: &str, scope: &str, actor_n: u64) -> Result<TenantCtx, Err> {
    Ok(serde_json::from_value(json!({
        "tenantId": TENANT,
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, actor_n),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": role,
        "policyEpoch": 1,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": scope,
        "readSensitive": true
    }))?)
}

fn seed_order(
    conn: &Connection,
    org: &OrgId,
    req_id: &PaymentId,
    acc_id: &PrefixedUlid,
    payee_id: &PartyId,
    amount_minor: i64,
    ext_draft: &str,
    state: &str,
) -> TestResult {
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
        "amount": {"minor": amount_minor.to_string(), "currency": "RUB"},
        "vatCode": "NONE",
        "purpose": "Rent December 2026",
        "priority58n": 5
    })
    .to_string();
    conn.execute(
        "INSERT INTO bnk_payment_order_58n(
            org_id,id,account_id,payee_party_id,order_kind,document_number,document_date,
            amount_minor,currency_code,state,external_draft_id,bank_signoff_url,purpose_24,payee_account,payee_bic,
            payer_status_101,payer_kpp_102,payee_kpp_103,kbk_104,municipality_105,uin_22,order_jcs
         ) VALUES(?1,?2,?3,?4,'COMMERCIAL','1',?5,?6,'RUB',?7,?8,'https://bank.example/draft','Rent December 2026',?9,'044525225',NULL,NULL,NULL,NULL,NULL,NULL,?10)",
        params![
            org.as_str(),
            req_id.as_str(),
            acc_id.as_str(),
            payee_id.as_str(),
            DAY,
            amount_minor,
            state,
            ext_draft,
            PAYEE_ACC20,
            form
        ],
    )?;
    Ok(())
}

fn seed_tx(
    conn: &Connection,
    org: &OrgId,
    tx_id: &PrefixedUlid,
    acc_id: &PrefixedUlid,
    imp_id: &PrefixedUlid,
    amount_minor: i64,
    provider_ref: &str,
    mutable: bool,
    status: &str,
    slot: &str,
    purpose: &str,
) -> TestResult {
    let fp = aifina_core::jcs_sha256_hex(&(provider_ref, amount_minor, purpose))?;
    conn.execute(
        "INSERT INTO bnk_statement_tx(
            org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,
            provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,
            status,counterparty_name,counterparty_inn,purpose
         ) VALUES(?1,?2,?3,?4,?5,?6,'RUB',0,?7,?8,?9,0,?10,?11,'Landlord LLC',?12,?13)",
        params![
            org.as_str(),
            tx_id.as_str(),
            acc_id.as_str(),
            imp_id.as_str(),
            DAY,
            amount_minor,
            provider_ref,
            i64::from(mutable),
            fp,
            slot,
            status,
            INN,
            purpose
        ],
    )?;
    Ok(())
}

async fn run_settle(
    conn: &mut Connection,
    ctx: &TenantCtx,
    req_id: &PaymentId,
    tx_id: &PrefixedUlid,
    idem: &str,
) -> Result<String, aifina_core::ProblemDetails> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| aifina_core::ProblemDetails::from_code("db.err", e.to_string()).with_status(500))?;
    let payload = json!({"operation": "settle", "id": req_id, "statementId": tx_id}).to_string();
    let res = storage::enqueue(&mut SqlTx(&tx), ctx, SETTLE, &payload, idem, 1_766_300_000).await;
    if res.is_ok() {
        tx.commit().map_err(|e| {
            aifina_core::ProblemDetails::from_code("db.err", e.to_string()).with_status(500)
        })?;
    }
    res
}

fn read_state(
    conn: &Connection,
    org: &OrgId,
    req_id: &PaymentId,
    lim_id: &PrefixedUlid,
) -> Result<(String, i64, String, i64, i64), Err> {
    let (state, paid, settled): (String, i64, String) = conn.query_row(
        "SELECT state, paid_minor, settled_rows_jcs FROM trs_payment_request WHERE org_id=?1 AND id=?2",
        params![org.as_str(), req_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let (reserved, consumed): (i64, i64) = conn.query_row(
        "SELECT reserved_minor, consumed_minor FROM trs_bdds_limit WHERE org_id=?1 AND id=?2",
        params![org.as_str(), lim_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((state, paid, settled, reserved, consumed))
}

#[tokio::test]
async fn sqlite_settle_verifies_basis_org_scope_replay_and_recovery() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("settlement.sqlite");
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc_id = PrefixedUlid::from_parts("bnk", 1, 0, 1)?;
    let imp_id = PrefixedUlid::from_parts("imp", 1, 0, 1)?;
    let gl_id = AccountId::generate();
    let payee_id = PartyId::from_parts(1, 0, 1);
    let rent_lim = PrefixedUlid::from_parts("lim", 1, 0, 1)?;
    let other_lim = PrefixedUlid::from_parts("lim", 1, 0, 2)?;
    let rent_req = PaymentId::from_parts(1, 0, 1);
    let other_req = PaymentId::from_parts(1, 0, 2);
    let row_r = PrefixedUlid::from_parts("txn", 1, 0, 1)?;
    let row_u = PrefixedUlid::from_parts("txn", 1, 0, 2)?;
    let row_hold = PrefixedUlid::from_parts("txn", 1, 0, 3)?;
    let row_mut = PrefixedUlid::from_parts("txn", 1, 0, 4)?;
    let row_over = PrefixedUlid::from_parts("txn", 1, 0, 5)?;

    {
        let mut conn = open_wal(&db_path)?;
        let tx = conn.transaction()?;
        for spec in aifina_schema_gen::baseline_table_specs() {
            tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
                &spec,
            )?)?;
        }
        tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
        let settings = json!({"bankLedgerAccounts": {acc_id.as_str(): gl_id.as_str()}}).to_string();
        for org in [&org_a, &org_b] {
            tx.execute(
                "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
                params![org.as_str(), TENANT, settings],
            )?;
        }
        tx.execute(
            "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
            params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'51','active','RUB','2026-01-01')",
            params![gl_id.as_str(), org_a.as_str()],
        )?;
        tx.execute(
            "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'LEGAL_ENTITY','Landlord LLC','landlord llc','{}',1,0,'/')",
            params![org_a.as_str(), payee_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
            params![org_a.as_str(), cid.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
            params![org_a.as_str(), acc_id.as_str(), cid.as_str(), PAYER_ACC20],
        )?;
        tx.execute(
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,?5,?5)",
            params![org_a.as_str(), imp_id.as_str(), acc_id.as_str(), "a".repeat(64), DAY],
        )?;
        let dir_id = PrefixedUlid::from_parts("dir", 1, 0, 1)?;
        let art_rent = PrefixedUlid::from_parts("art", 1, 0, 1)?;
        let art_other = PrefixedUlid::from_parts("art", 1, 0, 2)?;
        tx.execute(
            "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',1,'/')",
            params![org_a.as_str(), dir_id.as_str()],
        )?;
        for (art_id, name, sort_key) in
            [(&art_rent, "Rent", "rent"), (&art_other, "Other", "other")]
        {
            tx.execute(
                "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,?3,?4,1,'/',0,'CF_OP','DEDUCTIBLE_100')",
                params![org_a.as_str(), art_id.as_str(), name, sort_key],
            )?;
        }
        for (lim, art_id, amt) in [
            (&rent_lim, &art_rent, 18_000_000_i64),
            (&other_lim, &art_other, 10_000_000_i64),
        ] {
            tx.execute(
                "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',?3,?3,0,'BLOCKING_ESCALATE')",
                params![org_a.as_str(), lim.as_str(), amt],
            )?;
            tx.execute(
                "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2026-12')",
                params![org_a.as_str(), lim.as_str(), dir_id.as_str(), art_id.as_str()],
            )?;
        }
        let initiator = ActorId::from_parts(1, 0, 1);
        for (req, lim, amt) in [
            (&rent_req, &rent_lim, 18_000_000_i64),
            (&other_req, &other_lim, 10_000_000_i64),
        ] {
            tx.execute(
                "INSERT INTO trs_payment_request(
                    org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,
                    payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,
                    amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,'RUB',?8,5,1,?9,'{}',0,'APPROVED_IN_CALENDAR',0)",
                params![
                    org_a.as_str(),
                    req.as_str(),
                    lim.as_str(),
                    acc_id.as_str(),
                    payee_id.as_str(),
                    initiator.as_str(),
                    PAYEE_ACC20,
                    DAY,
                    amt
                ],
            )?;
        }
        seed_order(
            &tx,
            &org_a,
            &rent_req,
            &acc_id,
            &payee_id,
            18_000_000,
            "ext-rent-r",
            "EXPORTED_FOR_HUMAN_SIGN_IN_BANK",
        )?;
        seed_order(
            &tx,
            &org_a,
            &other_req,
            &acc_id,
            &payee_id,
            10_000_000,
            "ext-other",
            "EXPORTED_FOR_HUMAN_SIGN_IN_BANK",
        )?;
        seed_tx(
            &tx,
            &org_a,
            &row_r,
            &acc_id,
            &imp_id,
            7_000_000,
            "ext-rent-r",
            false,
            "POSTED_SETTLED",
            "slot-r",
            "Rent December 2026",
        )?;
        seed_tx(
            &tx,
            &org_a,
            &row_u,
            &acc_id,
            &imp_id,
            7_000_000,
            "ext-service-u",
            false,
            "POSTED_SETTLED",
            "slot-u",
            "One-off consulting service",
        )?;
        seed_tx(
            &tx,
            &org_a,
            &row_hold,
            &acc_id,
            &imp_id,
            7_000_000,
            "ext-rent-r-hold",
            false,
            "PENDING_HOLD",
            "slot-h",
            "Rent hold",
        )?;
        seed_tx(
            &tx,
            &org_a,
            &row_mut,
            &acc_id,
            &imp_id,
            7_000_000,
            "ext-other",
            true,
            "POSTED_SETTLED",
            "slot-m",
            "Rent mutable",
        )?;
        seed_tx(
            &tx,
            &org_a,
            &row_over,
            &acc_id,
            &imp_id,
            18_000_001,
            "ext-rent-r-over",
            false,
            "POSTED_SETTLED",
            "slot-o",
            "Rent overpay",
        )?;
        tx.commit()?;
    }

    let ctx_a = make_ctx(&org_a, "chief_accountant", "*", 2)?;
    let ctx_b = make_ctx(&org_b, "chief_accountant", "*", 3)?;
    let ctx_restricted = make_ctx(&org_a, "chief_accountant", "dir_only_other", 4)?;

    let mut conn = open_wal(&db_path)?;
    // Access boundaries: foreign org and restricted scope rejected with zero effects.
    let err_org = run_settle(&mut conn, &ctx_b, &rent_req, &row_r, "settle-xorg")
        .await
        .expect_err("foreign org must be denied");
    assert_eq!(err_org.status, 403);
    let err_scope = run_settle(
        &mut conn,
        &ctx_restricted,
        &rent_req,
        &row_r,
        "settle-scope",
    )
    .await
    .expect_err("restricted scope must be denied");
    assert_eq!(err_scope.status, 403);
    assert_eq!(
        read_state(&conn, &org_a, &rent_req, &rent_lim)?,
        ("APPROVED_IN_CALENDAR".into(), 0, "{}".into(), 18_000_000, 0)
    );

    // Z124 negatives: U (same INN, wrong ref), hold, overpay on rent_req; mutable ref on other_req.
    for (bad, key) in [
        (&row_u, "bad-u"),
        (&row_hold, "bad-hold"),
        (&row_over, "bad-over"),
    ] {
        let err = run_settle(&mut conn, &ctx_a, &rent_req, bad, key)
            .await
            .expect_err("invalid debit must fail 422");
        assert_eq!(err.status, 422, "expected 422 for {key}, got {err:?}");
        assert_eq!(
            read_state(&conn, &org_a, &rent_req, &rent_lim)?,
            ("APPROVED_IN_CALENDAR".into(), 0, "{}".into(), 18_000_000, 0)
        );
    }
    let err_mut = run_settle(&mut conn, &ctx_a, &other_req, &row_mut, "bad-mut")
        .await
        .expect_err("mutable provider ref must fail 422");
    assert_eq!(
        err_mut.status, 422,
        "expected 422 for bad-mut, got {err_mut:?}"
    );
    assert_eq!(
        read_state(&conn, &org_a, &other_req, &other_lim)?,
        ("APPROVED_IN_CALENDAR".into(), 0, "{}".into(), 10_000_000, 0)
    );

    // Z123 positive: settle R (7,000,000) -> paid 7M, reserve 11M, consumed 7M, U unlinked.
    let first: Value = serde_json::from_str(
        &run_settle(&mut conn, &ctx_a, &rent_req, &row_r, "settle-r-1").await?,
    )?;
    assert_eq!(first["status"], "PARTIALLY_PAID");
    assert_eq!(
        first["paid"],
        json!({"minor": "7000000", "currency": "RUB"})
    );
    let (state, paid, settled_jcs, reserved, consumed) =
        read_state(&conn, &org_a, &rent_req, &rent_lim)?;
    assert_eq!(
        (state.as_str(), paid, reserved, consumed),
        ("PARTIALLY_PAID", 7_000_000, 11_000_000, 7_000_000)
    );
    let settled_map: Value = serde_json::from_str(&settled_jcs)?;
    assert_eq!(settled_map.as_object().map(serde_json::Map::len), Some(1));
    assert_eq!(settled_map[row_r.as_str()]["minor"], "7000000");
    assert!(settled_map.get(row_u.as_str()).is_none());

    // Simulate lost response and restart: close & reopen file-backed WAL SQLite, measure recovery.
    drop(conn);
    let t0 = Instant::now();
    let mut conn = open_wal(&db_path)?;
    let replay: Value = serde_json::from_str(
        &run_settle(&mut conn, &ctx_a, &rent_req, &row_r, "settle-r-1").await?,
    )?;
    let recovery_secs = t0.elapsed().as_secs_f64();
    eprintln!("B31 SQLite settle recovery_secs={recovery_secs:.6}");
    assert_eq!(replay["status"], "PARTIALLY_PAID");
    assert_eq!(
        replay["paid"],
        json!({"minor": "7000000", "currency": "RUB"})
    );
    assert_eq!(
        read_state(&conn, &org_a, &rent_req, &rent_lim)?,
        (
            "PARTIALLY_PAID".into(),
            7_000_000,
            settled_jcs,
            11_000_000,
            7_000_000
        )
    );

    // Cross-request reuse of R must fail 422 and leave other_req untouched.
    let reuse_err = run_settle(&mut conn, &ctx_a, &other_req, &row_r, "settle-r-reuse")
        .await
        .expect_err("R cannot settle a second request");
    assert_eq!(reuse_err.status, 422);
    assert_eq!(reuse_err.detail, "Statement debit already allocated");
    assert_eq!(
        read_state(&conn, &org_a, &other_req, &other_lim)?,
        ("APPROVED_IN_CALENDAR".into(), 0, "{}".into(), 10_000_000, 0)
    );
    Ok(())
}
