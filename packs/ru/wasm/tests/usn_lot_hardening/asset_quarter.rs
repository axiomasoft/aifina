//! Quarter schedules and catch-up against the supplied filing calendar.
use super::{CODE, DATE, evaluate, expense, money, root, run};
use aifina_pack_ru_wasm::{
    json::{as_obj, req_bool},
    math::PackErr,
};

fn asset(date: &str, prior: i64) -> String {
    format!(
        r#""rows":[{{"root_cost_lot_id":"{}","category":"FA_QUARTERLY_SHARE","event_date":"{date}","paid_on":"2026-03-16","commissioned_on":"2026-04-01","paid_cost":{},"recognized":{},"pre_transition_asset":false,"useful_life_months":48}}]"#,
        root(1),
        money(100_001),
        money(prior)
    )
}

#[test]
fn schedule_closes_residual_once_and_catches_up_by_operation_date() -> Result<(), PackErr> {
    assert!(run(CODE, &asset("2026-06-29", 0))?.is_empty());
    let small = asset(DATE, 0).replace("100001", "1");
    let ds = run(CODE, &small)?;
    assert_eq!(ds.len(), 1);
    expense(&ds[0], 1, "FA_QUARTERLY_SHARE", "2026-06-30", 1, 1)?;
    let schedule = [
        ("2026-06-30", 0, 33_334, 33_334),
        ("2026-09-30", 33_334, 33_334, 66_668),
        ("2026-12-31", 66_668, 33_333, 100_001),
    ];
    let catch_up = run(CODE, &asset(DATE, 0))?;
    assert_eq!(catch_up.len(), 3);
    for ((date, prior, amount, target), late) in schedule.into_iter().zip(catch_up) {
        let ds = run(CODE, &asset(date, prior))?;
        assert_eq!(ds.len(), 1);
        for d in [&ds[0], &late] {
            expense(d, 1, "FA_QUARTERLY_SHARE", date, amount, target)?;
        }
        assert!(run(CODE, &asset(date, target))?.is_empty());
    }
    Ok(())
}

#[test]
fn catch_up_refuses_a_locked_intermediate_quarter() -> Result<(), PackErr> {
    let calendar = r#""period_locks":[{"period_start":"2026-04-01","period_end":"2026-06-30","lock_status":"OPEN"},{"period_start":"2026-07-01","period_end":"2026-09-30","lock_status":"FILED_LOCKED"},{"period_start":"2026-10-01","period_end":"2026-12-31","lock_status":"OPEN"}]"#;
    let close = |prior| run(CODE, &format!("{calendar},{}", asset(DATE, prior)));
    assert!(matches!(close(0), Err(e) if e.code == "aifina.tax.period_locked"));
    let row_locks = asset(DATE, 0).replacen('{', &format!("{{{calendar},"), 1);
    assert!(matches!(run(CODE, &row_locks), Err(e) if e.code == "aifina.tax.period_locked"));
    let ds = close(66_668)?;
    assert_eq!(ds.len(), 1);
    expense(&ds[0], 1, "FA_QUARTERLY_SHARE", DATE, 33_333, 100_001)
}

#[test]
fn quarterly_validator_checks_calendar_day_lock_and_paid_ceiling() -> Result<(), PackErr> {
    let op = "ru.usn.asset_quarter";
    let mid = evaluate(op, r#"{"quarter_end":"2026-09-29"}"#)?;
    assert!(!req_bool(
        as_obj(&mid, "mid-quarter")?,
        "quarter_close_required"
    )?);
    let locked = r#"{"quarter_end":"2026-12-31","period_lock_status":"FILED_LOCKED"}"#;
    assert!(matches!(evaluate(op, locked), Err(e) if e.code == "aifina.tax.period_locked"));
    let validate = |date, amount| {
        evaluate(
            op,
            &format!(
                r#"{{"quarter_end":"2026-12-31","operation_date":"{date}","currency":"RUB","paid":{},"gross":{},"prior_recognized":{},"expense_gr5":{},"new_recognized":{}}}"#,
                money(100_001),
                money(150_000),
                money(66_668),
                money(amount),
                money(66_668 + amount)
            ),
        )
    };
    for result in [validate("2026-12-30", 33_333), validate(DATE, 33_334)] {
        assert!(matches!(result, Err(e) if e.code == "aifina.tax.invalid_input"));
    }
    let valid = validate(DATE, 33_333)?;
    let m = as_obj(&valid, "quarter")?;
    assert!(req_bool(m, "quarter_close_required")?);
    assert_eq!(super::minor(m, "new_recognized")?, 100_001);
    Ok(())
}
