use super::fixture::{Error, Fixture, command};
use aifina_core::jcs_sha256_hex;
use serde_json::json;
#[tokio::test]
async fn inbound_request_has_one_deadline() -> Result<(), Error> {
    let f = Fixture::open().await?;
    let request = f.event("request", "10010");
    f.inbox(&f.event("certificate.open", "10910")).await?;
    let receipt = f.inbox(&request).await?;
    f.inbox(&f.event("prefill", "32210")).await?;
    assert_eq!(f.inbox(&request).await?, receipt);
    let mut altered = request.clone();
    altered["receivedOn"] = json!("2026-06-15");
    let err = f.inbox(&altered).await.unwrap_err();
    assert_eq!(err.downcast::<aifina_core::ProblemDetails>()?.status, 409);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let (phase, deadline, revision): (String, String, i64) = db.query_row(
        "SELECT status,deadline,revision FROM pay_sedo_eln_case WHERE org_id=?1",
        [f.ctx.org_id.as_str()],
        |r| r.try_into(),
    )?;
    assert_eq!(
        (phase.as_str(), deadline.as_str(), revision),
        ("Requested", "2026-06-17", 3)
    );
    let counts:(i64,i64,i64,i64)=db.query_row("SELECT (SELECT COUNT(*) FROM sys_outbox WHERE topic='payroll.absence.booked' AND payload_jcs->>'from'='2026-06-11'),
        (SELECT COUNT(*) FROM sys_outbox WHERE topic='payroll.benefit.deadline' AND payload_jcs->>'deadline'='2026-06-17'),
        (SELECT COUNT(*) FROM pay_sedo_message_log),(SELECT COUNT(*) FROM pay_calc_register)",[],|r|r.try_into())?;
    assert_eq!(counts, (1, 1, 3, 0));
    let digest: String = db.query_row(
        "SELECT digest FROM pay_sedo_message_log WHERE external_message_id='10010'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(digest, jcs_sha256_hex(&request)?);
    Ok(())
}

use aifina_core::{BusinessDate, CurrencyCode, PrefixedUlid};
use aifina_testkit::month_close_fixtures::rub_json;
use rusqlite::{Connection, params};
use serde_json::Value;
#[path = "../../../../../aifina-ledger/tests/support/month_close_policy.rs"]
mod close_policy;

fn id(prefix: &str) -> String {
    PrefixedUlid::generate(prefix).unwrap().to_string()
}

async fn earnings_fixture(monthly: i64, climate: i64) -> Result<(Fixture, String), Error> {
    let f = Fixture::hire_on("2024-01-01", "PRIMARY_TD").await?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    crate::adapters::coa::apply_coa_dimensions_migration(db)?;
    crate::apply_journal_migration(db)?;
    crate::apply_settlement_migration(db)?;
    let org = f.ctx.org_id.as_str();
    let mut roles = json!({});
    for (role, code) in [
        ("payable", "70"),
        ("insurance", "69.09"),
        ("injury", "69.11"),
        ("vacation_reserve", "96.01"),
        ("expense", "26"),
    ] {
        roles[role] = json!({"code":code});
        let acc = id("acc");
        db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,'RSBU','active_passive','RUB','2025-01-01')",params![org,acc,code])?;
        db.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active_passive',TRUE,'{}','/','2025-01-01',1)",params![org,id("acv"),acc,code])?;
    }
    let policy = json!({"payrollAccounts":{"RSBU":roles},"payrollContributions":{"tariff":"eligible_sme","injury":{"num":1,"den":1000}}});
    db.execute("INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES(?1,?2,'2025-01-01',1,?3)",params![org,id("pol"),policy.to_string()])?;
    let release =
        aifina_pack_ru_pack_builder::release_candidate::prepare_release("2026.10.0", vec![])?;
    let (manifest, pack) = release.parse()?;
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(&release.bytes));
    let pkg = id("pkg");
    let jur = id("jur");
    db.execute("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,0,'1','stable','statutory',2,'{}',?2,'tax_pack')",params![pkg,digest])?;
    db.execute("INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES(?1,'ZZ','COUNTRY','Test','RUB','2020-01-01')",[&jur])?;
    db.execute("INSERT INTO tax_pack_install(org_id,id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES(?1,?2,?3,?4,?5,'2026.10.0',?6,'verified','ACTIVE',1,?7,?8,?9,?10,'{}')",
        params![org,id("tax"),f.ctx.tenant_id.as_str(),manifest.pack_id,jur,digest,pkg,std::str::from_utf8(&release.manifest)?,serde_json::to_string(&pack)?,release.bytes])?;
    let emp: String = db.query_row("SELECT id FROM hr_employment WHERE org_id=?1", [org], |r| {
        r.get(0)
    })?;
    for m in 1..=12 {
        let first = BusinessDate::new(2025, m, 1)?.inner();
        let period = first.to_string()[..7].to_owned();
        for (code, group, n, time, kind) in [
            (
                "SALARY",
                "RES_MAIN_5STEP",
                monthly - climate,
                20000,
                "TIME_BASED",
            ),
            ("RK_STAT", "RES_RKSN_2STEP", climate, 0, "LUMP_SUM"),
        ] {
            db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,component_class,created_at)
                SELECT ?1,org_id,person_id,id,direction_id,?2,?2,?3,?4,?5,10,'2000',?6,?7,?8,?9,1 FROM hr_employment WHERE id=?10",params![id("pcr"),period,first.to_string(),first.last_of_month().to_string(),code,group,time,n,kind,emp])?;
        }
    }
    tx.commit()?;
    Ok((f, emp))
}

