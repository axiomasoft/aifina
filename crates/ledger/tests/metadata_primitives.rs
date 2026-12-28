//! Unit boundaries for scaling, totals, document numbers and identities.
use aifina_core::{
    CurrencyCode, Money, QtyMicro, QtyScaled11, RationalRate, RoundingMode, apply_rational_rate,
};
use aifina_ledger::{
    application::totals,
    domain::{
        balance::{SLOT_COUNT, distribute, exact_micro},
        documents::print_number,
    },
};
#[test]
fn scale_requires_exact_micro_units() {
    assert_eq!(exact_micro(QtyScaled11(-100000)), Ok(QtyMicro(-1)));
    assert!(exact_micro(QtyScaled11(-99999)).is_err());
    assert!(exact_micro(QtyScaled11((i128::from(i64::MAX) + 1) * 100000)).is_err());
}
#[test]
fn totals_preserve_wire_money_and_reject_overflow() -> Result<(), String> {
    let (a, t) =
        totals(CurrencyCode::USD, vec![(140, 20), (-15, -1)]).map_err(|e| e.to_string())?;
    assert_eq!(
        serde_json::to_value(a).map_err(|e| e.to_string())?,
        serde_json::json!({"minor":"125","currency":"USD"})
    );
    assert_eq!(t.minor, 19);
    assert!(totals(CurrencyCode::USD, vec![(i64::MAX, 0), (1, 0)]).is_err());
    let rate = RationalRate::new(1, 2).map_err(|e| e.to_string())?;
    assert_eq!(apply_rational_rate(1, rate, RoundingMode::HalfUp), Ok(1));
    assert_eq!(apply_rational_rate(1, rate, RoundingMode::HalfEven), Ok(0));
    assert!(Money::new(i64::MAX, CurrencyCode::USD).is_err());
    Ok(())
}
#[test]
fn numbering_separates_year_and_node_and_enforces_width() {
    assert_eq!(
        print_number("УПД", 2026, "MAIN", 6, 1).ok().as_deref(),
        Some("УПД-2026-000001")
    );
    assert_eq!(
        print_number("УПД", 2027, "B", 2, 3).ok().as_deref(),
        Some("УПД-2027-B-03")
    );
    assert!(print_number("УПД", 2027, "B", 2, 100).is_err());
}
#[test]
fn slow_path_handles_i64_min_without_negation_overflow() {
    assert!(distribute([0; SLOT_COUNT], i64::MIN).is_err());
    let next = distribute([i64::MAX; SLOT_COUNT], i64::MIN);
    assert!(next.is_ok_and(|n| n[0] == 0 && n[1] == i64::MAX - 1));
    assert!(distribute([i64::MAX; SLOT_COUNT], 16).is_err());
}
