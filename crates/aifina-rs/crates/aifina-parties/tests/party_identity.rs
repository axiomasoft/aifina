//! Ledger-safe identities and half-open temporal reads.
use aifina_core::{
    BusinessDate, OrgId, PartyId,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_parties::domain::Party;
#[test]
fn person_uses_only_vault_reference_and_surrogate() -> Result<(), String> {
    let id = PartyId::generate();
    let mut p:Party=serde_json::from_value(serde_json::json!({"id":id,"kind":"person","name":"Private person","piiSubjectId":"sub_01J00000000000000000000000"})).map_err(|e|e.to_string())?;
    assert!(p.validate().is_err());
    p.name = format!("Физлицо #{}", id);
    assert!(p.validate().is_ok());
    assert!(PartyId::parse(OrgId::generate().as_str()).is_err());
    Ok(())
}
#[test]
fn temporal_slices_exclude_both_upper_bounds() -> Result<(), String> {
    let start = BusinessDate::new(2026, 1, 1).map_err(|e| e.to_string())?;
    let end = BusinessDate::new(2026, 2, 1).map_err(|e| e.to_string())?;
    let range = ValidInterval {
        valid_from: start,
        valid_to: Some(end),
    };
    for (date, instant, visible) in [
        (start, 9, false),
        (start, 10, true),
        (start, 19, true),
        (start, 20, false),
        (end, 19, false),
    ] {
        assert_eq!(
            range.visible(
                TemporalSlice {
                    valid_on: date,
                    known_at_ms: instant
                },
                10,
                Some(20)
            ),
            visible
        );
    }
    Ok(())
}