fn leave_order(
    db: &Connection,
    f: &Fixture,
    emp: &str,
    days: i64,
    carry: i64,
    opening: i64,
) -> Result<Value, Error> {
    // The full monthly threshold was already earned; this leave is in the reduced band.
    db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,amount_minor,component_class,created_at)
        SELECT ?1,org_id,person_id,id,direction_id,'2026-01','2026-01','2026-01-01','2026-01-01','BONUS',0,'2000','RES_MAIN_5STEP',4063950,'LUMP_SUM',1 FROM hr_employment WHERE id=?2", params![id("pcr"),emp])?;
    let source = id("doc");
    let ext = json!({"employmentId":emp,"kind":"vacation","through":format!("2026-01-{days:02}"),"days":days,"year":{"start":"2026-01-01","exclusions":[0,0],"annualDays":28}});
    db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,direction_id,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
        VALUES(?1,?2,1,'payroll.earnings.order',?1,1,'2026-01-01',?3,'POSTED','RUB',0,0,'local',?4,1,?5,1)",params![source,f.ctx.org_id.as_str(),f.ctx.visible_direction_ids,ext.to_string(),f.ctx.actor_id.as_str()])?;
    db.execute("INSERT INTO hr_leave_working_year_ledger(org_id,id,employment_id,direction_id,person_id,source_id,year_start,year_end,earned_days_milli,used_days_milli)
        SELECT org_id,?1,id,direction_id,person_id,?2,'2025-01-01','2026-01-01',?3,0 FROM hr_employment WHERE id=?4",params![id("lve"),id("doc"),carry,emp])?;
    if opening > 0 {
        db.execute("INSERT INTO pay_vacation_reserve_9601_snap(org_id,id,employment_id,direction_id,person_id,source_id,period_month,revision,currency,current_bu_minor,current_nu_minor,target_bu_minor,target_nu_minor,pack_sha256)
        SELECT org_id,?1,id,direction_id,person_id,?2,'2026-01',1,'RUB',?3,0,?3,0,?4 FROM hr_employment WHERE id=?5",params![id("rsv"),id("doc"),opening,"a".repeat(64),emp])?;
    }
    Ok(json!({"sourceId":source}))
}

#[tokio::test]
async fn leave_posts_once_and_feeds_close() -> Result<(), Error> {
    use crate::adapters::tax::transaction::Transaction;
    use aifina_ledger::domain::month_close::{
        deferred_tax::{Pbu18BalanceService, Pbu18ReconciliationInput},
        stages_ops::plan_stage_1c_vacation_reserve,
    };
    use aifina_ledger::ports::month_close::LoadedCloseBundle;
    let key = "payroll.average_earnings.post";
    let (f, emp) = earnings_fixture(15_000_000, 5_000_000).await?;
    let tx = f.host.begin_immediate_write().await?;
    let req = leave_order(tx.conn()?, &f, &emp, 14, 14000, 8_249_482)?;
    let receipt = command(tx.conn()?, &f.ctx, key, &req)?;
    assert_eq!(receipt["daily"], rub_json(511945));
    assert_eq!(receipt["gross"], rub_json(7167230));
    tx.commit()?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(command(db, &f.ctx, key, &req)?, receipt);
    let stored:(i64,i64,i64,i64,i64)=db.query_row("SELECT COUNT(*),COUNT(DISTINCT posted_entry_id),SUM(CASE WHEN pit_income_code='2012' THEN amount_minor END),
        SUM(CASE WHEN pit_income_code='2006' THEN amount_minor END),SUM(worked_days_milli) FROM pay_calc_register WHERE in_period_month='2026-01' AND posted_entry_id IS NOT NULL",[],|r|r.try_into())?;
    assert_eq!(stored, (2, 1, 4778153, 2389077, 14000));
    let movement: (i64, i64) = db.query_row(
        "SELECT COUNT(*),SUM(used_days_milli) FROM hr_leave_working_year_ledger WHERE source_id=?1",
        [req["sourceId"].as_str()],
        |r| r.try_into(),
    )?;
    assert_eq!(movement, (1, 14000));
    let mut pairs=db.prepare("SELECT d.code,c.code,p.base_amount_minor FROM fin_journal_corr_pair p JOIN fin_account_version d ON d.id=p.debit_account_ver_id JOIN fin_account_version c ON c.id=p.credit_account_ver_id ORDER BY c.code")?;
    let actual = pairs
        .query_map([], |r| r.try_into())?
        .collect::<rusqlite::Result<Vec<(String, String, i64)>>>()?;
    assert_eq!(
        actual,
        [
            ("96.01".into(), "69.09".into(), 1075085),
            ("96.01".into(), "69.11".into(), 7167),
            ("96.01".into(), "70".into(), 7167230)
        ]
    );
    drop(pairs);
    tx.commit()?;

    let (mut f, emp) = earnings_fixture(293000, 0).await?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let req = leave_order(db, &f, &emp, 1, 2000, 0)?;
    let receipt = command(db, &f.ctx, key, &req)?;
    assert_eq!(receipt["daily"], rub_json(10000));
    assert_eq!(command(db, &f.ctx, key, &req)?, receipt);
    let count: i64 = db.query_row(
        "SELECT COUNT(*) FROM pay_vacation_reserve_9601_snap",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(count, 1);
    f.ctx.visible_direction_ids = "*".into();
    let pol = close_policy::policy();
    let cur = CurrencyCode::RUB;
    let mut bundle = LoadedCloseBundle {
        functional_currency: cur,
        coa_profile_sha256: String::new(),
        regular_watermark_seq: 0,
        regular_entry_count: 0,
        quarter_vat_turnover: None,
        fx_rates_digest: String::new(),
        payroll: Default::default(),
        live_precheck: Default::default(),
        stage_data: serde_json::from_value(json!({}))?,
        license_admission_epoch: None,
    };
    super::load_reserves(&mut Transaction(db), &f.ctx, "2026-01", &mut bundle, &pol).await?;
    let data = bundle.stage_data.into_minor_units(cur)?;
    let stage = plan_stage_1c_vacation_reserve(
        &data.vacation_reserve.ok_or("missing reserve")?,
        &pol.roles,
        cur,
    )?;
    assert_eq!(
        (stage.len(), stage[0].base_minor, stage[0].nu_minor),
        (1, 11510, 0)
    );
    let recon = Pbu18ReconciliationInput {
        ebt_bu_minor: -11510,
        perm_diff_signed_minor: 0,
        unclassified_bu_nu_pnl_diff_minor: 0,
        current_tax_6804_minor: 0,
        prior_period_tax_pnl99_minor: 0,
        stage8_rounded_terms_k: 0,
    };
    let tax = Pbu18BalanceService::compute(&data.deferred_tax_objects, &[], recon, &pol, cur)?;
    assert_eq!(
        (
            tax.balances.len(),
            tax.balances[0].snapshot.delta_ona_09_minor
        ),
        (1, 2878)
    );
    Ok(())
}

#[tokio::test]
async fn certified_case_posts_employer_charge_once() -> Result<(), Error> {
    let (f, _) = earnings_fixture(15_000_000, 5_000_000).await?;
    let mut open = f.event("certificate.open", "10910");
    open["absentFrom"] = json!("2026-01-09");
    open["absentThrough"] = json!("2026-01-13");
    f.inbox(&open).await?;
    let mut closed = open;
    closed["event"] = json!("certificate.close");
    closed["messageId"] = json!("certified");
    assert!(f.inbox(&closed).await.is_err());
    closed["benefit"] = json!({"cause":"01","years":[rub_json(222500001),rub_json(275900000)],"tenureMonths":96,"priorDays":0});
    assert_eq!(f.inbox(&closed).await?, f.inbox(&closed).await?);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let (phase,certified,count):(String,bool,i64)=db.query_row("SELECT status,certified,(SELECT COUNT(*) FROM pay_sedo_message_log) FROM pay_sedo_eln_case",[],|r|r.try_into())?;
    assert_eq!((phase.as_str(), certified, count), ("Certified", true, 2));
    let (total,units,count):(i64,i64,i64)=db.query_row("SELECT SUM(amount_minor),SUM(worked_days_milli),COUNT(DISTINCT posted_entry_id) FROM pay_calc_register WHERE in_period_month='2026-01' AND posted_entry_id IS NOT NULL",[],|r|r.try_into())?;
    assert_eq!((total, units, count), (2048220, 3000, 1));
    let (entries, base): (i64, String) = db.query_row(
        "SELECT (SELECT COUNT(*) FROM fin_entry_seal),result_jcs FROM pay_earnings_posting",
        [],
        |r| r.try_into(),
    )?;
    assert_eq!(entries, 1);
    assert_eq!(
        serde_json::from_str::<Value>(&base)?["contributionBases"],
        json!([rub_json(0), rub_json(0)])
    );
    Ok(())
}
