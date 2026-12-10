use super::mock_repo::rub;
use aifina_config_payroll::domain::{M1PayrollLiteCalculator, SalaryProrationInput};
use aifina_core::RoundingMode;
use serde_json::json;

#[test]
fn salary_proration_golden_40000_90000_50000_and_money_wire() -> Result<(), String> {
    let run = |sal, norm, h1, tot| {
        let inp = SalaryProrationInput {
            monthly_salary: rub(sal),
            scheduled_units: norm,
            worked_units_first_half: h1,
            worked_units_total: tot,
            rounding: RoundingMode::HalfUp,
        };
        M1PayrollLiteCalculator::calculate_salary_proration(&inp).map_err(|e| e.detail)
    };
    let r = run(100_000, 20, 8, 18)?;
    assert_eq!(
        (
            r.advance_first_half.minor,
            r.monthly_gross.minor,
            r.remainder_before_withholding.minor
        ),
        (40_000, 90_000, 50_000)
    );
    let wire = serde_json::to_value(r).map_err(|e| e.to_string())?;
    assert_eq!(
        wire["advanceFirstHalf"],
        json!({"currency": "RUB", "minor": "40000"})
    );
    assert_eq!(
        wire["monthlyGross"],
        json!({"currency": "RUB", "minor": "90000"})
    );
    let h = run(200_000, 160, 72, 152)?;
    assert_eq!(
        (
            h.advance_first_half.minor,
            h.monthly_gross.minor,
            h.remainder_before_withholding.minor
        ),
        (90_000, 190_000, 100_000)
    );
    Ok(())
}
