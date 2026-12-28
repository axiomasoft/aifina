//! Bank imports and period admission on the SQLite writer transaction.
#![forbid(unsafe_code)]
use base64::{Engine, engine::general_purpose::STANDARD};
use aifina_core::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use aifina_store_sqlite::{
    adapters::{journal, metadata, tax},
    engines::bank::statement::IMPORT,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::journal_fixture::{self, CASH_VERSION, JournalFixture, RECEIVABLE_VERSION};
use zeroize::Zeroizing;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const BANK: &str = "bnk_01J00000000000000000000001";
const GL: &str = "acc_01J00000000000000000000051";
const NUMBER: &str = "12345678901234567890";
const NOW: i64 = 1_800_000_000_000;

struct Fixture {
    host: SqliteLifecycleHost,
    ctx: TenantCtx,
    connection: PaymentId,
    _dir: tempfile::TempDir,
}
impl Fixture {
    async fn new(ccy: &str) -> Test<Self> {
        let dir = tempfile::tempdir()?;
        let host = SqliteLifecycleHost::open(
            dir.path().join("bank.db"),
            &Zeroizing::new([7; 32]),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?;
        let ctx = TenantCtx {
            org_id: OrgId::from_parts(1, 0, 1),
            tenant_id: TenantId::from_parts(1, 0, 2),
            actor_id: ActorId::from_parts(1, 0, 3),
            actor_kind: ActorKind::Human,
            session_id: SessionId::from_parts(1, 0, 4),
            active_role_id: "standalone_owner".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            correlation_id: CommandReceiptId::generate(),
            policy_epoch: 1,
            staff_epoch: 1,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let connection = PaymentId::from_parts(1, 0, 5);
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for spec in aifina_schema_gen::baseline_table_specs() {
            db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
                &spec,
            )?)?;
        }
        aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(db)?;
        journal::apply_journal_migration(db)?;
        tax::migrate(db)?;
        db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
        INSERT INTO _aifina_authority_state VALUES(1,'local');")?;
        let org = ctx.org_id.as_str();
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','ZZ',?3,'LEGAL_ENTITY',1,'ACTIVE',?4)",params![org,ctx.tenant_id.as_str(),ccy,canonicalize_jcs_string(&json!({"bankLedgerAccounts":{(BANK):GL}}))?])?;
        for (code, num) in [("RUB", "643"), ("EUR", "978")] {
            db.execute(
                "INSERT INTO ref_currency VALUES(?1,?2,?3,2,'HALF_EVEN','HALF_EVEN',1)",
                params![PaymentId::generate().as_str(), code, num],
            )?;
        }
        db.execute_batch(&journal_fixture::cash_and_receivable_accounts(org, ccy))?;
        db.execute("INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'bank','local')",[org,connection.as_str()])?;
        db.execute("INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'123456789',?5)",[org,BANK,connection.as_str(),NUMBER,ccy])?;
        tx.commit()?;
        Ok(Self {
            host,
            ctx,
            connection,
            _dir: dir,
        })
    }
    fn import_period(
        &mut self,
        db: &Connection,
        file: &str,
        key: &str,
        start: &str,
        end: &str,
    ) -> Result<String, ProblemDetails> {
        self.ctx.correlation_id = CommandReceiptId::generate();
        let body = json!({"connectionId":self.connection,"format":if file.starts_with('<'){"CAMT"}else{"CLIENT_BANK"},"period":{"start":start,"end":end},"fileBase64":STANDARD.encode(file)});
        tax::command(db, &self.ctx, IMPORT, &body, key, NOW)
    }
    fn import(&mut self, db: &Connection, file: &str, key: &str) -> Result<String, ProblemDetails> {
        self.import_period(db, file, key, "2026-04-14", "2026-04-16")
    }
    fn blocked(&self, db: &Connection) -> Test {
        let e = metadata::dispatch(
            db, &self.ctx, "ledger.period.hard_close",
            &json!({"bookCode":"RSBU","periodDate":"2026-04-30","expectedEpoch":1,"reason":"year end"}),
            "close-request-0001", NOW, false,
        ).err().ok_or("hard close accepted a bank gap")?;
        assert_eq!(
            (e.code.as_str(), e.status),
            ("aifina.ledger.period_close_blocked_by_bank_gap", 409),
            "{e:?}"
        );
        Ok(())
    }
}
fn section(day: &str, open: &str, close: &str) -> String {
    format!(
        "СекцияРасчСчет\nРасчСчет={NUMBER}\nДатаНачала={day}.04.2026\nДатаКонца={day}.04.2026\nНачальныйОстаток={open}\nКонечныйОстаток={close}\nКонецРасчСчет\n"
    )
}
fn statement(body: &str) -> String {
    format!("1CClientBankExchange\nКодировка=UTF-8\n{body}КонецФайла\n")
}
fn balances(db: &Connection) -> Test<Vec<String>> {
    Ok(db.prepare("SELECT printf('%s %s %d %d %d %d %d %d %d %s',balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status) FROM bnk_daily_balance ORDER BY balance_date")?.query_map([],|r|r.get(0))?.collect::<Result<_,_>>()?)
}
fn counts(db: &Connection) -> Test<[i64; 4]> {
    Ok(db.query_row("SELECT (SELECT count(*) FROM bnk_statement_import),(SELECT count(*) FROM bnk_statement_tx),(SELECT count(*) FROM bnk_daily_balance),(SELECT count(*) FROM sync_outbox)",[],|r|Ok([r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?]))?)
}

#[tokio::test]
async fn daily_pairs_retire_only_confirmed_holds_and_replay_refreshes_sealed_gl() -> Test {
    for currency in ["RUB", "EUR"] {
        let mut f = Fixture::new(currency).await?;
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let mut docs = String::new();
        for day in ["14", "15", "16"] {
            docs.push_str(&format!("СекцияДокумент=Поручение\nНомер={day}\nДата={day}.04.2026\nПлательщикСчет={NUMBER}\nСумма={day}.00\nКонецДокумента\n"));
        }
        // FULL-01 (B24): incomplete multi-day files without per-day balances are rejected (422, 0 writes).
        let outer = section("14", "0", "0").replace("ДатаКонца=14", "ДатаКонца=16");
        let err = f
            .import(
                db,
                &statement(&format!("{outer}{docs}")),
                "intraday-holds-01",
            )
            .expect_err("outer-only multi-day period rejected");
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.bank.incomplete_statement_period", 422)
        );
        assert_eq!(counts(db)?, [0, 0, 0, 0]);
        let credit = format!(
            "СекцияДокумент=Поручение\nНомер=1\nДатаПоступило=14.04.2026\nПолучательСчет={NUMBER}\nСумма=2.15\nКонецДокумента\n"
        );
        let sparse = statement(&format!(
            "{}{}{credit}",
            section("14", "0", "2.15"),
            section("16", "2.15", "2.15")
        ));
        let err = f
            .import(db, &sparse, "confirmed-days-sparse")
            .expect_err("missing interior day balance rejected");
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.bank.incomplete_statement_period", 422)
        );
        assert_eq!(counts(db)?, [0, 0, 0, 0]);
        // Seed prior intraday PENDING_HOLD rows (e.g. from incremental poll), leaving day 15 open.
        db.execute(
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
             VALUES(?1,?2,?3,?4,'2026-04-14','2026-04-16')",
            params![f.ctx.org_id.as_str(), "imp_01J00000000000000000000001", BANK, "d".repeat(64)],
        )?;
        let scope = aifina_treasury::dedup::StatementScope {
            org: f.ctx.org_id.clone(),
            account: BANK.parse()?,
        };
        let ccy: CurrencyCode = currency.parse()?;
        for (n, day, minor) in [
            (1_u64, "2026-04-14", 1400_i64),
            (2, "2026-04-15", 1500),
            (3, "2026-04-16", 1600),
        ] {
            let entry = aifina_ports::RawBankStatementEntry {
                external_entry_id: String::new(),
                provider_tx_id_mutable: false,
                rrn: None,
                sbp_trx_id: None,
                settled_rail: None,
                status: aifina_ports::BankStatementEntryStatus::PendingHold,
                booking_date: BusinessDate::parse(day)?,
                amount: Money::new(minor, ccy)?,
                is_credit: false,
                counterparty_name: "vendor".into(),
                counterparty_inn: String::new(),
                purpose: "hold".into(),
                occurrence_seq: 0,
            };
            let fp = aifina_treasury::dedup::econ_fp_sha256(&scope, &entry)?;
            let slot = format!("{fp}:0");
            db.execute(
                "INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
                 VALUES(?1,?2,?3,'imp_01J00000000000000000000001',?4,?5,?6,0,0,?7,0,?8,'PENDING_HOLD','vendor','','hold')",
                params![f.ctx.org_id.as_str(), PaymentId::from_parts(1, 0, 100 + n).as_str(), BANK, day, minor, currency, fp, slot],
            )?;
        }
        assert_eq!(counts(db)?, [1, 3, 0, 0]);
        // Import day 14 and day 16 individually with full single-day balance pairs; day 15 stays PENDING_HOLD.
        let file14 = statement(&format!("{}{credit}", section("14", "0", "2.15")));
        let response14 =
            f.import_period(db, &file14, "confirmed-day-14", "2026-04-14", "2026-04-14")?;
        let file16 = statement(&section("16", "2.15", "2.15"));
        let _ = f.import_period(db, &file16, "confirmed-day-16", "2026-04-16", "2026-04-16")?;
        assert_eq!(counts(db)?, [3, 4, 2, 2]);
        let statuses=db.prepare("SELECT booking_date || ' ' || status FROM bnk_statement_tx ORDER BY booking_date,status")?.query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
        assert_eq!(
            statuses,
            [
                "2026-04-14 EXPIRED_HOLD",
                "2026-04-14 POSTED_SETTLED",
                "2026-04-15 PENDING_HOLD",
                "2026-04-16 EXPIRED_HOLD"
            ]
        );
        assert_eq!(
            balances(db)?,
            [
                format!("2026-04-14 {currency} 0 215 0 215 0 0 215 GAP_DETECTED"),
                format!("2026-04-16 {currency} 215 0 0 215 0 0 215 GAP_DETECTED")
            ]
        );
        f.blocked(db)?;
        tx.commit()?;
        let tx = f.host.begin_immediate_write().await?;
        let db = tx.conn()?;
        let id = JournalEntryId::from_parts(1, 0, 7);
        let mut posting = JournalFixture::new(
            f.ctx.org_id.as_str(),
            f.ctx.actor_id.as_str(),
            id.as_str(),
            "2026-04-14",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        posting.statutory = true;
        posting.currency = currency;
        posting.amount = 215;
        db.execute_batch(&posting.sql()?.complete())?;
        let replay14 =
            f.import_period(db, &file14, "confirmed-days-02", "2026-04-14", "2026-04-14")?;
        let _ = f.import_period(db, &file16, "confirmed-days-03", "2026-04-16", "2026-04-16")?;
        assert_eq!(
            serde_json::from_str::<Value>(&response14)?["imports"],
            serde_json::from_str::<Value>(&replay14)?["imports"]
        );
        assert_eq!(counts(db)?, [3, 4, 2, 4]);
        // Day 14 is now RECONCILED; day 16 is intentionally held back across missing day 15
        // (DATE_GAP_MISSING_PAIR / Z121) until day 15 receives a complete balance pair.
        assert_eq!(
            balances(db)?,
            [
                format!("2026-04-14 {currency} 0 215 0 215 215 0 0 RECONCILED"),
                format!("2026-04-16 {currency} 215 0 0 215 0 0 215 GAP_DETECTED")
            ]
        );
        // Supplying day 15's confirmed pair retires its hold and lets replay16 reconcile day 16.
        let file15 = statement(&section("15", "2.15", "2.15"));
        let _ = f.import_period(db, &file15, "confirmed-day-15", "2026-04-15", "2026-04-15")?;
        let _ = f.import_period(db, &file16, "confirmed-days-04", "2026-04-16", "2026-04-16")?;
        assert_eq!(counts(db)?, [4, 4, 3, 6]);
        assert_eq!(
            balances(db)?,
            [
                format!("2026-04-14 {currency} 0 215 0 215 215 0 0 RECONCILED"),
                format!("2026-04-15 {currency} 215 0 0 215 215 0 0 RECONCILED"),
                format!("2026-04-16 {currency} 215 0 0 215 215 0 0 RECONCILED")
            ]
        );
        f.import_period(
            db,
            &file14.replace("НачальныйОстаток=0", "НачальныйОстаток=1"),
            "corrected-days-01",
            "2026-04-14",
            "2026-04-14",
        )?;
        assert_eq!(counts(db)?, [5, 4, 3, 7]);
        assert_eq!(
            balances(db)?[0],
            format!("2026-04-14 {currency} 100 215 0 215 215 100 0 GAP_DETECTED")
        );
        f.blocked(db)?;
        tx.commit()?;
    }
    Ok(())
}

