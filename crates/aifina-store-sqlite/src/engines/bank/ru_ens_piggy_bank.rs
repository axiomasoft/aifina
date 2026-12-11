//! Map confirmed journal balances and statutory due dates into the universal cash engine.
use crate::engines::bank::treasury_requests::invalid;
use aifina_core::{BusinessDate, Money, ProblemDetails};
use aifina_treasury::forecast::{query::WorkCalendar, tax_piggy_bank::ScheduledOutflow};

/// Credit in the reserved subaccount is available only to its linked obligation.
/// The signed balance already includes postings cancelling reservations on arrears.
pub(crate) fn outstanding(accrued: Money, reserved: i64) -> Result<Money, ProblemDetails> {
    if accrued.minor < 0 {
        return Err(invalid("Expected a nonnegative accrued tax obligation"));
    }
    let covered =
        Money::new(reserved.clamp(0, accrued.minor), accrued.currency).map_err(invalid)?;
    accrued.checked_sub(covered).map_err(invalid)
}

pub(crate) fn working(kind: &str) -> Result<bool, ProblemDetails> {
    match kind {
        "WORKING" | "WORKDAY" | "WORKING_DAY" | "SHORTENED" | "PRE_HOLIDAY" => Ok(true),
        "WEEKEND" | "HOLIDAY" | "NON_WORKING" => Ok(false),
        _ => Err(invalid("Unknown production calendar day kind")),
    }
}

/// A missing reference date cannot establish a statutory deadline.
pub(crate) fn verify_due(
    calendar: &WorkCalendar,
    first: BusinessDate,
    end: BusinessDate,
    row: &ScheduledOutflow,
) -> Result<(), ProblemDetails> {
    let mut day = first.max(row.due_day);
    while day <= end {
        match calendar.overrides.get(&day) {
            Some(true) => break,
            Some(false) => day = day.checked_add_days(1).map_err(invalid)?,
            None => {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.calendar_unavailable",
                    format!("Production calendar missing for {day}"),
                )
                .with_status(409));
            }
        }
    }
    Ok(())
}

#[test]
fn forecast_reserved_credit_is_capped_and_cancellations_restore_the_obligation() {
    let money = |n| Money::new(n, aifina_core::CurrencyCode::RUB).expect("minor units");
    assert_eq!(outstanding(money(80), 15).expect("funded part"), money(65));
    assert_eq!(outstanding(money(80), 100).expect("fully funded"), money(0));
    assert_eq!(
        outstanding(money(80), -5).expect("cancelled reserve"),
        money(80)
    );
}
