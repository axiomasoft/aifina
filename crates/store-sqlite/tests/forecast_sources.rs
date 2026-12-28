//! Forecast evidence through the production SQLite command and query adapters.
#![forbid(unsafe_code)]
#[path = "forecast_sources/cockpit_adapter.rs"]
mod cockpit_adapter;
#[path = "forecast_sources/commitments.rs"]
mod commitments;
#[path = "forecast_sources/completeness_and_lineage.rs"]
mod completeness_and_lineage;
#[path = "forecast_sources/key_dates.rs"]
mod key_dates;
use aifina_core::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use aifina_store_sqlite::{
    adapters::{journal, tax},
    standalone_db_opener::{DeviceProfile, LocalImmediateTx, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    document_scenario::Call,
    journal_fixture::{self, JournalFixture},
};
use aifina_treasury::adapters::sql::forecast::{GENERATE, VIEW};
use zeroize::Zeroizing;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const NOW: i64 = 1_800_000_000_000;
const JUNE: &str = "2026-06-05";
const SAT: &str = "2026-06-06";
const MON: &str = "2026-06-08";
const JUR: &str = "jur_01J00000000000000000000001";
const BANK: &str = "bnk_01J00000000000000000000001";

struct Fixture {
    tx: LocalImmediateTx,
    ctx: TenantCtx,
    call: Call,
    host: SqliteLifecycleHost,
    _dir: tempfile::TempDir,
}
impl Fixture {
    async fn new(day: &str) -> Test<Self> {
        let dir = tempfile::tempdir()?;
        let host = SqliteLifecycleHost::open(
            dir.path().join("forecast.db"),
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
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        for spec in aifina_schema_gen::baseline_table_specs() {
            db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
                &spec,
            )?)?;
        }
        aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(db)?;
        journal::apply_journal_migration(db)?;
        aifina_store_sqlite::apply_settlement_migration(db)?;
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",params![ctx.org_id.as_str(),ctx.tenant_id.as_str(),
            canonicalize_jcs_string(&json!({"bankLedgerAccounts":{(BANK):"acc_01J00000000000000000000051"}}))?])?;
        db.execute("INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
            VALUES(?1,1,'2026-01-01',1,'COUNTRY','RU','/RU','{}')",[JUR])?;
        db.execute_batch(&journal_fixture::cash_and_receivable_accounts(
            ctx.org_id.as_str(),
            "RUB",
        ))?;
        let call = Call::new(
            GENERATE,
            "cash",
            json!({"asOfDay":day,"currency":"RUB","horizonDays":30}),
        );
        Ok(Self {
            tx,
            ctx,
            call,
            host,
            _dir: dir,
        })
    }
    fn org(&self) -> &str {
        self.ctx.org_id.as_str()
    }
    fn db(&self) -> Test<&Connection> {
        Ok(self.tx.conn()?)
    }
    fn command(&self, db: &Connection) -> Result<String, ProblemDetails> {
        tax::command(
            db,
            &self.ctx,
            self.call.key,
            &self.call.body,
            &self.call.idempotency,
            NOW,
        )
    }
    async fn snapshot(self) -> Test<Value> {
        self.command(self.db()?)?;
        self.tx.commit()?;
        let reader = self.host.begin_immediate_write().await?;
        let page = tax::query(reader.conn()?, &self.ctx, VIEW, &self.call.body, NOW)?;
        assert_eq!(
            page.data["dailySeries"]
                .as_array()
                .ok_or("missing daily series")?
                .len(),
            30
        );
        Ok(page.data)
    }
    fn reject(self, code: &str, status: u16) -> Test {
        let error = self
            .command(self.db()?)
            .err()
            .ok_or("generation unexpectedly succeeded")?;
        if code == "aifina.tax.storage_error" {
            assert!(error.detail.contains("integer overflow"), "{error:?}");
        }
        assert_eq!(
            (error.code.as_str(), error.status),
            (code, status),
            "{error:?}"
        );
        let counts:(i64,i64)=self.db()?.query_row("SELECT (SELECT COUNT(*) FROM trs_cash_forecast_snap),(SELECT COUNT(*) FROM sync_outbox)",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(counts, (0, 0));
        self.tx.commit()?;
        Ok(())
    }
    fn obligation(&self, n: u64, date: &str, amount: i64) -> Test {
        self.db()?.prepare_cached("INSERT INTO tax_obligation(org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id)
            VALUES(?1,?2,1,'VAT','2026',?3,?4,'ACCRUED',?5)")?.execute(params![self.org(),source("tax",n)?,date,amount,source("rul",n)?])?;
        Ok(())
    }
    fn calendar(&self, day: &str, kind: &str) -> Test {
        self.db()?.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
            VALUES(?1,?2,1,?3,1,?3,?4,CAST(substr(?3,1,4) AS INTEGER),?5)",params![PrefixedUlid::generate("cal")?.as_str(),JUR,day,kind,source("src",1)?])?;
        Ok(())
    }
}
fn source(prefix: &str, n: u64) -> Test<String> {
    Ok(PrefixedUlid::from_parts(prefix, 1, 0, n)?.to_string())
}
fn money(minor: &str) -> Value {
    json!({"minor":minor,"currency":"RUB"})
}
fn trace(s: &Value, expected: &[(&str, &str, &str, &str)]) -> Test {
    let rows = s["drilldownTrace"].as_array().ok_or("missing evidence")?;
    let expected_has_bank = expected.iter().any(|(id, _, _, _)| *id == BANK);
    let filtered: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            expected_has_bank
                || !(row["sourceId"] == BANK
                    && row["reason"] == "operating_cash"
                    && row["contribution"]["p50"] == money("0"))
        })
        .collect();
    assert_eq!(filtered.len(), expected.len(), "{filtered:?}");
    for (row, (id, reason, date, minor)) in filtered.iter().zip(expected) {
        assert_eq!(
            *row,
            &json!({"sourceId":id,"reason":reason,"day":date,
            "contribution":{"p10":money(minor),"p50":money(minor),"p90":money(minor)}})
        );
    }
    Ok(())
}