#[tokio::test]
async fn invalid_evidence_and_unavailable_mappings_have_no_effects() -> Test {
    let mut f = Fixture::new("RUB").await?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let first = section("14", "0", "0");
    let last = section("16", "0", "0");
    for bad in [
        last.replace("КонечныйОстаток=0\n", ""),
        section("17", "0", "0"),
        section("15", "1", "1"),
        section("16", "0", "10000000000000"),
        last.replace("РасчСчет=", "Валюта=EUR\nРасчСчет="),
    ] {
        let err = f
            .import(
                db,
                &statement(&format!("{first}{bad}")),
                "invalid-pairs-001",
            )
            .expect_err("invalid balance");
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.bank.invalid_statement", 422),
            "{err:?}"
        );
        assert_eq!(counts(db)?, [0; 4]);
    }
    db.execute("INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES('acc_01J00000000000000000000052',?1,1,'52','active','EUR','2026-01-01')",[f.ctx.org_id.as_str()])?;
    let foreign = OrgId::from_parts(1, 0, 9);
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Other','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[foreign.as_str(),f.ctx.tenant_id.as_str()])?;
    db.execute("INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES('acc_01J00000000000000000000099',?1,1,'51','active','RUB','2026-01-01')",[foreign.as_str()])?;
    for (mapping, detail) in [
        (json!({}), "missing bank ledger mapping"),
        (
            json!({(BANK):GL,"bnk_01J00000000000000000000002":GL}),
            "shared bank ledger mapping",
        ),
        (
            json!({(BANK):"acc_01J00000000000000000000052"}),
            "unavailable bank ledger account",
        ),
        (
            json!({(BANK):"acc_01J00000000000000000000099"}),
            "unavailable bank ledger account",
        ),
    ] {
        db.execute(
            "UPDATE core_organization SET settings=?1 WHERE id=?2",
            params![
                canonicalize_jcs_string(&json!({"bankLedgerAccounts":mapping}))?,
                f.ctx.org_id.as_str()
            ],
        )?;
        let err = f
            .import(db, &statement(&first), "invalid-mapping-01")
            .expect_err("invalid mapping");
        assert_eq!(
            (err.code.as_str(), err.status, err.detail.as_str()),
            ("aifina.validation.invalid_payload", 422, detail)
        );
        assert_eq!(counts(db)?, [0; 4]);
    }
    tx.commit()?;
    Ok(())
}
#[tokio::test]
async fn legacy_digest_and_adjacent_stored_day_are_preserved() -> Test {
    let mut f = Fixture::new("RUB").await?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    f.import(
        db,
        &statement(&section("14", "0", "0")),
        "legacy-single-001",
    )?;
    let digest: String =
        db.query_row("SELECT source_sha256 FROM bnk_statement_import", [], |r| {
            r.get(0)
        })?;
    assert_eq!(
        digest,
        "9620e1c8e0e6d901a1384109f74e87bc25ac8a1375d8ce5af44c0ae17d1973b6"
    );
    let err = f
        .import(db, &statement(&section("15", "1", "1")), "adjacent-day-001")
        .expect_err("continuity");
    assert_eq!(
        (err.code.as_str(), err.status),
        ("aifina.bank.invalid_request", 422)
    );
    assert_eq!(counts(db)?, [1, 0, 1, 1]);
    Ok(())
}

