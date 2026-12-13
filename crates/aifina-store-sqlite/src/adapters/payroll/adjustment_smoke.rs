use super::{
    calendar_smoke::{Error, fixture, hire},
    *,
};
use crate::licensing::{
    SqliteEntitlementStore, SqliteLicensingConfig, apply_sqlite_licensing_migrations,
};
use aifina_config_payroll::{adapters::PayrollHandler, application::hr::HrVaultKeys};
use aifina_core::CommandReceiptId;
use aifina_testkit::license::{signed_license, test_signing_key};
use serde_json::json;

mod attendance;
mod statutory;

const NOW: i64 = 1_800_000_000;
const JUNE: &str = "2026-06";
const JULY: &str = "2026-07";
fn id(prefix: &str) -> String {
    PrefixedUlid::generate(prefix).unwrap().to_string()
}
fn money(n: i64) -> Value {
    json!({"minor":n.to_string(),"currency":"RUB"})
}
fn command(
    db: &Connection,
    ctx: &TenantCtx,
    key: &str,
    p: &Value,
) -> Result<Value, ProblemDetails> {
    let mut ctx = ctx.clone();
    ctx.correlation_id = CommandReceiptId::generate();
    let handler = PayrollHandler::for_local_core(HrVaultKeys::derive_from_host_secret(&[7; 32]));
    let key_id = ctx.correlation_id.as_str();
    let r = dispatch(Some(&handler), db, &ctx, key, p, key_id, NOW * 1000)?
        .ok_or_else(|| db_err("missing receipt"))?;
    serde_json::from_str(&r).map_err(db_err)
}
fn tranche(emp: &str, month: &str, day: &str, n: i64, kind: &str) -> Value {
    json!({"employmentId":emp,"payoutId":id("pay"),"accrualMonth":month,"cashDate":day,"actual":money(n),"kind":kind})
}