#[tokio::test]
async fn statutory_overrides_and_year_rollover() -> Test {
    let f = Fixture::new("2026-12-15").await?;
    f.bank_zero("2026-12-15")?;
    for (date, kind) in [
        ("2026-12-26", "WORKING"),
        ("2026-12-28", "HOLIDAY"),
        ("2026-12-29", "SHORTENED"),
        ("2026-12-30", "PRE_HOLIDAY"),
        ("2026-12-31", "NON_WORKING"),
        ("2027-01-01", "HOLIDAY"),
        ("2027-01-02", "WEEKEND"),
        ("2027-01-03", "WEEKEND"),
        ("2027-01-04", "WORKDAY"),
    ] {
        f.calendar(date, kind)?;
    }
    // Historical, future and superseded rows would all be invalid if selected.
    f.db()?.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,valid_to,recorded_at,cal_date,day_kind,year,legal_source_id,superseded_by_id,superseded_at)
        SELECT ?1,jurisdiction_id,1,'2026-01-01',NULL,1,cal_date,'UNKNOWN',2026,legal_source_id,id,2 FROM ref_production_calendar WHERE cal_date='2026-12-26'",[source("cal",1)?])?;
    f.db()?.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,valid_to,recorded_at,cal_date,day_kind,year,legal_source_id)
        VALUES(?1,?2,1,'2026-01-01','2026-12-26',1,'2026-12-26','UNKNOWN',2026,?3),
        (?4,?2,1,'2026-12-28',NULL,1,'2026-12-27','UNKNOWN',2026,?3)",params![source("cal",2)?,JUR,source("src",1)?,source("cal",3)?])?;
    for (n, date) in [
        (1, "2026-12-26"),
        (2, "2026-12-28"),
        (3, "2026-12-30"),
        (4, "2026-12-31"),
    ] {
        f.obligation(n, date, 100)?;
    }
    let s = f.snapshot().await?;
    assert_eq!(s["ensUpcomingReserve"], money("400"));
    trace(
        &s,
        &[
            (&source("tax", 1)?, "ens_reserve", "2026-12-26", "-100"),
            (&source("tax", 2)?, "ens_reserve", "2026-12-29", "-100"),
            (&source("tax", 3)?, "ens_reserve", "2026-12-30", "-100"),
            (&source("tax", 4)?, "ens_reserve", "2027-01-04", "-100"),
        ],
    )
}

