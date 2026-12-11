//! Property & edge-case tests for permutation-invariant `BLAKE3` dimension set canonicalization
//! (`PROP-P3.2-01`, `1 000` random permutation cases, zero DB).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{PrefixedUlid, ProblemDetails};
use aifina_ledger::domain::dimensions::{
    DimensionRegistry, ExtraDimTypeCode, MAX_EXTRA_DIMENSIONS, canonicalize_extra_dimensions,
    verify_conflict_bytes_match, verify_dimension_set_bijection,
};
use proptest::prelude::*;

fn ulid(prefix: &str) -> Result<PrefixedUlid, String> {
    PrefixedUlid::generate(prefix).map_err(|e| e.to_string())
}

fn err_code<T>(res: Result<T, ProblemDetails>) -> Result<String, String> {
    match res {
        Err(p) => Ok(p.code),
        Ok(_) => Err(String::from("expected Err")),
    }
}

fn arb_dim_subset() -> impl Strategy<Value = Vec<(ExtraDimTypeCode, String)>> {
    let all = ExtraDimTypeCode::all().to_vec();
    prop::sample::subsequence(all, 1..=9).prop_flat_map(|codes| {
        let len = codes.len();
        prop::collection::vec(any::<u64>(), len).prop_map(move |seeds| {
            codes
                .iter()
                .zip(seeds)
                .map(|(&code, seed)| {
                    const CROCK: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
                    let mut body = [b'0'; 26];
                    body[0] = CROCK[(seed & 7) as usize];
                    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    for slot in &mut body[1..] {
                        x = x
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407);
                        *slot = CROCK[((x >> 59) & 31) as usize];
                    }
                    let body_str = String::from_utf8(body.to_vec()).unwrap_or_default();
                    (code, format!("dim_{body_str}"))
                })
                .collect()
        })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]
    #[test]
    fn prop_permutation_invariant_blake3_interning(
        pairs in arb_dim_subset(),
        rotate_by in 0usize..16usize,
    ) {
        let forward_pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(c, id)| (c.as_str().to_owned(), id.clone()))
            .collect();
        let mut reversed_pairs = forward_pairs.clone();
        reversed_pairs.reverse();
        let mut rotated_pairs = forward_pairs.clone();
        let rot = rotate_by % rotated_pairs.len();
        rotated_pairs.rotate_left(rot);

        let m_fwd = DimensionRegistry::validate_raw_extra_pairs(&forward_pairs)
            .map_err(|e| TestCaseError::fail(e.detail))?;
        let m_rev = DimensionRegistry::validate_raw_extra_pairs(&reversed_pairs)
            .map_err(|e| TestCaseError::fail(e.detail))?;
        let m_rot = DimensionRegistry::validate_raw_extra_pairs(&rotated_pairs)
            .map_err(|e| TestCaseError::fail(e.detail))?;

        let c_fwd = canonicalize_extra_dimensions(&m_fwd)
            .map_err(|e| TestCaseError::fail(e.detail))?
            .ok_or_else(|| TestCaseError::fail("expected non-empty"))?;
        let c_rev = canonicalize_extra_dimensions(&m_rev)
            .map_err(|e| TestCaseError::fail(e.detail))?
            .ok_or_else(|| TestCaseError::fail("expected non-empty"))?;
        let c_rot = canonicalize_extra_dimensions(&m_rot)
            .map_err(|e| TestCaseError::fail(e.detail))?
            .ok_or_else(|| TestCaseError::fail("expected non-empty"))?;

        prop_assert_eq!(&c_fwd.dims_jcs, &c_rev.dims_jcs);
        prop_assert_eq!(&c_fwd.dims_jcs, &c_rot.dims_jcs);
        prop_assert_eq!(&c_fwd.canonical_blake3_hex, &c_rev.canonical_blake3_hex);
        prop_assert_eq!(&c_fwd.canonical_blake3_hex, &c_rot.canonical_blake3_hex);
        prop_assert_eq!(c_fwd.canonical_blake3_hex.len(), 64);
        prop_assert!(
            c_fwd
                .canonical_blake3_hex
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        prop_assert_eq!(c_fwd.dim_count(), pairs.len());
        prop_assert!(
            verify_dimension_set_bijection(
                &c_fwd.dims_jcs,
                &c_fwd.canonical_blake3_hex,
                &c_fwd.entries,
            )
            .is_ok()
        );
    }
}

#[test]
fn empty_set_returns_none_and_invalid_inputs_are_rejected() -> Result<(), String> {
    let empty = BTreeMap::new();
    assert!(
        canonicalize_extra_dimensions(&empty)
            .map_err(|e| e.detail)?
            .is_none()
    );

    for forbidden in ["PARTY", "CONTRACT", "DIRECTION", "ARTICLE", "OPEN_ITEM"] {
        let err = DimensionRegistry::validate_raw_extra_pairs(&[(
            forbidden.to_owned(),
            ulid("pty")?.to_string(),
        )])
        .err()
        .ok_or_else(|| format!("expected reject for {forbidden}"))?;
        assert_eq!(err.status, 422, "expected 422 for {forbidden}");
    }

    assert_eq!(
        err_code(DimensionRegistry::validate_raw_extra_pairs(&[(
            "ANYREF".to_owned(),
            ulid("ref")?.to_string(),
        )]))?,
        "aifina.ledger.unknown_dimension_type"
    );

    assert_eq!(
        err_code(DimensionRegistry::validate_raw_extra_pairs(&[
            ("ITEM".to_owned(), ulid("itm")?.to_string()),
            ("ITEM".to_owned(), ulid("itm")?.to_string()),
        ]))?,
        "aifina.ledger.duplicate_dimension_type"
    );

    let mut seventeen = Vec::with_capacity(MAX_EXTRA_DIMENSIONS + 1);
    for _ in 0..=MAX_EXTRA_DIMENSIONS {
        seventeen.push(("ITEM".to_owned(), ulid("itm")?.to_string()));
    }
    assert_eq!(
        err_code(DimensionRegistry::validate_raw_extra_pairs(&seventeen))?,
        "aifina.ledger.dimension_count_exceeded"
    );

    let mut map = BTreeMap::new();
    map.insert(ExtraDimTypeCode::Item, ulid("itm")?);
    map.insert(ExtraDimTypeCode::Warehouse, ulid("whs")?);
    let canonical = canonicalize_extra_dimensions(&map)
        .map_err(|e| e.detail)?
        .ok_or("expected non-empty")?;
    let mut tampered = map.clone();
    tampered.insert(ExtraDimTypeCode::Item, ulid("itm")?);
    let tampered_canonical = canonicalize_extra_dimensions(&tampered)
        .map_err(|e| e.detail)?
        .ok_or("expected non-empty")?;
    assert_eq!(
        err_code(verify_conflict_bytes_match(
            &canonical,
            &tampered_canonical.dims_jcs,
            &canonical.canonical_blake3_hex,
            &tampered,
        ))?,
        "aifina.ledger.dimension_digest_collision"
    );
    Ok(())
}
