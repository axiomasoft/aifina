//! Encrypted native forecast installation, immutable storage and read-only views.
#[path = "support/encrypted_connection.rs"]
mod encrypted_connection;
#[path = "../../aifina-api/tests/support/forecast_cases.rs"]
mod forecast_cases;
#[path = "../../aifina-api/tests/support/forecast_sources.rs"]
mod forecast_sources;
#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
#[path = "cash_forecast_sqlite/statutory.rs"]
mod statutory;
use aifina_client_bridge::api::*;
use aifina_core::{
    BusinessDate, OrgId, PaymentId, WireMoney, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_store_sqlite::{
    engines::bank::forecast::{GENERATE, VIEW},
    rusqlite::{self, Connection, Transaction, TransactionBehavior, ffi},
};
use aifina_testkit::{document_scenario::Call, journal_fixture::cash_and_receivable_accounts};
use encrypted_connection::with_encrypted_conn;
use journal_host::{envelope, initialize};
use serde_json::{Value, json};
use std::path::Path;

type ResultTest<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PASSWORD: &str = "StoreTesting#2026!";
const BANK: &str = "bnk_01J00000000000000000000001";
const LOAN: &str = "ctr_01J00000000000000000000002";
const DUE: &str = "sch_01J00000000000000000000003";

fn seed(db: &Connection, org: &str) -> ResultTest {
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    tx.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?2)
        ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",
        [org, &canonicalize_jcs_string(&json!({"bankLedgerAccounts":{(BANK):"acc_01J00000000000000000000051"}}))?])?;
    tx.execute_batch(&cash_and_receivable_accounts(org, "RUB"))?;
    tx.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref)
        VALUES(?1,'con_01J00000000000000000000001','fixture','local')",
        [org],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
        VALUES(?1,?2,'con_01J00000000000000000000001','40702810000000000001','044525000','RUB')",
        [org, BANK],
    )?;
    tx.execute("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
        VALUES(?1,'pay_01J00000000000000000000004',?2,'2026-06-05','RUB',2500,0,0,2500,2500,0,0,'RECONCILED')",[org,BANK])?;
    tx.execute("INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
        VALUES(?1,'inf_01J00000000000000000000005',?2,'2026-01-01',1,?3)",
        [org,BANK,r#"{"art76Frozen":{"currency":"RUB","minor":"0"},"fullDebitStop":false,"irreducibleMin":{"currency":"RUB","minor":"0"}}"#])?;
    tx.execute("INSERT INTO trs_financial_contract(org_id,id,account_id,contract_kind,side,currency_code,principal_minor,start_day,maturity_day,rate_nano,day_basis,rounding_mode)
        VALUES(?1,?2,?3,'TERM_LOAN','BORROWER','RUB',4000,'2026-01-01','2026-07-06',100000000,365,'HALF_UP')",[org,LOAN,BANK])?;
    tx.execute("INSERT INTO trs_contract_schedule(org_id,id,contract_id,due_day,currency_code,principal_minor,interest_minor)
        VALUES(?1,?2,?3,'2026-07-06','RUB',4000,200)",[org,DUE,LOAN])?;
    tx.commit()?;
    Ok(())
}

fn catalog(db: &Connection) -> ResultTest {
    let scalar = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0));
    assert_eq!(scalar("PRAGMA foreign_keys")?, 1);
    assert_eq!(
        scalar("SELECT strict FROM pragma_table_list WHERE name='trs_cash_forecast_snap'")?,
        1
    );
    assert_eq!(scalar("SELECT count(*) FROM pragma_foreign_key_check")?, 0);
    let list = |sql| -> rusqlite::Result<Vec<String>> {
        db.prepare(sql)?.query_map([], |r| r.get(0))?.collect()
    };
    assert_eq!(
        list(
            "SELECT id||':'||seq||':'||[from]||':'||[table]||':'||[to]||':'||on_delete
        FROM pragma_foreign_key_list('trs_cash_forecast_snap') ORDER BY id,seq"
        )?,
        ["0:0:org_id:core_organization:id:RESTRICT"]
    );
    assert_eq!(
        list(
            "SELECT x.name FROM pragma_index_list('trs_cash_forecast_snap') i,
        pragma_index_info(i.name) x WHERE i.origin='pk' AND i.[unique]=1 ORDER BY x.seqno"
        )?,
        ["org_id", "id"]
    );
    assert_eq!(
        list(
            "SELECT name FROM pragma_table_info('trs_cash_forecast_snap') WHERE [notnull]=0 ORDER BY cid"
        )?,
        [
            "first_gap_p10_day",
            "first_gap_p50_day",
            "first_gap_p90_day"
        ]
    );
    Ok(())
}

fn rejected(error: rusqlite::Error, code: i32, reason: &str) {
    assert_eq!(
        error.sqlite_error().map(|e| e.extended_code),
        Some(code),
        "{error}"
    );
    assert!(error.to_string().contains(reason), "{error}");
}

fn constraints(db: &Connection, org: &str) -> ResultTest {
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let insert = |owner: &str,
                  horizon: i64,
                  reserve: i64,
                  mid: i64,
                  daily: &str,
                  trace: &str,
                  plan: &str| {
        tx.execute("INSERT INTO trs_cash_forecast_snap
            (id,org_id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,
            min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,daily_series_jcs,
            narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs)
            VALUES('pay_01J00000000000000000000099',?1,'2026-06-05',?2,'RUB',0,?3,-1,?4,1,?5,'control',?6,?7)",
            (owner,horizon,reserve,mid,daily,trace,plan))
    };
    for (days, reserve, mid, daily, trace, plan, reason) in [
        (31, 0, 0, "[]", "[]", "[]", "horizon_days IN (30, 90)"),
        (
            30,
            -1,
            0,
            "[]",
            "[]",
            "[]",
            "ens_upcoming_reserve_minor >= 0",
        ),
        (
            30,
            0,
            -2,
            "[]",
            "[]",
            "[]",
            "min_balance_p10_minor <= min_balance_p50_minor",
        ),
        (
            30,
            0,
            2,
            "[]",
            "[]",
            "[]",
            "min_balance_p50_minor <= min_balance_p90_minor",
        ),
        (30, 0, 0, "[", "[]", "[]", "json_valid(daily_series_jcs)"),
        (30, 0, 0, "[]", "[", "[]", "json_valid(drilldown_trace_jcs)"),
        (30, 0, 0, "[]", "[]", "[", "json_valid(gap_cover_plan_jcs)"),
    ] {
        rejected(
            insert(org, days, reserve, mid, daily, trace, plan)
                .err()
                .ok_or("unexpected write")?,
            ffi::SQLITE_CONSTRAINT_CHECK,
            reason,
        );
    }
    rejected(
        insert("org_01J00000000000000000000099", 30, 0, 0, "[]", "[]", "[]")
            .err()
            .ok_or("unexpected write")?,
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY,
        "FOREIGN KEY constraint failed",
    );
    assert_eq!(insert(org, 30, 0, 0, "[]", "[]", "[]")?, 1);
    rejected(
        insert(org, 90, 0, 0, "[]", "[]", "[]")
            .err()
            .ok_or("unexpected write")?,
        ffi::SQLITE_CONSTRAINT_PRIMARYKEY,
        "trs_cash_forecast_snap.org_id, trs_cash_forecast_snap.id",
    );
    for sql in [
        "UPDATE trs_cash_forecast_snap SET free_cash_b0_minor=7 WHERE org_id=?1",
        "DELETE FROM trs_cash_forecast_snap WHERE org_id=?1",
    ] {
        rejected(
            tx.execute(sql, [org]).err().ok_or("unexpected write")?,
            ffi::SQLITE_CONSTRAINT_TRIGGER,
            "ERR_WORM_IMMUTABLE",
        );
    }
    tx.rollback()?;
    Ok(())
}

fn filters(days: i64) -> Value {
    json!({"asOfDay":"2026-06-05","currency":"RUB","horizonDays":days})
}

const EXPECT: [(i64, i64, Option<&str>, &str, &str); 2] = [
    (
        30,
        2500,
        None,
        "На горизонте 30 дней медианный остаток не опускается ниже нуля. Резерв ЕНС — 0 мин. ед. RUB.",
        "2f0b531975d20a070d0a5cafa53fed176387ee3a0b253d9a57cdd17c3a9ff0c9",
    ),
    (
        90,
        -1700,
        Some("2026-07-06"),
        "Первый кассовый разрыв по медианному сценарию — 2026-07-06. Дефицит — 1700 мин. ед. RUB. Резерв ЕНС на горизонте — 0 мин. ед.",
        "5ca35edbd97a01335edabf28df3370d5a6aba20292de6405da6787b572d5c02d",
    ),
];

fn projection(index: usize, id: &str) -> ResultTest<Value> {
    let (days, min, gap, narrative, _) = EXPECT[index];
    let money = |n: i64| json!({"currency":"RUB","minor":n.to_string()});
    let quantiles = |n| json!({"p10":money(n),"p50":money(n),"p90":money(n)});
    let mut trace = vec![
        json!({"day":"2026-06-05","reason":"operating_cash","sourceId":BANK,"contribution":quantiles(2500)}),
    ];
    if days == 90 {
        trace.push(json!({"day":"2026-07-06","reason":"contract_installment","sourceId":DUE,"contribution":quantiles(-4200)}));
    }
    let mut daily = Vec::new();
    let start: BusinessDate = "2026-06-05".parse()?;
    for offset in 1..=i32::try_from(days)? {
        let mut row = quantiles(if offset <= 30 { 2500 } else { -1700 });
        row["day"] = json!(start.checked_add_days(offset)?);
        daily.push(row);
    }
    Ok(
        json!({"id":id,"asOfDay":"2026-06-05","currency":"RUB","horizonDays":days,
        "freeCashB0":money(2500),"ensUpcomingReserve":money(0),"firstGapDays":[gap,gap,gap],
        "minBalance":quantiles(min),"dailySeries":daily,"drilldownTrace":trace,
        "gapCoverPlan":[],"narrativeSummaryRu":narrative}),
    )
}

fn verify_sources(db: &Connection, org: &str) -> ResultTest {
    assert_eq!(db.query_row("SELECT count(*) FROM trs_contract_schedule s JOIN trs_financial_contract f
        ON f.org_id=s.org_id AND f.id=s.contract_id JOIN bnk_daily_balance b ON b.org_id=f.org_id AND b.account_id=f.account_id
        WHERE s.org_id=?1 AND s.id=?2 AND f.id=?3 AND b.account_id=?4 AND b.closing_minor=2500
        AND s.principal_minor=4000 AND s.interest_minor=200 AND s.due_day='2026-07-06'",
        [org,DUE,LOAN,BANK],|r|r.get::<_,i64>(0))?,1);
    Ok(())
}

fn persisted(db: &Connection, org: &str, receipts: &[CommandReceiptDto]) -> ResultTest {
    catalog(db)?;
    constraints(db, org)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM trs_cash_forecast_snap", [], |r| r
            .get::<_, i64>(0))?,
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM local_cmd_receipt WHERE command_type=?1",
            [GENERATE],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    verify_sources(db, org)?;
    for (index, receipt) in receipts.iter().enumerate() {
        let (days, min, gap, narrative, digest) = EXPECT[index];
        let expected = projection(index, &receipt.aggregate_id)?;
        let mut stmt = db.prepare("SELECT s.* FROM trs_cash_forecast_snap s JOIN local_cmd_receipt r
            ON r.org_id=s.org_id AND r.aggregate_id=s.id WHERE s.org_id=?1 AND s.id=?2 AND r.cmd_receipt_id=?3
            AND r.command_type=?4 AND r.payload_jcs=?5 AND r.committed_at_utc_ms=?6")?;
        let mut rows = stmt.query((
            org,
            &receipt.aggregate_id,
            &receipt.cmd_receipt_id,
            GENERATE,
            canonicalize_jcs_string(&filters(days))?,
            receipt.committed_at_utc_ms,
        ))?;
        let row = rows.next()?.ok_or("missing snapshot or receipt")?;
        for (field, value) in [
            ("as_of_day", "2026-06-05"),
            ("currency_code", "RUB"),
            ("narrative_summary_ru", narrative),
        ] {
            assert_eq!(row.get::<_, String>(field)?, value);
        }
        for (field, value) in [
            ("horizon_days", days),
            ("free_cash_b0_minor", 2500),
            ("ens_upcoming_reserve_minor", 0),
            ("min_balance_p10_minor", min),
            ("min_balance_p50_minor", min),
            ("min_balance_p90_minor", min),
        ] {
            assert_eq!(row.get::<_, i64>(field)?, value);
        }
        for field in [
            "first_gap_p10_day",
            "first_gap_p50_day",
            "first_gap_p90_day",
        ] {
            assert_eq!(row.get::<_, Option<String>>(field)?.as_deref(), gap);
        }
        for (column, key) in [
            ("daily_series_jcs", "dailySeries"),
            ("drilldown_trace_jcs", "drilldownTrace"),
            ("gap_cover_plan_jcs", "gapCoverPlan"),
        ] {
            let raw = row.get::<_, String>(column)?;
            assert_eq!(raw, canonicalize_jcs_string(&expected[key])?);
            if key == "dailySeries" {
                assert_eq!(
                    jcs_sha256_hex(&serde_json::from_str::<Value>(&raw)?)?,
                    digest
                );
            }
        }
    }
    Ok(())
}

#[test]
fn encrypted_parent_without_snapshot_upgrades_in_place() -> ResultTest {
    use aifina_store_sqlite::standalone_db_opener::{
        DeviceProfile, SyncProfile, open_hardened_connection,
    };
    let root = tempfile::tempdir()?;
    let key = zeroize::Zeroizing::new([67; 32]);
    let path = root.path().join("books.db");
    let open = || {
        open_hardened_connection(
            &path,
            &key,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
    };
    let org = OrgId::generate();
    {
        let db = Connection::open_in_memory()?;
        // Omit the relation and its triggers before executing any DDL.
        let baseline =
            include_str!("../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
        let (before, tail) = baseline
            .split_once("-- Table: trs_cash_forecast_snap")
            .ok_or("snapshot marker")?;
        let (_, after) = tail
            .split_once("-- Table: trs_budget_scope")
            .ok_or("budget marker")?;
        db.execute_batch(before)?;
        db.execute_batch(after)?;
        seed(&db, org.as_str())?;
        aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot(
            &db, &path, &key,
        )?;
    }
    for stage in 0..2 {
        let (mut db, _lock) = open()?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name='trs_cash_forecast_snap'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            stage
        );
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        aifina_store_sqlite::adapters::apply_data_plane_migrations(&tx)?;
        tx.commit()?;
        catalog(&db)?;
        constraints(&db, org.as_str())?;
        verify_sources(&db, org.as_str())?;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForecastView {
    id: PaymentId,
    free_cash_b0: WireMoney,
    ens_upcoming_reserve: WireMoney,
    first_gap_days: [Option<BusinessDate>; 3],
}

#[tokio::test]
async fn forecast_survives_install_and_two_populated_reopens() -> ResultTest {
    let (_root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let inspect = |f: &dyn Fn(&Connection) -> ResultTest| {
        with_encrypted_conn(Path::new(&dir), |db| f(db).map_err(|e| e.to_string()))
    };
    inspect(&|db| {
        catalog(db)?;
        seed(db, org.as_str())?;
        constraints(db, org.as_str())?;
        Ok(())
    })?;
    let mut receipts = Vec::new();
    for stage in 0..=2 {
        let core = open_local_core(
            dir.to_owned(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.to_owned(),
        )
        .await?;
        if stage == 0 {
            let missing =
                query_metadata(&core, VIEW.into(), canonicalize_jcs_string(&filters(30))?)
                    .await
                    .err()
                    .ok_or("unexpected initial forecast")?;
            assert_eq!(
                (missing.status, missing.code.as_str()),
                (404, "aifina.treasury.forecast_missing")
            );
            for days in [30, 90] {
                let cmd = Call::new(GENERATE, &format!("forecast-{days}"), filters(days));
                let receipt = dispatch_command(&core, envelope(&org, cmd)?).await?;
                assert!(!receipt.idempotency_replayed);
                PaymentId::parse(&receipt.aggregate_id)?;
                receipts.push(receipt);
            }
        }
        let foreign = OrgId::generate();
        for (owner, days, status, code) in [
            (&foreign, 30, 403, "aifina.auth.org_mismatch"),
            (&foreign, 31, 403, "aifina.auth.org_mismatch"),
            (&org, 31, 422, "aifina.validation.invalid_payload"),
        ] {
            let bad = envelope(owner, Call::new(GENERATE, "denied-forecast", filters(days)))?;
            let error = dispatch_command(&core, bad)
                .await
                .err()
                .ok_or("accepted invalid forecast")?;
            assert_eq!(
                error.r#type,
                if status == 403 {
                    "urn:aifina:problem:auth:org_mismatch"
                } else {
                    "urn:axioma:problem:validation:invalid-payload"
                }
            );
            assert_eq!(
                (error.status, error.code.as_str()),
                (status, code),
                "{error}"
            );
        }
        for (index, receipt) in receipts.iter().enumerate() {
            let expected = projection(index, &receipt.aggregate_id)?;
            let (days, _, gap, _, _) = EXPECT[index];
            let view: Value = (callbacks!(query, core))(VIEW, filters(days)).await?;
            assert_eq!(view, expected);
            let repeat: ForecastView = (callbacks!(query, core))(VIEW, filters(days)).await?;
            assert_eq!(repeat.id.as_str(), receipt.aggregate_id);
            assert_eq!(repeat.free_cash_b0.minor_in("RUB".parse()?)?, 2500);
            assert_eq!(repeat.ens_upcoming_reserve.minor_in("RUB".parse()?)?, 0);
            assert_eq!(repeat.first_gap_days, [gap.map(str::parse).transpose()?; 3]);
        }
        shutdown_graceful(&core, 5000).await?;
        drop(core);
        inspect(&|db| persisted(db, org.as_str(), &receipts))?;
    }
    Ok(())
}
