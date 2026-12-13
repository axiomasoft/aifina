//! Quantization and signed native projection boundaries.
#![forbid(unsafe_code)]
use aifina_treasury::categorization_memory::Embedding;
use serde_json::json;

#[test]
fn signed_little_endian_and_projection_bounds() -> Result<(), Box<dyn std::error::Error>> {
    let parse = |values: Vec<i16>| {
        serde_json::from_value::<Embedding>(json!({
            "modelRevision":Embedding::MODEL,"values":values
        }))
    };
    let mut values = vec![0; 512];
    values[511] = -1024;
    let q = parse(values)?;
    let mut bytes = [0; 1024];
    bytes[1023] = 4;
    assert_eq!(q.similarity(&bytes)?, -1_048_576);
    bytes[1023] = 252;
    assert_eq!(q.similarity(&bytes)?, 1_048_576);
    for bad in [&bytes[..1023], &[0; 1024], &[0; 1025], &[127; 1024]] {
        assert!(q.similarity(bad).is_err());
    }
    for n in [1011, 1012, 1036, 1037] {
        let mut v = vec![0; 512];
        v[0] = n;
        assert_eq!(parse(v)?.projection().is_ok(), matches!(n, 1012 | 1036));
    }
    Ok(())
}

#[test]
fn scope_precedes_channel_ranks_even_for_the_nearest_match()
-> Result<(), Box<dyn std::error::Error>> {
    use aifina_core::{OrgId, PartyId, PrefixedUlid};
    use aifina_ports::scenario::CategorizationMemory;
    use aifina_treasury::categorization_memory::TenantCategorizationMemoryRrf as Rrf;
    let org = OrgId::generate();
    let account = PrefixedUlid::generate("pay")?;
    let party = PartyId::generate();
    let row = |org: &OrgId,
               account: &PrefixedUlid,
               party: &PartyId,
               purpose: &str,
               category: &str,
               count| CategorizationMemory {
        org_id: org.to_owned(),
        account_id: account.to_owned(),
        party_id: party.to_owned(),
        purpose_key: purpose.into(),
        category: category.into(),
        confirmed_count: count,
    };
    let rows = [
        row(&OrgId::generate(), &account, &party, "Rent", "foreign", 999),
        row(
            &org,
            &PrefixedUlid::generate("pay")?,
            &party,
            "Rent",
            "other",
            999,
        ),
        row(&org, &account, &party, "Rent", "unconfirmed", 0),
        row(&org, &account, &party, "Rent", "lease", 1),
        row(
            &org,
            &account,
            &PartyId::generate(),
            "Storage",
            "warehouse",
            2,
        ),
    ];
    assert_eq!(
        Rrf::rank(&org, &account, &party, "Rent", &rows),
        [("lease", 32_786_884)]
    );
    let scores = rows
        .iter()
        .zip([Some(999), Some(999), Some(999), Some(-5), Some(7)]);
    assert_eq!(
        Rrf::hybrid(&org, &account, &party, "Rent", scores),
        [("lease", 48_915_916), ("warehouse", 16_393_442)]
    );
    Ok(())
}
