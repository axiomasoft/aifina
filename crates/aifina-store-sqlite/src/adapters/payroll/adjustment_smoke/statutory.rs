use super::*;

fn earnings(
    db: &Connection,
    emp: &str,
    month: &str,
    code: &str,
    group: &str,
    n: i64,
) -> Result<(), Error> {
    db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,
        for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,component_class,created_at)
        SELECT ?1,org_id,person_id,id,direction_id,?2,?2,?2||'-01',?2||'-28',?3,10,'2000',?4,0,?5,'LUMP_SUM',1 FROM hr_employment WHERE id=?6",
        params![id("pcr"),month,code,group,n,emp])?;
    Ok(())
}
fn primary_contract(db: &Connection, employee: &str) -> Result<String, Error> {
    let emp = id("emp");
    db.execute("INSERT INTO hr_employment(org_id,id,person_id,direction_id,employment_kind,hired_on,created_at)
        SELECT org_id,?1,person_id,direction_id,'PRIMARY_TD','2025-01-01',1 FROM hr_employment WHERE id=?2",params![emp,employee])?;
    Ok(emp)
}

#[tokio::test]
async fn payout_posts_withholding_once() -> Result<(), Error> {
    let (_dir, host, mut ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let h = personnel(db, &ctx, 0)?;
    let emp = primary_contract(db, h.employment_id.as_str())?;
    activate(db, &mut ctx)?;
    db.execute(
        "UPDATE hr_person SET children_deduction_spec_jcs='[1,2]' WHERE org_id=?1",
        [ctx.org_id.as_str()],
    )?;
    earnings(db, &emp, "2025-12", "SALARY", "RES_MAIN_5STEP", 40_000_000)?;
    earnings(db, &emp, "2025-12", "RK_STAT", "RES_RKSN_2STEP", 48_000_000)?;
    expect_count(db, "SELECT count(*) FROM pay_ndfl_ledger", 0)?;
    let mut pay = tranche(&emp, "2025-12", "2026-01-20", 88_000_000, "FINAL_H2");
    let mut restricted = ctx.clone();
    restricted.read_sensitive = false;
    assert_eq!(
        command(db, &restricted, "payroll.tranche.post", &pay)
            .unwrap_err()
            .status,
        403
    );
    let mut stale = pay.clone();
    stale["packSha256"] = json!("0".repeat(64));
    assert_eq!(
        command(db, &ctx, "payroll.tranche.post", &stale)
            .unwrap_err()
            .status,
        409
    );
    let r = command(db, &ctx, "payroll.tranche.post", &pay)?;
    assert_eq!(r["net"], money(76_614_600));
    let state = scalar(
        db,
        "SELECT count(*) FROM tax_payer_state WHERE metric_key LIKE 'payroll.cash.%'",
    )?;
    assert!(state > 0);
    tx.commit()?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(command(db, &ctx, "payroll.tranche.post", &pay)?, r);
    pay["actual"] = money(1);
    assert_eq!(
        command(db, &ctx, "payroll.tranche.post", &pay)
            .unwrap_err()
            .status,
        409
    );
    expect_count(db, "SELECT count(*) FROM hr_pay_period_tranche", 1)?;
    expect_count(
        db,
        "SELECT net_minor FROM hr_pay_period_tranche",
        76_614_600,
    )?;
    expect_count(db, "SELECT count(*) FROM pay_ndfl_ledger", 2)?;
    expect_count(
        db,
        "SELECT withheld_minor FROM pay_ndfl_ledger WHERE kbk='18210102010011000110' AND gross_base_minor=40000000 AND net_base_minor=39580000",
        5_145_400,
    )?;
    expect_count(
        db,
        "SELECT withheld_minor FROM pay_ndfl_ledger WHERE kbk='18210102210011000110' AND gross_base_minor=48000000 AND net_base_minor=48000000",
        6_240_000,
    )?;
    expect_count(db, "SELECT count(*) FROM pay_pit_deduction_ledger", 1)?;
    expect_count(
        db,
        "SELECT delta_minor FROM pay_pit_deduction_ledger WHERE base_group='RES_MAIN_5STEP' AND entitlement_month='2026-01'",
        420_000,
    )?;
    expect_count(
        db,
        "SELECT count(*) FROM tax_payer_state WHERE metric_key LIKE 'payroll.cash.%'",
        state,
    )?;
    expect_count(
        db,
        "SELECT SUM(value_minor) FROM tax_payer_state WHERE metric_key LIKE 'payroll.cash.gross_ytd::%'",
        88_000_000,
    )?;
    expect_count(
        db,
        "SELECT count(*) FROM fin_journal_entry WHERE is_sensitive_entry",
        1,
    )?;
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn contributions_follow_accrual_month() -> Result<(), Error> {
    let (_dir, host, mut ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let h = personnel(db, &ctx, 0)?;
    let gph = h.employment_id.to_string();
    let emp = primary_contract(db, &gph)?;
    let person = h.person_id;
    activate(db, &mut ctx)?;
    let settle = |month: &str| json!({"operation":"settle_contributions","calculationId":id("cal"),"personId":person,"forPeriodMonth":month});
    earnings(db, &emp, "2026-10", "SALARY", "RES_MAIN_5STEP", 295_000_000)?;
    assert_eq!(
        command(db, &ctx, "payroll.run.post", &settle("2026-10"))
            .unwrap_err()
            .status,
        422
    );
    let policy = json!({"payrollAccounts":{"RSBU":{"expense":{"code":"expense"}}},"payrollContributions":{"employerProfile":{
        "isSme":true,"primaryOkved":"26.20","shareVerified":true,"totalIncome":money(100),"profileIncome":money(84)},
        "injury":{"num":2,"den":1000}}});
    db.execute("INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES(?1,?2,'2026-10-01',2,?3)",
        params![ctx.org_id.as_str(),id("pol"),policy.to_string()])?;
    command(db, &ctx, "payroll.run.post", &settle("2026-10"))?;
    earnings(db, &emp, "2026-11", "SALARY", "RES_MAIN_5STEP", 8_000_000)?;
    earnings(db, &gph, "2026-11", "SERVICE", "RES_MAIN_5STEP", 2_000_000)?;
    let mut nov = settle("2026-11");
    let r = command(db, &ctx, "payroll.run.post", &nov)?;
    assert_eq!(command(db, &ctx, "payroll.run.post", &nov)?, r);
    nov["calculationId"] = json!(id("cal"));
    let repeat = command(db, &ctx, "payroll.run.post", &nov)?;
    assert_eq!(repeat["entryIds"], json!([]));
    let bases:[i64;4]=db.query_row("SELECT SUM(base_01_in_minor),SUM(base_01_over_minor),SUM(base_32_in_minor),SUM(base_32_over_minor)
        FROM pay_contrib_rsv_buckets_ledger WHERE for_period_month='2026-11'",[],|r|Ok([r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?]))?;
    assert_eq!(bases, [2_900_000, 1_163_950, 0, 5_936_050]);
    for (code, expected) in [("69.09", 1_936_164), ("69.11", 20_000), ("68.90", 0)] {
        let turnover:i64=db.query_row("SELECT COALESCE(SUM(l.amount_minor),0) FROM fin_journal_line l
            JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
            JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id
            WHERE e.occurred_on='2026-11-30' AND e.is_sensitive_entry AND l.side='credit' AND a.code=?1",[code],|r|r.get(0))?;
        assert_eq!(turnover, expected);
    }
    expect_count(db, "SELECT count(*) FROM pay_ndfl_ledger", 0)?;
    expect_count(
        db,
        "SELECT count(*) FROM tax_payer_state WHERE metric_key LIKE 'payroll.cash.%'",
        0,
    )?;
    tx.commit()?;
    Ok(())
}
