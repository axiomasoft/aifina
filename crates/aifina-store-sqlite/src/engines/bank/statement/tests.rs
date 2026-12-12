use super::{Account, import_poll, merge, rows, statement_row};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, JournalEntryId, Money, OrgId,
    PaymentId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, WireMoney,
};
use aifina_ports::{
    BankStatementEntryStatus as Status, RawBankStatementBatch, RawBankStatementEntry,
    bank::SettledRail,
};
use aifina_treasury::dedup::{StatementDedupEngine, StatementRow, StatementScope};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const DAY1: &str = "2026-04-13";
const DAY2: &str = "2026-04-14";
const ACC1: &str = "40702810200000000001";
const ACC2: &str = "40702810200000000002";

struct Fixture {
    conn: Connection,
    ctx: TenantCtx,
    cid: PaymentId,
    account: Account,
    org_id: OrgId,
    j1: JournalEntryId,
    j2: JournalEntryId,
}

type DbRes<T> = Result<T, ProblemDetails>;
struct Db<'a> {
    tx: SqlTx<'a>,
    ctx: &'a TenantCtx,
    cid: &'a PaymentId,
}

impl<'a> Db<'a> {
    fn new(conn: &'a Connection, ctx: &'a TenantCtx, cid: &'a PaymentId) -> Self {
        Self {
            tx: SqlTx(conn),
            ctx,
            cid,
        }
    }
    async fn load(&mut self, acc: &PrefixedUlid) -> DbRes<Vec<StatementRow>> {
        let args = vec![self.ctx.org_id.as_str().into(), acc.as_str().into()];
        rows::load(&mut self.tx, self.ctx, "AND account_id=$2", args).await
    }
    async fn poll(
        &mut self,
        a20: &str,
        p: DateRange,
        entries: Vec<RawBankStatementEntry>,
    ) -> DbRes<String> {
        let b = RawBankStatementBatch {
            account20: a20.into(),
            period: p,
            entries,
        };
        import_poll(&mut self.tx, self.ctx, self.cid, &b).await
    }
    async fn merge(
        &mut self,
        acc: &Account,
        a20: &str,
        p: DateRange,
        entries: Vec<RawBankStatementEntry>,
        close: Option<&[WireMoney; 2]>,
        full: bool,
    ) -> DbRes<PaymentId> {
        let b = RawBankStatementBatch {
            account20: a20.into(),
            period: p,
            entries,
        };
        merge(&mut self.tx, self.ctx, acc, &b, close, full).await
    }
    async fn row(&mut self, id: &PrefixedUlid) -> DbRes<Option<StatementRow>> {
        statement_row(&mut self.tx, self.ctx, id).await
    }
}

fn ulid(p: &str, n: u64) -> Result<PrefixedUlid, Box<dyn std::error::Error>> {
    Ok(PrefixedUlid::from_parts(p, 1, 0, n)?)
}

fn setup() -> Result<Fixture, Box<dyn std::error::Error>> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let (org_id, cid) = (OrgId::from_parts(1, 0, 1), PaymentId::from_parts(1, 0, 9));
    let (acc, gl, ver, igk) = (
        ulid("pay", 1)?,
        ulid("acc", 1)?,
        ulid("acc", 2)?,
        ulid("ext", 1)?,
    );
    let (j1, j2) = (
        JournalEntryId::from_parts(1, 0, 11),
        JournalEntryId::from_parts(1, 0, 12),
    );
    let ctx: TenantCtx = serde_json::from_value(json!({
        "tenantId": "ten_01J00000000000000000000001", "orgId": org_id,
        "actorId": ActorId::generate(), "actorKind": "human", "sessionId": SessionId::generate(),
        "activeRoleId": "standalone_owner", "policyEpoch": 1, "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(), "visibleDirectionIds": "*", "readSensitive": true
    }))?;
    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    let cfg = json!({"bankLedgerAccounts":{acc.as_str():gl.as_str()}}).to_string();
    tx.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Co','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)", params![org_id.as_str(), ctx.tenant_id.as_str(), cfg])?;
    tx.execute("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING", params![ulid("cur", 1)?.as_str()])?;
    tx.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,'51.1','RSBU','active','RUB','2026-01-01')", params![org_id.as_str(), gl.as_str()])?;
    tx.execute("INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) VALUES(?1,?2,1,?3,'51.1','balance','active',1,'{}','/','2026-01-01',1,0)", params![ver.as_str(), org_id.as_str(), gl.as_str()])?;
    tx.execute("INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_1')", params![org_id.as_str(), cid.as_str(), igk.as_str()])?;
    tx.execute("INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')", params![org_id.as_str(), acc.as_str(), cid.as_str(), ACC1])?;
    for (idx, jid) in [&j1, &j2].into_iter().enumerate() {
        let base = u64::try_from(idx * 2 + 1)?;
        tx.execute("INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code) VALUES(?1,?2,1,?1,'RSBU',?3,'2026-04',1,'seed','regular',0,'usr_01','RUB','IDENTICAL')", params![jid.as_str(), org_id.as_str(), DAY1])?;
        for (ln, side) in [(1_i64, "debit"), (2_i64, "credit")] {
            let lid = ulid("jrn", base + u64::try_from(ln)?)?;
            tx.execute("INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code) VALUES(?1,?2,1,?3,'RSBU',?4,?5,?6,100,'RUB',100,0,0,0,0,'IDENTICAL')", params![lid.as_str(), org_id.as_str(), jid.as_str(), ln, side, ver.as_str()])?;
        }
        tx.execute("INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,1,'usr_01')", params![org_id.as_str(), jid.as_str()])?;
    }
    tx.commit()?;
    let account = Account {
        id: acc,
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    Ok(Fixture {
        conn,
        ctx,
        cid,
        account,
        org_id,
        j1,
        j2,
    })
}

