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
use proptest::{prelude::*, test_runner::RngSeed};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;
use aifina_treasury::dedup::{StatementDedupEngine, StatementRow, StatementScope};

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;
type Raw = RawBankStatementEntry;
const DAY1: &str = "2026-04-13";
const DAY2: &str = "2026-04-14";
const DAY3: &str = "2026-04-15";
const ACC: [&str; 3] = [
    "40702810200000000001",
    "40702810200000000002",
    "40702810200000000003",
];

pub(super) struct Fixture {
    pub(super) ctx: TenantCtx,
    pub(super) cid: PaymentId,
    pub(super) account: Account,
    pub(super) j: [JournalEntryId; 2],
}

type DbRes<T> = Result<T, ProblemDetails>;
pub(super) struct Db<'a>(pub(super) SqlTx<'a>, pub(super) &'a Fixture);

impl<'a> Db<'a> {
    pub(super) fn new(tx: &'a rusqlite::Transaction<'a>, f: &'a Fixture) -> Self {
        Self(SqlTx(tx), f)
    }
    pub(super) fn tx(&mut self) -> &mut SqlTx<'a> {
        &mut self.0
    }
    pub(super) async fn load(&mut self, acc: &PrefixedUlid) -> DbRes<Vec<StatementRow>> {
        let args = vec![self.1.ctx.org_id.as_str().into(), acc.as_str().into()];
        rows::load(&mut self.0, &self.1.ctx, "AND account_id=$2", args).await
    }
    pub(super) async fn poll(&mut self, a: &str, p: DateRange, e: Vec<Raw>) -> DbRes<String> {
        import_poll(&mut self.0, &self.1.ctx, &self.1.cid, &batch(a, p, e)).await
    }
}

fn batch(a: &str, period: DateRange, entries: Vec<Raw>) -> RawBankStatementBatch {
    RawBankStatementBatch {
        account20: a.into(),
        period,
        entries,
    }
}

fn ulid(p: &str, n: u64) -> Result<PrefixedUlid, Err> {
    Ok(PrefixedUlid::from_parts(p, 1, 0, n)?)
}

pub(super) fn setup() -> Result<(Connection, Fixture), Err> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let fixture = init_fixture(&mut conn)?;
    Ok((conn, fixture))
}

pub(super) fn setup_file(path: &std::path::Path) -> Result<(Connection, Fixture), Err> {
    let mut conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
    )?;
    let fixture = init_fixture(&mut conn)?;
    Ok((conn, fixture))
}

fn init_fixture(conn: &mut Connection) -> Result<Fixture, Err> {
    let (org_id, cid) = (OrgId::from_parts(1, 0, 1), PaymentId::from_parts(1, 0, 9));
    let (acc, gl, ver) = (ulid("pay", 1)?, ulid("acc", 1)?, ulid("acc", 2)?);
    let j = [
        JournalEntryId::from_parts(1, 0, 11),
        JournalEntryId::from_parts(1, 0, 12),
    ];
    let ctx: TenantCtx = serde_json::from_value(json!({
        "tenantId": "ten_01J00000000000000000000001", "orgId": org_id,
        "actorId": ActorId::generate(), "actorKind": "human", "sessionId": SessionId::generate(),
        "activeRoleId": "standalone_owner", "policyEpoch": 1, "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(), "visibleDirectionIds": "*", "readSensitive": true
    }))?;
    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    let cfg = json!({"bankLedgerAccounts":{acc.as_str():gl.as_str()}}).to_string();
    tx.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Co','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)", params![org_id.as_str(), ctx.tenant_id.as_str(), cfg])?;
    tx.execute("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING", params![ulid("cur", 1)?.as_str()])?;
    tx.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,'51.1','RSBU','active','RUB','2026-01-01')", params![org_id.as_str(), gl.as_str()])?;
    tx.execute("INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) VALUES(?1,?2,1,?3,'51.1','balance','active',1,'{}','/','2026-01-01',1,0)", params![ver.as_str(), org_id.as_str(), gl.as_str()])?;
    tx.execute("INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_1')", params![org_id.as_str(), cid.as_str(), ulid("ext", 1)?.as_str()])?;
    tx.execute("INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')", params![org_id.as_str(), acc.as_str(), cid.as_str(), ACC[0]])?;
    for (idx, jid) in j.iter().enumerate() {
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
        ctx,
        cid,
        account,
        j,
    })
}