#[tokio::test]
async fn missing_unknown_and_ambiguous_evidence_is_atomic() -> Test {
    for (kind, code, status) in [
        ("missing", "aifina.treasury.calendar_unavailable", 409),
        ("HOLIDAY", "aifina.treasury.calendar_unavailable", 409),
        ("UNKNOWN", "aifina.bank.invalid_request", 422),
        ("WORKING", "aifina.validation.invalid_payload", 422),
    ] {
        let f = Fixture::new(JUNE).await?;
        f.bank_zero(JUNE)?;
        f.obligation(1, MON, 100)?;
        if kind != "missing" {
            f.calendar(MON, kind)?;
        }
        if kind == "WORKING" {
            // Two active jurisdiction IDs match the owner's code. Neither violates the per-ID temporal constraint.
            f.db()?.execute("INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
                VALUES(?1,1,'2026-01-01',1,'COUNTRY','RU','/alternate','{}')",[source("jur",2)?])?;
            f.db()?.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
                VALUES(?1,?2,1,?3,1,?3,'HOLIDAY',2026,?4)",params![source("cal",2)?,source("jur",2)?,MON,source("src",2)?])?;
        }
        f.reject(code, status)?;
    }
    Ok(())
}

impl Fixture {
    async fn post(&mut self, version: &str, amount: i64, linked: bool, key: &str) -> Test {
        use aifina_ledger::{
            application::intern_dimension_set::{Blake3DimensionSetService, DimensionSetConfig},
            domain::dimensions::ExtraDimTypeCode,
        };
        use aifina_store_sqlite::adapters::coa::SqliteCoaRepository;
        let cash = journal_fixture::CASH_VERSION;
        let (debit, credit, index) = if amount > 0 {
            (version, cash, 0)
        } else {
            (cash, version, 1)
        };
        let entry = JournalEntryId::generate();
        let mut fixture = JournalFixture::new(
            self.org(),
            self.ctx.actor_id.as_str(),
            entry.as_str(),
            JUNE,
            debit,
            credit,
        );
        fixture.amount = amount.abs();
        fixture.statutory = true;
        let mut posting = fixture.posting()?;
        if linked {
            let mut repo = SqliteCoaRepository::new(self.db()?);
            let mut service =
                Blake3DimensionSetService::new(&mut repo, DimensionSetConfig::new(1)?);
            for book in &mut posting.entries {
                let line = &mut book.lines[index];
                line.leg
                    .extra_dims
                    .insert(ExtraDimTypeCode::TaxObligation, source("tax", 1)?.parse()?);
                line.dimension_set_id = Some(
                    service
                        .intern_dimension_set(&self.ctx, &line.leg.extra_dims, NOW)
                        .await?
                        .ok_or("missing link")?
                        .dimension_set_id,
                );
            }
        }
        self.ctx.correlation_id = CommandReceiptId::generate();
        journal::dispatch(
            self.db()?,
            &self.ctx,
            "ledger.post_manual_memo",
            &json!(posting),
            key,
            NOW,
        )?
        .ok_or("journal command")?;
        self.ctx.correlation_id = CommandReceiptId::generate();
        Ok(())
    }
}

#[tokio::test]
async fn linked_reserve_is_capped_and_reversal_restores_exposure() -> Test {
    for (reverse, first, second, total) in [(false, "0", "-35", "35"), (true, "-75", "-60", "135")]
    {
        let mut f = Fixture::new(JUNE).await?;
        f.bank_zero(JUNE)?;
        f.calendar(MON, "WORKING")?;
        f.obligation(2, MON, 60)?;
        f.obligation(1, MON, 100)?;
        for (n, code) in [(1, "68.90.R"), (2, "68.90")] {
            f.db()?.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
                VALUES(?1,?2,1,?3,'SHARED','active','RUB','2026-01-01')",params![f.org(),source("acc",n)?,code])?;
            f.db()?.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
                VALUES(?1,?2,1,?3,?4,'balance','active',TRUE,'{}','/','2026-01-01',1)",params![f.org(),source("acv",n)?,source("acc",n)?,code])?;
        }
        f.post(&source("acv", 1)?, 120, true, "reserve").await?;
        f.post(&source("acv", 2)?, 25, false, "free").await?;
        if reverse {
            f.post(&source("acv", 1)?, -120, true, "release").await?;
        }
        let s = f.snapshot().await?;
        assert_eq!(s["ensUpcomingReserve"], money(total));
        trace(
            &s,
            &[
                (&source("tax", 1)?, "ens_reserve", MON, first),
                (&source("tax", 2)?, "ens_reserve", MON, second),
            ],
        )?;
    }
    Ok(())
}