fn personnel(
    db: &Connection,
    ctx: &TenantCtx,
    salary: i64,
) -> Result<aifina_config_payroll::application::hr::HireEmploymentReceipt, Error> {
    let org = ctx.org_id.as_str();
    let dir = &ctx.visible_direction_ids;
    db.execute(
        "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
        params![org, ctx.tenant_id.as_str()],
    )?;
    crate::adapters::coa::apply_coa_dimensions_migration(db)?;
    crate::adapters::journal::apply_journal_migration(db)?;
    crate::apply_settlement_migration(db)?;
    let h = hire(db, ctx, "2026-03-06")?;
    let emp = h.employment_id.as_str();
    let slot = id("slt");
    db.execute("INSERT INTO hr_staffing_slot(org_id,id,direction_id,position_title,okz_code_5,fte_limit_bps,base_salary_minor,created_at) VALUES(?1,?2,?3,'Employee','11111',10000,?4,1)",params![org,slot,dir,salary])?;
    db.execute(
        "UPDATE hr_employment SET staffing_slot_id=?1 WHERE org_id=?2 AND id=?3",
        params![slot, org, emp],
    )?;
    let policy = json!({"payrollAccounts":{"RSBU":{"payable":{"code":"wages"}}},"attendanceCodes":{"Я":"work","Б":"sickness","ДО":"absence"}});
    db.execute("INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES(?1,?2,'2026-01-01',1,?3)",params![org,id("pol"),policy.to_string()])?;
    for code in [
        "wages",
        "70.retro_advance",
        "68.01.00110",
        "69.09",
        "69.11",
        "expense",
    ] {
        let acc = id("acc");
        db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,'RSBU','active_passive','RUB','2026-01-01')",params![org,acc,code])?;
        db.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active_passive',TRUE,'{}','/','2026-01-01',1)",params![org,id("acv"),acc,code])?;
    }
    let release = aifina_pack_ru_pack_builder::release_candidate::prepare_release(
        "2026.10.0",
        b"payroll-native-test".to_vec(),
    )?;
    let (_, pack) = release.parse()?;
    let pkg = id("pkg");
    let jur = id("jur");
    db.execute("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,0,'1','stable','statutory',2,'{}',?2,'tax_pack')",params![pkg,"a".repeat(64)])?;
    db.execute("INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES(?1,'ZZ','COUNTRY','Test','RUB','2020-01-01')",[&jur])?;
    db.execute("INSERT INTO tax_pack_install(org_id,id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,module_bytes,trust_state_jcs) VALUES(?1,?2,?3,'payroll',?4,'1.0.0',?5,'verified','ACTIVE',1,?6,?8,?7,X'01',?9,'{}')",params![org,id("tax"),ctx.tenant_id.as_str(),jur,"a".repeat(64),pkg,serde_json::to_string(&pack)?,std::str::from_utf8(&release.manifest)?,release.module])?;
    Ok(h)
}
fn activate(db: &Connection, ctx: &mut TenantCtx) -> Result<(), Error> {
    let org = ctx.org_id.as_str();
    apply_sqlite_licensing_migrations(db)?;
    let key = test_signing_key();
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("axioma-lic-ed25519-2026-q4", key.verifying_key());
    let store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
        verifying_keys: keys,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let signed: Value = serde_json::from_str(&signed_license(&key)?)?;
    store
        .activate_axlic_on_conn(db, ctx, &signed["envelope"].to_string(), NOW)
        .map_err(|e| format!("{e:?}"))?;
    store
        .enforce_command_on_conn(db, org, "payroll.tranche.post", &Value::Null, NOW)
        .map_err(|e| format!("{e:?}"))?;
    ctx.visible_direction_ids = "*".into();
    Ok(())
}
fn setup(
    db: &Connection,
    ctx: &mut TenantCtx,
    salary: i64,
) -> Result<(String, Value, String), Error> {
    let h = personnel(db, ctx, salary)?;
    let org = ctx.org_id.as_str();
    let dir = &ctx.visible_direction_ids;
    let emp = h.employment_id.as_str();
    let base = id("pcr");
    db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,created_at) VALUES(?1,?2,?3,?4,?5,'2026-06','2026-06','2026-06-01','2026-06-30','SALARY',10,'2000','RES_MAIN_5STEP',20000,?6,1)",params![base,org,h.person_id.as_str(),emp,dir,salary])?;
    let revision = id("ext");
    for rev in 1..=2 {
        let inbox = id("ext");
        db.execute("INSERT INTO seam_attendance_inbox(org_id,id,external_batch_uuid,period_month,half_month_scope,revision_no,mode,digest_sha256_hex,outcome,received_at_utc_ms) VALUES(?1,?2,?2,'2026-06','FULL_MONTH',?3,'RAW_TIMESHEET_T13',?4,?5,?3)",params![org,inbox,rev,"b".repeat(64),if rev==1{"APPLIED"}else{"QUEUED_RETRO"}])?;
        let mut rows = Vec::new();
        for day in 1..=20 {
            let date = format!("2026-06-{day:02}");
            if rev == 1 {
                db.execute("INSERT INTO pay_timesheet_t13(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,work_date,revision_no,code,hours_scaled_2) VALUES(?1,?2,?3,?4,?5,1,?6,1,'Я',800)",params![org,id("ext"),inbox,emp,dir,date])?;
            } else {
                rows.push(
                    json!({"workDate":date,"code":if day>17{"Б"}else{"Я"},"hoursScaled2":800}),
                );
            }
        }
        if rev == 2 {
            db.execute("INSERT INTO pay_retro_recalc_queue(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,affected_period_month,trigger_revision_no,corrected_shifts_jcs,created_at_utc_ms) VALUES(?1,?2,?3,?4,?5,1,'2026-06',2,?6,2)",params![org,revision,inbox,emp,dir,serde_json::to_string(&rows)?])?;
        }
    }
    let req = json!({"revisionId":revision,"inPeriodMonth":JULY});
    assert!(command(db, ctx, "payroll.retro.recalculate", &req).is_err());
    expect_count(
        db,
        "SELECT count(*) FROM pay_retro_recalc_queue WHERE status='PENDING_ZUP_RETRO'",
        1,
    )?;
    activate(db, ctx)?;
    let org = ctx.org_id.as_str();
    command(
        db,
        ctx,
        "payroll.tranche.post",
        &tranche(emp, JUNE, "2026-06-30", salary, "FINAL_H2"),
    )?;
    for status in ["SOFT_CLOSED", "HARD_CLOSED"] {
        db.execute(
            "UPDATE fin_period_lock SET lock_status=?2,lock_epoch=lock_epoch+1,updated_by='owner',updated_at=1 WHERE org_id=?1 AND book_code='RSBU' AND period_id='2026-06'",
            params![org, status],
        )?;
    }
    Ok((emp.into(), req, base))
}
fn expect_count(db: &Connection, sql: &str, expected: i64) -> Result<(), Error> {
    assert_eq!(scalar(db, sql)?, expected, "{sql}");
    Ok(())
}
fn scalar(db: &Connection, sql: &str) -> rusqlite::Result<i64> {
    db.query_row(sql, [], |r| r.get(0))
}

