//! Pure RFC 8785 JCS + `BLAKE3` canonicalizer and bijection verifier for `fin_dimension_set`.
//!
//! Uses `aifina_core::canonicalize_jcs_bytes` (`T04`, `T06`, zero raw `serde_json::to_string`)
//! and 32-byte `blake3::hash` (64 lowercase hex characters).

use std::collections::BTreeMap;

use aifina_core::{PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};
use serde::{Deserialize, Serialize};

use super::dimension_registry::{DimensionRegistry, ExtraDimTypeCode, MAX_EXTRA_DIMENSIONS};

/// Canonicalized extra-dimension tuple ready for idempotent `fin_dimension_set` interning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CanonicalDimensionSet {
    /// 64 lowercase hex characters of `blake3::hash(dims_jcs.as_bytes())`.
    pub canonical_blake3_hex: String,
    /// RFC 8785 JCS canonical JSON object (`{"ITEM":"...","WAREHOUSE":"..."}`).
    pub dims_jcs: String,
    /// Exact typed dimension entries forming a bijection with `dims_jcs`.
    pub entries: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
}

impl CanonicalDimensionSet {
    /// Number of extra dimensions (`1..=16`).
    #[must_use]
    pub fn dim_count(&self) -> usize {
        self.entries.len()
    }
}

/// Persisted / interned `fin_dimension_set` descriptor returned to callers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InternedDimensionSet {
    /// Stable deduplicated `fin_dimension_set.id` (`dim_01J...`).
    pub dimension_set_id: PrefixedUlid,
    /// 64 lowercase hex BLAKE3 digest.
    pub canonical_blake3_hex: String,
    /// Canonical RFC 8785 JCS object text.
    pub dims_jcs: String,
    /// Exact count (`1..=16`).
    pub dim_count: i64,
    /// Typed child entries (`fin_dimension_set_entry`).
    pub entries: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
    /// True when newly inserted, false when reused from existing deduplicated pool.
    pub created: bool,
}

/// Canonicalizes `extra_dims` into RFC 8785 JCS and computes its 32-byte `BLAKE3` digest.
///
/// - Empty input returns `Ok(None)` so `fin_journal_line.dimension_set_id` remains `NULL`.
/// - More than 16 entries returns `ERR_DIMENSION_COUNT_EXCEEDED`.
/// - Key insertion order is completely irrelevant: output `dims_jcs` and `canonical_blake3_hex`
///   are byte-identical across all permutations.
pub fn canonicalize_extra_dimensions(
    extra_dims: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
) -> Result<Option<CanonicalDimensionSet>, ProblemDetails> {
    if extra_dims.is_empty() {
        return Ok(None);
    }
    if extra_dims.len() > MAX_EXTRA_DIMENSIONS {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.dimension_count_exceeded",
            format!(
                "ERR_DIMENSION_COUNT_EXCEEDED: received {} dimensions, maximum is {MAX_EXTRA_DIMENSIONS}",
                extra_dims.len()
            ),
        )
        .with_status(422));
    }

    let wire_map: BTreeMap<&'static str, &str> = extra_dims
        .iter()
        .map(|(code, ulid)| (code.as_str(), ulid.as_str()))
        .collect();
    let jcs_bytes = canonicalize_jcs_bytes(&wire_map).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.ledger.dimension_jcs_error",
            format!("failed to canonicalize dimension tuple: {e}"),
        )
        .with_status(500)
    })?;
    let dims_jcs = String::from_utf8(jcs_bytes.clone()).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.ledger.dimension_jcs_error",
            format!("non-UTF8 JCS bytes: {e}"),
        )
        .with_status(500)
    })?;
    let canonical_blake3_hex = blake3::hash(&jcs_bytes).to_hex().to_string();

    let result = CanonicalDimensionSet {
        canonical_blake3_hex,
        dims_jcs,
        entries: extra_dims.clone(),
    };
    verify_dimension_set_bijection(
        &result.dims_jcs,
        &result.canonical_blake3_hex,
        &result.entries,
    )?;
    Ok(Some(result))
}

/// Verifies strict bijection between stored `dims_jcs`, `canonical_blake3_hex`, and child
/// `fin_dimension_set_entry` rows. Any byte divergence or missing/extra child row fails closed.
pub fn verify_dimension_set_bijection(
    stored_dims_jcs: &str,
    stored_blake3_hex: &str,
    entries: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
) -> Result<(), ProblemDetails> {
    if entries.is_empty() || entries.len() > MAX_EXTRA_DIMENSIONS {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.dimension_set_corrupt",
            format!(
                "ERR_DIMENSION_SET_BIJECTION: invalid entry count {} (expected 1..={MAX_EXTRA_DIMENSIONS})",
                entries.len()
            ),
        )
        .with_status(409));
    }
    scan_json_strict(stored_dims_jcs.as_bytes()).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.ledger.dimension_set_corrupt",
            format!("ERR_DIMENSION_SET_BIJECTION: invalid stored JCS: {e}"),
        )
        .with_status(409)
    })?;
    let parsed_raw: BTreeMap<String, String> =
        serde_json::from_str(stored_dims_jcs).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.dimension_set_corrupt",
                format!("ERR_DIMENSION_SET_BIJECTION: stored JCS must be flat object: {e}"),
            )
            .with_status(409)
        })?;
    let raw_pairs: Vec<(String, String)> = parsed_raw.into_iter().collect();
    let parsed_entries = DimensionRegistry::validate_raw_extra_pairs(&raw_pairs)?;
    if &parsed_entries != entries {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.dimension_set_corrupt",
            "ERR_DIMENSION_SET_BIJECTION: stored JCS does not match child entries",
        )
        .with_status(409));
    }
    let expected_wire: BTreeMap<&'static str, &str> = entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let expected_bytes = canonicalize_jcs_bytes(&expected_wire).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.ledger.dimension_set_corrupt",
            format!("ERR_DIMENSION_SET_BIJECTION: canonicalization error: {e}"),
        )
        .with_status(500)
    })?;
    if stored_dims_jcs.as_bytes() != expected_bytes.as_slice() {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.dimension_set_corrupt",
            "ERR_DIMENSION_SET_BIJECTION: non-canonical dims_jcs bytes",
        )
        .with_status(409));
    }
    let expected_hex = blake3::hash(&expected_bytes).to_hex().to_string();
    if stored_blake3_hex != expected_hex {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.dimension_digest_mismatch",
            "ERR_DIMENSION_DIGEST_MISMATCH: stored BLAKE3 digest does not match canonical bytes",
        )
        .with_status(409));
    }
    Ok(())
}

/// Verifies that an existing row fetched after a digest conflict has identical canonical JCS bytes
/// to the incoming canonical set; mismatch triggers rollback.
pub fn verify_conflict_bytes_match(
    incoming: &CanonicalDimensionSet,
    stored_dims_jcs: &str,
    stored_blake3_hex: &str,
    stored_entries: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
) -> Result<(), ProblemDetails> {
    if stored_blake3_hex != incoming.canonical_blake3_hex || stored_dims_jcs != incoming.dims_jcs {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.dimension_digest_collision",
            "ERR_DIMENSION_DIGEST_COLLISION: stored canonical bytes differ for matching BLAKE3 digest",
        )
        .with_status(409));
    }
    verify_dimension_set_bijection(stored_dims_jcs, stored_blake3_hex, stored_entries)
}