fn entry(
    ext: &str,
    mut_id: bool,
    st: Status,
    credit: bool,
) -> Result<RawBankStatementEntry, Box<dyn std::error::Error>> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: mut_id,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status: st,
        booking_date: BusinessDate::parse(DAY1)?,
        amount: Money::new(10_000, CurrencyCode::RUB)?,
        is_credit: credit,
        counterparty_name: "Supplier".into(),
        counterparty_inn: "7707083893".into(),
        purpose: "Contract payment".into(),
        occurrence_seq: 0,
    })
}

fn check_row(r: &StatementRow, id: &PrefixedUlid, seq: u64, j: Option<&JournalEntryId>) {
    assert_eq!(
        (&r.id, r.entry.occurrence_seq, r.journal_entry_id.as_ref()),
        (id, seq, j)
    );
}

fn check_state(rows: &[StatementRow], id: &PrefixedUlid, d: BusinessDate, st: Status, seq: u64) {
    let r = rows.iter().find(|x| &x.id == id).expect("row");
    assert_eq!(
        (r.entry.booking_date, r.entry.status, r.entry.occurrence_seq),
        (d, st, seq)
    );
}

#[tokio::test]
async fn rows_roundtrip_expired_hold_and_strict_validation() -> TestResult {
    let f = setup()?;
    let imp = PaymentId::generate();
    f.conn.execute("INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,?5,?5)", params![f.org_id.as_str(), imp.as_str(), f.account.id.as_str(), "a".repeat(64), DAY1])?;
    let scope = StatementScope {
        org: f.org_id.clone(),
        account: f.account.id.clone(),
    };
    let (mut seq, h) = (50_u64, entry("h-1", false, Status::PendingHold, false)?);
    let mut rows = StatementDedupEngine::merge(&scope, &[], &[h], &mut || {
        seq += 1;
        PaymentId::from_parts(2, 0, seq).into()
    })?;
    StatementDedupEngine::close_day(&scope, BusinessDate::parse(DAY1)?, &mut rows);
    let mut db = Db::new(&f.conn, &f.ctx, &f.cid);
    rows::save(&mut db.tx, &rows[0], &imp).await?;
    let loaded = db.load(&f.account.id).await?;
    assert_eq!(loaded, rows);
    assert!(
        loaded[0].expired
            && loaded[0].entry.status == Status::PendingHold
            && !loaded[0].needs_posting()
    );
    let mut cases = vec![rows[0].clone(); 5];
    cases[0].entry.status = Status::PostedSettled;
    cases[1].journal_entry_id = Some(f.j1.clone());
    cases[2].entry.amount = Money::new(9_999, CurrencyCode::RUB)?;
    cases[3].entry.occurrence_seq = u64::MAX;
    cases[4].entry.is_credit = !cases[4].entry.is_credit;
    for c in &cases {
        assert!(rows::save(&mut db.tx, c, &imp).await.is_err());
    }
    let (oid, rid, jid) = (f.org_id.as_str(), rows[0].id.as_str(), f.j1.as_str());
    let s1 = "UPDATE bnk_statement_tx SET journal_entry_id=?3 WHERE org_id=?1 AND id=?2";
    let s2 = "UPDATE bnk_statement_tx SET status='UNKNOWN_STATE' WHERE org_id=?1 AND id=?2";
    let (q1, q2) = (
        f.conn.execute(s1, params![oid, rid, jid]),
        f.conn.execute(s2, params![oid, rid]),
    );
    assert!(q1.is_err() && q2.is_err());
    Ok(())
}

