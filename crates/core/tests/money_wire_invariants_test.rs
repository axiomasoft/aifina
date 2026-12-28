//! Wire deserialization enforces the same invariants as the validating constructors.

use aifina_core::{DateRange, RationalRate};

#[test]
fn rational_rate_rejects_non_positive_denominator_on_wire() {
    let ok: RationalRate = serde_json::from_str(r#"{"num":22,"den":122}"#).unwrap();
    assert_eq!(ok, RationalRate::new(22, 122).unwrap());
    assert!(serde_json::from_str::<RationalRate>(r#"{"num":22,"den":0}"#).is_err());
    assert!(serde_json::from_str::<RationalRate>(r#"{"num":22,"den":-122}"#).is_err());
}

#[test]
fn rational_rate_wire_shape_round_trips() {
    let rate = RationalRate::new(-5, 100).unwrap();
    let json = serde_json::to_string(&rate).unwrap();
    assert_eq!(json, r#"{"num":-5,"den":100}"#);
    assert_eq!(serde_json::from_str::<RationalRate>(&json).unwrap(), rate);
}

#[test]
fn date_range_rejects_inverted_interval_on_wire() {
    let ok: DateRange =
        serde_json::from_str(r#"{"start":"2026-01-01","end":"2026-03-31"}"#).unwrap();
    assert_eq!(ok.start().to_string(), "2026-01-01");
    assert!(
        serde_json::from_str::<DateRange>(r#"{"start":"2026-03-31","end":"2026-01-01"}"#).is_err()
    );
}

#[test]
fn accessors_expose_the_validated_values() {
    let rate = RationalRate::new(18, 118).unwrap();
    assert_eq!((rate.num(), rate.den()), (18, 118));
    assert!(RationalRate::new(1, 0).is_err());
}