#[tokio::test]
async fn late_revision_posts_once() -> Result<(), Error> {
    let (_dir, host, mut ctx) = fixture().await?;
    let direction_id = ctx.visible_direction_ids.clone();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let (emp, req, base) = setup(db, &mut ctx, 10_000_000)?;
    let initial_effects = scalar(db, "SELECT count(*) FROM sync_outbox")?;
    tx.commit()?;

    let tx = host.begin_immediate_write().await?;
    command(tx.conn()?, &ctx, "payroll.retro.recalculate", &req)?;
    drop(tx);

    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    expect_count(
        db,
        "SELECT count(*) FROM pay_calc_register WHERE is_retro_delta",
        0,
    )?;
    expect_count(db, "SELECT count(*) FROM pay_time_claim_day", 0)?;
    expect_count(db, "SELECT count(*) FROM pay_revision_result", 0)?;
    expect_count(db, "SELECT count(*) FROM sync_outbox", initial_effects)?;
    let correction = command(db, &ctx, "payroll.retro.recalculate", &req)?;
    assert_eq!(correction["packSha256"], "a".repeat(64));
    let delta:(String,i64,i64)=db.query_row("SELECT displaces_entry_id,amount_minor,worked_days_milli FROM pay_calc_register WHERE in_period_month='2026-07' AND for_period_month='2026-06' AND is_retro_delta",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(delta, (base, -1_500_000, -3000));
    expect_count(
        db,
        "SELECT amount_minor FROM pay_calc_register WHERE in_period_month='2026-06'",
        10_000_000,
    )?;
    expect_count(
        db,
        "SELECT count(DISTINCT work_date) FROM pay_time_claim_day",
        20,
    )?;
    expect_count(
        db,
        "SELECT count(*) FROM pay_time_claim_day WHERE intervals_jcs->0->>'kind'='sickness'",
        3,
    )?;
    expect_count(
        db,
        "SELECT count(*) FROM pay_retro_recalc_queue WHERE status='PROCESSED_IN_OPEN_PERIOD'",
        1,
    )?;
    let leave = id("ext");
    db.execute("INSERT INTO seam_attendance_inbox(org_id,id,external_batch_uuid,period_month,half_month_scope,revision_no,mode,digest_sha256_hex,outcome,received_at_utc_ms) VALUES(?1,?2,?2,'2026-07','FULL_MONTH',1,'RAW_TIMESHEET_T13',?3,'APPLIED',4)",params![ctx.org_id.as_str(),leave,"c".repeat(64)])?;
    db.execute("INSERT INTO pay_timesheet_t13(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,work_date,revision_no,code,hours_scaled_2) VALUES(?1,?2,?3,?4,?5,1,'2026-07-01',1,'ДО',0)",params![ctx.org_id.as_str(),id("ext"),leave,emp,direction_id])?;
    let mut payout = tranche(&emp, JULY, "2026-07-31", 0, "FINAL_H2");
    payout["groundId"] = req["revisionId"].clone();
    let r = command(db, &ctx, "payroll.tranche.post", &payout)?;
    assert_eq!(r["net"], money(0));
    assert_eq!(r["cashBases"]["RES_MAIN_5STEP"], money(0));
    assert_eq!(r["balance"], money(1_500_000));
    let effects = scalar(db, "SELECT count(*) FROM sync_outbox")?;
    tx.commit()?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        command(db, &ctx, "payroll.retro.recalculate", &req)?,
        correction
    );
    assert_eq!(command(db, &ctx, "payroll.tranche.post", &payout)?, r);
    payout["actual"] = money(1);
    assert_eq!(
        command(db, &ctx, "payroll.tranche.post", &payout)
            .unwrap_err()
            .status,
        409
    );
    expect_count(db, "SELECT count(*) FROM sync_outbox", effects)?;
    expect_count(db, "SELECT count(*) FROM pay_calc_register", 2)?;
    expect_count(
        db,
        "SELECT balance_minor FROM pay_retro_advance_balance",
        1_500_000,
    )?;
    expect_count(
        db,
        "SELECT count(*) FROM fin_journal_entry WHERE is_sensitive_entry",
        2,
    )?;
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn consented_offset_on_next_tranche() -> Result<(), Error> {
    let (_dir, host, mut ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let (emp, req, _) = setup(db, &mut ctx, 2_000_000)?;
    command(db, &ctx, "payroll.retro.recalculate", &req)?;
    let ground = req["revisionId"].as_str().unwrap();
    let mut open = tranche(&emp, JULY, "2026-07-01", 0, "INTER_CYCLE");
    open["groundId"] = json!(ground);
    assert_eq!(
        command(db, &ctx, "payroll.tranche.post", &open)?["balance"],
        money(300_000)
    );
    let consent = id("con");
    db.execute("INSERT INTO pay_employee_kedo_consent(org_id,id,employment_id,direction_id,person_id,ground_id,kind,verified,revoked,valid_from,valid_to,currency,authorized_minor) SELECT org_id,?1,id,direction_id,person_id,?2,'VOLUNTARY_OFFSET',1,0,'2026-07-01','2026-07-31','RUB',300000 FROM hr_employment WHERE id=?3",params![consent,ground,emp])?;
    for (day, kind, n, offset, net) in [
        ("2026-07-15", "ADVANCE_H1", 500_000, 100_000, 400_000),
        ("2026-07-31", "FINAL_H2", 200_000, 40_000, 160_000),
    ] {
        let mut p = tranche(&emp, JULY, day, n, kind);
        p["groundId"] = json!(ground);
        p["consentId"] = json!(consent);
        let r = command(db, &ctx, "payroll.tranche.post", &p)?;
        assert_eq!(r["offset"], money(offset));
        assert_eq!(r["net"], money(net));
        let v: (i64, String, String) = db.query_row(
            "SELECT net_minor,cash_date,accrual_month FROM hr_pay_period_tranche WHERE id=?1",
            [p["payoutId"].as_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(v, (net, day.into(), JULY.into()));
    }
    expect_count(
        db,
        "SELECT used_minor FROM pay_employee_kedo_consent",
        140_000,
    )?;
    expect_count(
        db,
        "SELECT balance_minor FROM pay_retro_advance_balance",
        160_000,
    )?;
    expect_count(
        db,
        "SELECT count(*) FROM hr_pay_period_tranche WHERE consent_id IS NOT NULL",
        2,
    )?;
    expect_count(
        db,
        "SELECT SUM(l.amount_minor) FROM fin_journal_line l JOIN fin_account_version a ON a.id=l.account_version_id WHERE a.code='70.retro_advance' AND l.side='credit'",
        140_000,
    )?;
    tx.commit()?;
    Ok(())
}
