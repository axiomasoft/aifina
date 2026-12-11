//! ENS piggy-bank reservation math and statutory due-date calendar checks.

#![forbid(unsafe_code)]

use crate::math::PackErr;
use alloc::{collections::BTreeMap, format, string::String};
use core::ops::Bound::Included;

/// Compute uncovered tax obligation after applying clamped reserved credit (`>= 0`).
pub fn outstanding(accrued_minor: i64, reserved_minor: i64) -> Result<i64, PackErr> {
    if accrued_minor < 0 {
        return Err(PackErr::invalid(
            "Expected a nonnegative accrued tax obligation",
        ));
    }
    let covered = reserved_minor.clamp(0, accrued_minor);
    accrued_minor
        .checked_sub(covered)
        .ok_or_else(|| PackErr::invalid("outstanding tax underflow"))
}

/// Classify a production calendar day kind string.
pub fn working(kind: &str) -> Result<bool, PackErr> {
    match kind {
        "WORKING" | "WORKDAY" | "WORKING_DAY" | "SHORTENED" | "PRE_HOLIDAY" => Ok(true),
        "WEEKEND" | "HOLIDAY" | "NON_WORKING" => Ok(false),
        _ => Err(PackErr::invalid("Unknown production calendar day kind")),
    }
}

/// Verify that a statutory due date (`due_day`) has a working day within `[first, end]`
/// in the provided production calendar (`YYYY-MM-DD` -> `is_working`).
pub fn verify_due(
    calendar: &BTreeMap<String, bool>,
    first: &str,
    end: &str,
    due_day: &str,
) -> Result<(), PackErr> {
    let start = if first > due_day { first } else { due_day };
    for (_day, is_working) in calendar.range::<str, _>((Included(start), Included(end))) {
        if *is_working {
            return Ok(());
        }
    }
    if calendar
        .range::<str, _>((Included(start), Included(end)))
        .next()
        .is_none()
        && start <= end
    {
        return Err(PackErr::invalid(format!(
            "Production calendar missing for {start}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forecast_reserved_credit_is_capped_and_cancellations_restore_obligation() {
        assert_eq!(outstanding(80, 15).expect("funded part"), 65);
        assert_eq!(outstanding(80, 100).expect("fully funded"), 0);
        assert_eq!(outstanding(80, -5).expect("cancelled reserve"), 80);
        assert!(working("SHORTENED").expect("shortened"));
        assert!(!working("HOLIDAY").expect("holiday"));
    }
}