#[tokio::test]
async fn camt_interior_day_accepts_only_complete_matching_evidence() -> Test {
    let mut f = Fixture::new("EUR").await?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let bal = |kind: &str| {
        format!(
            r#"<Bal><Tp><CdOrPrtry><Cd>{kind}</Cd></CdOrPrtry></Tp><Amt Ccy="EUR">1.23</Amt><CdtDbtInd>DBIT</CdtDbtInd><Dt><Dt>2026-04-15</Dt></Dt></Bal>"#
        )
    };
    let pair = format!("{}{}", bal("OPBD"), bal("CLBD"));
    let file = |body: &str| {
        format!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt><Acct><Id><Othr><Id>{NUMBER}</Id></Othr></Id></Acct>{body}</Stmt></BkToCstmrStmt></Document>"#
        )
    };
    for bad in [
        bal("CLBD"),
        pair.replace("EUR", "RUB"),
        pair.replacen("EUR", "RUB", 1),
        pair.replace("04-15", "04-17"),
        format!("{pair}{pair}"),
    ] {
        let e = f
            .import(db, &file(&bad), "reject-camt-0001")
            .expect_err("invalid CAMT");
        assert_eq!(
            (e.code.as_str(), e.status),
            ("aifina.bank.invalid_statement", 422)
        );
        assert_eq!(counts(db)?, [0; 4]);
    }
    // FULL-01 (B24): a multi-day period (14..16) with only day 15 balance is rejected before merge.
    let e = f
        .import(db, &file(&pair), "incomplete-camt-001")
        .expect_err("incomplete multi-day CAMT period rejected");
    assert_eq!(
        (e.code.as_str(), e.status),
        ("aifina.bank.incomplete_statement_period", 422)
    );
    assert_eq!(counts(db)?, [0; 4]);
    // Single-day period (15..15) with complete OPBD/CLBD pair succeeds.
    f.import_period(
        db,
        &file(&pair),
        "interior-day-001",
        "2026-04-15",
        "2026-04-15",
    )?;
    assert_eq!(counts(db)?, [1, 0, 1, 1]);
    assert_eq!(
        balances(db)?,
        ["2026-04-15 EUR -123 0 0 -123 0 0 -123 GAP_DETECTED"]
    );
    // A balance-less hold-only CAMT file is refused in complete mode (FULL-01).
    let hold = r#"<Ntry><Amt Ccy="EUR">1.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts>PDNG</Sts><BookgDt><Dt>2026-04-15</Dt></BookgDt></Ntry>"#;
    let e = f
        .import_period(
            db,
            &file(hold),
            "late-hold-000001",
            "2026-04-15",
            "2026-04-15",
        )
        .expect_err("balance-less CAMT hold rejected in complete mode");
    assert_eq!(
        (e.code.as_str(), e.status),
        ("aifina.bank.incomplete_statement_period", 422)
    );
    assert_eq!(counts(db)?, [1, 0, 1, 1]);
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn outer_totals_bind_source_without_creating_daily_rows() -> Test {
    let mut f = Fixture::new("RUB").await?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    // FULL-01 (B24): unbacked multi-day outer sections are rejected before merge (0 rows written).
    let outer = section("14", "1", "1").replace("ДатаКонца=14", "ДатаКонца=16");
    let err = f
        .import(db, &statement(&outer), "outer-import-001")
        .expect_err("unbacked multi-day outer section rejected");
    assert_eq!(
        (err.code.as_str(), err.status),
        ("aifina.bank.incomplete_statement_period", 422)
    );
    assert_eq!(counts(db)?, [0; 4]);
    // Complete single-day sections preserve idempotent replay and corrected-evidence updates.
    for (key, n, expected, outbox) in [
        ("single-import-001", "1", 1, 1),
        ("single-import-002", "1", 1, 2),
        ("single-import-003", "2", 2, 3),
    ] {
        let body = section("14", n, n);
        f.import_period(db, &statement(&body), key, "2026-04-14", "2026-04-14")?;
        assert_eq!(counts(db)?, [expected, 0, 1, outbox]);
    }
    tx.commit()?;
    Ok(())
}