#[tokio::test]
async fn import_poll_incremental_tail_replay_twins_and_treasury_shield() -> TestResult {
    let mut f = setup()?;
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY2)?)?;
    let a = entry("ext-a", false, Status::PostedSettled, true)?;
    let mut b = entry("ext-b", false, Status::PostedSettled, true)?;
    let c = entry("ext-c", false, Status::PostedSettled, false)?;
    let d = entry("ext-d", false, Status::PostedSettled, true)?;
    let sql_tx = f
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Db::new(&sql_tx, &f.ctx, &f.cid);
    db.poll(ACC1, period, vec![a.clone(), b.clone()]).await?;
    let init = db.load(&f.account.id).await?;
    assert_eq!(init.len(), 2);
    let link = "UPDATE bnk_statement_tx SET journal_entry_id=?3 WHERE org_id=?1 AND id=?2";
    for (row, jid) in init.iter().zip([&f.j1, &f.j2]) {
        sql_tx.execute(
            link,
            params![f.org_id.as_str(), row.id.as_str(), jid.as_str()],
        )?;
    }
    (b.rrn, b.purpose) = (Some("000888".into()), "Enriched B".into());
    db.poll(ACC1, period, vec![b.clone(), c.clone()]).await?;
    let after = db.load(&f.account.id).await?;
    assert_eq!(after.len(), 3);
    check_row(&after[0], &init[0].id, 0, Some(&f.j1));
    check_row(&after[1], &init[1].id, 1, Some(&f.j2));
    assert_eq!(after[1].entry.rrn.as_deref(), Some("000888"));
    assert_eq!(after[2].entry.occurrence_seq, 0);

    let inc_q = "SELECT statement_tx_id FROM treasury_shield_incident WHERE org_id=?1";
    let inc_tx: String = sql_tx.query_row(inc_q, [f.org_id.as_str()], |r| r.get(0))?;
    assert_eq!(inc_tx, after[2].id.as_str());
    assert!(db.row(&after[0].id).await?.is_some() && db.row(&after[1].id).await?.is_some());
    let blocked = db.row(&after[2].id).await.expect_err("shield");
    assert!(blocked.detail.contains("IGK_EXTERNAL_VIOLATION"));

    for entries in [vec![c.clone()], vec![a, b.clone(), c]] {
        db.poll(ACC1, period, entries).await?;
        assert_eq!(db.load(&f.account.id).await?, after);
    }
    db.poll(ACC1, period, vec![d]).await?;
    let after_d = db.load(&f.account.id).await?;
    assert_eq!((after_d.len(), after_d[3].entry.occurrence_seq), (4, 2));

    let mut bad_amt = b;
    bad_amt.amount = Money::new(55_555, CurrencyCode::RUB)?;
    assert!(db.poll(ACC1, period, vec![bad_amt]).await.is_err());
    assert_eq!(db.load(&f.account.id).await?, after_d);
    sql_tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn merge_complete_close_day_twins_and_cross_date_hold_promotion() -> TestResult {
    let mut f = setup()?;
    let (d1, d2) = (BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY2)?);
    let (day1, range) = (DateRange::new(d1, d1)?, DateRange::new(d1, d2)?);
    let t1 = entry("000142", true, Status::PendingHold, true)?;
    let t2 = entry("142", true, Status::PendingHold, true)?;
    let hs = entry("hold-stable", false, Status::PendingHold, true)?;
    let sql_tx = f
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Db::new(&sql_tx, &f.ctx, &f.cid);
    let z = WireMoney::new(0, CurrencyCode::RUB);
    let cm = [z, z];
    let init_b = vec![t1.clone(), t2, hs.clone()];
    db.merge(&f.account, ACC1, day1, init_b, Some(&cm), true)
        .await?;
    let closed = db.load(&f.account.id).await?;
    assert!(closed.len() == 3 && closed.iter().all(|r| r.expired && !r.needs_posting()));
    db.poll(ACC1, day1, vec![hs]).await?;
    assert_eq!(db.load(&f.account.id).await?, closed);

    let acc2 = Account {
        id: ulid("pay", 2)?,
        ..f.account
    };
    sql_tx.execute("INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')", params![f.org_id.as_str(), acc2.id.as_str(), f.cid.as_str(), ACC2])?;
    let mut h0 = entry("hold-0", false, Status::PendingHold, true)?;
    (h0.sbp_trx_id, h0.settled_rail) = (Some("rail-h0".into()), Some(SettledRail::Sbp));
    let h1 = entry("hold-1", false, Status::PendingHold, true)?;
    db.merge(&acc2, ACC2, day1, vec![h0.clone(), h1], None, false)
        .await?;
    let seeded = db.load(&acc2.id).await?;
    (h0.booking_date, h0.status) = (d2, Status::PostedSettled);
    db.merge(&acc2, ACC2, range, vec![h0], None, false).await?;
    let after = db.load(&acc2.id).await?;
    assert_eq!(after.len(), 2);
    check_state(&after, &seeded[0].id, d2, Status::PostedSettled, 0);
    check_state(&after, &seeded[1].id, d1, Status::PendingHold, 1);
    assert!(
        db.merge(&acc2, ACC2, day1, vec![t1], None, false)
            .await
            .is_err()
    );
    sql_tx.commit()?;
    Ok(())
}