fn entry(ext: &str, mut_id: bool, st: Status, credit: bool) -> Result<Raw, Err> {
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

async fn check_chain(
    db: &mut Db<'_>,
    n: u64,
    num: &str,
    range: DateRange,
    split: bool,
) -> TestResult {
    let (d2, d3) = (BusinessDate::parse(DAY2)?, BusinessDate::parse(DAY3)?);
    let acc = Account {
        id: ulid("pay", n)?,
        ..db.1.account
    };
    let (org, cid) = (db.1.ctx.org_id.as_str(), db.1.cid.as_str());
    db.0.0.execute("INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')", params![org, acc.id.as_str(), cid, num])?;
    let mut h0 = entry("h0", false, Status::PendingHold, true)?;
    let mut h1 = entry("h1", false, Status::PendingHold, true)?;
    (h0.sbp_trx_id, h0.settled_rail, h1.booking_date) =
        (Some(format!("rail-{n}")), Some(SettledRail::Sbp), d2);
    db.poll(num, range, vec![h0.clone(), h1.clone()]).await?;
    let seeded = db.load(&acc.id).await?;
    let (mut s0, mut s1) = (h0.clone(), h1);
    (s0.booking_date, s0.status, s1.booking_date, s1.status) =
        (d2, Status::PostedSettled, d3, Status::PostedSettled);
    let seq = if split {
        vec![s1.clone(), h0.clone(), s0.clone()]
    } else {
        vec![s0.clone(), s1.clone()]
    };
    db.poll(num, range, seq.clone()).await?;
    let after = db.load(&acc.id).await?;
    assert_eq!(after.len(), 2);
    for (id, d, s) in [(&seeded[0].id, d2, 1), (&seeded[1].id, d3, 0)] {
        let r = after
            .iter()
            .find(|x| &x.id == id)
            .ok_or("missing promoted row")?;
        assert!(
            r.entry.booking_date == d
                && r.entry.status == Status::PostedSettled
                && r.entry.occurrence_seq == s
        );
    }
    db.poll(num, range, seq).await?;
    db.poll(num, range, vec![s1, s0, h0]).await?;
    assert_eq!(db.load(&acc.id).await?, after);
    Ok(())
}

#[tokio::test]
async fn rows_roundtrip_expired_hold_and_strict_validation() -> TestResult {
    let (conn, f) = setup()?;
    let (imp, oid) = (PaymentId::generate(), f.ctx.org_id.as_str());
    conn.execute("INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,?5,?5)", params![oid, imp.as_str(), f.account.id.as_str(), "a".repeat(64), DAY1])?;
    let scope = StatementScope {
        org: f.ctx.org_id.clone(),
        account: f.account.id.clone(),
    };
    let (mut seq, h) = (50_u64, entry("h-1", false, Status::PendingHold, false)?);
    let mut rows = StatementDedupEngine::merge(&scope, &[], &[h], || {
        seq += 1;
        PaymentId::from_parts(2, 0, seq).into()
    })?;
    StatementDedupEngine::close_day(&scope, BusinessDate::parse(DAY1)?, &mut rows);
    let mut db = Db(SqlTx(&conn), &f);
    rows::save(&mut db.0, &rows[0], &imp).await?;
    let loaded = db.load(&f.account.id).await?;
    assert!(
        loaded == rows
            && loaded[0].expired
            && loaded[0].entry.status == Status::PendingHold
            && !loaded[0].needs_posting()
    );
    let mut cases = vec![rows[0].clone(); 5];
    cases[0].entry.status = Status::PostedSettled;
    cases[1].journal_entry_id = Some(f.j[0].clone());
    cases[2].entry.amount = Money::new(9_999, CurrencyCode::RUB)?;
    cases[3].entry.occurrence_seq = u64::MAX;
    cases[4].entry.is_credit = !cases[4].entry.is_credit;
    for c in &cases {
        assert!(rows::save(&mut db.0, c, &imp).await.is_err());
    }
    let (rid, jid) = (rows[0].id.as_str(), f.j[0].as_str());
    let q1 = "UPDATE bnk_statement_tx SET journal_entry_id=?3 WHERE org_id=?1 AND id=?2";
    let q2 = "UPDATE bnk_statement_tx SET status='UNKNOWN_STATE' WHERE org_id=?1 AND id=?2";
    assert!(conn.execute(q1, params![oid, rid, jid]).is_err());
    assert!(conn.execute(q2, params![oid, rid]).is_err());
    Ok(())
}

#[tokio::test]
async fn import_poll_incremental_tail_replay_twins_and_treasury_shield() -> TestResult {
    let (mut conn, f) = setup()?;
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY2)?)?;
    let a = entry("ext-a", false, Status::PostedSettled, true)?;
    let mut b = entry("ext-b", false, Status::PostedSettled, true)?;
    let c = entry("ext-c", false, Status::PostedSettled, false)?;
    let d = entry("ext-d", false, Status::PostedSettled, true)?;
    let sql_tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Db(SqlTx(&sql_tx), &f);
    db.poll(ACC[0], period, vec![a.clone(), b.clone()]).await?;
    let init = db.load(&f.account.id).await?;
    assert_eq!(init.len(), 2);
    let oid = f.ctx.org_id.as_str();
    let link = "UPDATE bnk_statement_tx SET journal_entry_id=?3 WHERE org_id=?1 AND id=?2";
    for (row, jid) in init.iter().zip(&f.j) {
        sql_tx.execute(link, params![oid, row.id.as_str(), jid.as_str()])?;
    }
    (b.rrn, b.purpose) = (Some("000888".into()), "Enriched B".into());
    db.poll(ACC[0], period, vec![b.clone(), c.clone()]).await?;
    let after = db.load(&f.account.id).await?;
    assert_eq!(after.len(), 3);
    for (i, row) in after.iter().take(2).enumerate() {
        assert!(row.id == init[i].id && row.entry.occurrence_seq == i as u64);
        assert_eq!(row.journal_entry_id.as_ref(), Some(&f.j[i]));
    }
    assert!(after[1].entry.rrn.as_deref() == Some("000888") && after[2].entry.occurrence_seq == 0);
    let q = "SELECT statement_tx_id FROM treasury_shield_incident WHERE org_id=?1";
    let inc_tx: String = sql_tx.query_row(q, [oid], |r| r.get(0))?;
    assert_eq!(inc_tx, after[2].id.as_str());
    for id in [&after[0].id, &after[1].id] {
        assert!(statement_row(&mut db.0, &f.ctx, id).await?.is_some());
    }
    let blocked = statement_row(&mut db.0, &f.ctx, &after[2].id)
        .await
        .expect_err("shield");
    assert!(blocked.detail.contains("IGK_EXTERNAL_VIOLATION"));
    for entries in [vec![c.clone()], vec![a, b.clone(), c]] {
        db.poll(ACC[0], period, entries).await?;
        assert_eq!(db.load(&f.account.id).await?, after);
    }
    db.poll(ACC[0], period, vec![d]).await?;
    let after_d = db.load(&f.account.id).await?;
    assert_eq!((after_d.len(), after_d[3].entry.occurrence_seq), (4, 2));
    let mut bad_amt = b;
    bad_amt.amount = Money::new(55_555, CurrencyCode::RUB)?;
    assert!(db.poll(ACC[0], period, vec![bad_amt]).await.is_err());
    assert_eq!(db.load(&f.account.id).await?, after_d);
    sql_tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn merge_complete_close_day_twins_and_cross_date_hold_promotion() -> TestResult {
    let (mut conn, f) = setup()?;
    let d1 = BusinessDate::parse(DAY1)?;
    let (d2, d3) = (BusinessDate::parse(DAY2)?, BusinessDate::parse(DAY3)?);
    let (day1, range) = (DateRange::new(d1, d1)?, DateRange::new(d1, d3)?);
    let mut t1 = entry("000142", true, Status::PendingHold, true)?;
    let t2 = entry("142", true, Status::PendingHold, true)?;
    let hs = entry("hold-stable", false, Status::PendingHold, true)?;
    let sql_tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut db = Db(SqlTx(&sql_tx), &f);
    let z = WireMoney::new(0, CurrencyCode::RUB);
    let b1 = batch(ACC[0], day1, vec![t1.clone(), t2, hs.clone()]);
    let pairs = [(d1, [z, z])].into();
    merge(&mut db.0, &f.ctx, &f.account, &b1, pairs, None, false).await?;
    let closed = db.load(&f.account.id).await?;
    assert!(closed.len() == 3 && closed.iter().all(|r| r.expired && !r.needs_posting()));
    db.poll(ACC[0], day1, vec![hs]).await?;
    assert_eq!(db.load(&f.account.id).await?, closed);
    check_chain(&mut db, 2, ACC[1], range, false).await?;
    check_chain(&mut db, 3, ACC[2], range, true).await?;
    t1.booking_date = d2;
    assert!(db.poll(ACC[1], range, vec![t1]).await.is_err());
    sql_tx.commit()?;
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1000,
        rng_seed: RngSeed::Fixed(0xA1F1_0A43_0000_0126),
        ..ProptestConfig::default()
    })]
    #[test]
    fn incremental_alignment_property_preserves_twins_ids_and_links(
        k in 1_usize..=3,
        steps in proptest::collection::vec(0_u8..8, 1..8),
    ) {
        use aifina_treasury::dedup::IncrementalPositionMode::Unconfirmed;
        let scope = |n| StatementScope { org: OrgId::from_parts(1, 0, 1), account: ulid("pay", n).expect("account") };
        let (s1, s2) = (scope(101), scope(102));
        let seq = std::cell::Cell::new(0);
        let next = || {
            seq.set(seq.get() + 1);
            PaymentId::from_parts(1, 0, seq.get()).into()
        };
        let inc = |scope: &StatementScope, rows: &[StatementRow], entries: &[Raw]| {
            StatementDedupEngine::merge_incremental(scope, rows, entries, Unconfirmed, next)
        };
        let settled = |id: &str, mutable| entry(id, mutable, Status::PostedSettled, true).expect("entry");
        let mut exp: Vec<_> = (0..k).map(|i| settled(&format!("id-{i}"), false)).collect();
        let s2_twins: Vec<_> = (0..k).map(|i| settled(if i % 2 == 0 { "000142" } else { "142" }, true)).collect();
        let mut rows = inc(&s1, &[], &exp[..k.min(2)]).expect("init").rows;
        rows = StatementDedupEngine::merge(&s2, &rows, &s2_twins, next).expect("s2");
        let journal = JournalEntryId::from_parts(8, 0, 1);
        rows[0].journal_entry_id = Some(journal.clone());

        for op in steps {
            let n1 = rows.iter().filter(|r| r.scope == s1).count();
            match op {
                0 => {
                    let st = usize::from(n1 > 1 && k > 1);
                    let out = inc(&s1, &rows, &exp[st..k]).expect("tail");
                    prop_assert_eq!(out.resolved_ids.len(), k - st);
                    rows = out.rows;
                }
                1 => {
                    let rev: Vec<_> = exp[..n1].iter().rev().cloned().collect();
                    rows = inc(&s1, &rows, &rev).expect("rev").rows;
                }
                2 => {
                    let mut muts = s2_twins[..n1].to_vec();
                    for (m, e) in muts.iter_mut().zip(exp.iter_mut()) {
                        (m.purpose, e.purpose) = ("File".into(), "File".into());
                    }
                    rows = StatementDedupEngine::merge_complete_with_ids(&s1, &rows, &muts, next).expect("file").rows;
                }
                3 => prop_assert_eq!(&inc(&s1, &rows, std::slice::from_ref(&exp[n1 - 1])).expect("rep").rows, &rows),
                4 => prop_assert!(inc(&s1, &rows, &[settled("000142", true)]).is_err()),
                5 => {
                    let mut bad = exp[0].clone();
                    bad.amount = Money::new(bad.amount.minor + 1, CurrencyCode::RUB).expect("m");
                    prop_assert!(inc(&s1, &rows, &[bad]).is_err());
                }
                6 => rows = inc(&s2, &rows, &exp[..k]).expect("s2").rows,
                _ => prop_assert_eq!(&inc(&s1, &rows, &exp[..n1]).expect("full").rows, &rows),
            }
            let r1: Vec<_> = rows.iter().filter(|r| r.scope == s1).collect();
            let s2_len = rows.iter().filter(|r| r.scope == s2).count();
            prop_assert!(r1.len() <= k && s2_len == k && r1[0].journal_entry_id.as_ref() == Some(&journal));
            prop_assert!(r1.iter().enumerate().all(|(i, r)| r.entry.occurrence_seq == i as u64));
        }
    }
}
