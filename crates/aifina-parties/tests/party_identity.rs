//! Ledger-safe identities and half-open temporal reads.
use aifina_core::{
    BusinessDate, OrgId, PartyId, PrefixedUlid,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_parties::adapters::catalog_name;
use aifina_parties::domain::{
    Party,
    contracts::{Identifier, IdentifierSchemeConfig},
};
#[test]
fn person_uses_only_vault_reference_and_surrogate() -> Result<(), String> {
    let id = PartyId::generate();
    let mut p:Party=serde_json::from_value(serde_json::json!({"id":id,"kind":"person","name":"Private person","piiSubjectId":"sub_01J00000000000000000000000"})).map_err(|e|e.to_string())?;
    assert!(p.validate().is_err());
    assert!(catalog_name(&p).is_err());
    p.name = format!("Person #{id}");
    assert!(p.validate().is_ok());
    assert_eq!(
        catalog_name(&p).map_err(|e| e.code)?,
        format!("Физлицо #{id}")
    );
    p.pii_subject_id = None;
    assert!(p.validate().is_err());
    assert!(catalog_name(&p).is_err());
    assert!(PartyId::parse(OrgId::generate().as_str()).is_err());
    Ok(())
}
#[test]
fn identifier_scheme_policy_enforces_allowed_and_vault_only_sets() -> Result<(), String> {
    let config = IdentifierSchemeConfig {
        allowed_schemes: &["ext.tax_id", "ext.personal_id"],
        vault_only_schemes: &["ext.personal_id"],
    };
    let party = PartyId::generate();
    let make = |scheme: &str, value: &str| -> Result<Identifier, String> {
        Ok(Identifier {
            id: PrefixedUlid::generate("pid").map_err(|e| e.to_string())?,
            party_id: party.clone(),
            scheme: scheme.to_owned(),
            value: value.to_owned(),
            valid_from: 100,
            valid_to: None,
        })
    };
    assert!(
        make("ext.tax_id", "1234567890")?
            .validate(false, &config)
            .is_ok()
    );
    assert!(
        make("ext.unknown", "1234567890")?
            .validate(false, &config)
            .is_err()
    );
    assert!(
        make("ext.personal_id", "plain-personal-id")?
            .validate(false, &config)
            .is_err()
    );
    assert!(
        make("ext.personal_id", "sub_01J00000000000000000000001")?
            .validate(false, &config)
            .is_ok()
    );
    assert!(
        make("ext.tax_id", "1234567890")?
            .validate(true, &config)
            .is_err()
    );
    assert!(
        make("ext.tax_id", "sub_01J00000000000000000000001")?
            .validate(true, &config)
            .is_ok()
    );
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
