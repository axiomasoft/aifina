//! O(1) commutative RFC 8785 JCS `XOR-SHA256` cutover verifier and FNV-1a advisory lock keys.

use aifina_core::{ProblemDetails, ProblemKind, canonicalize_jcs_bytes};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Maximum rows per Phase 2 backfill batch (`T07` bind-parameter parity).
pub const BACKFILL_MAX_BATCH_ROWS: usize = 500;
/// Maximum PostgreSQL identifier byte length (`NAMEDATALEN - 1`).
pub const PG_IDENT_MAX_BYTES: usize = 63;

/// Builds a canonical RFC 9457 [`ProblemDetails`] for `Promote to Code Module` errors with `hint`.
#[must_use]
pub fn promote_problem(
    status: u16,
    code: &str,
    detail: impl Into<String>,
    hint: impl Into<String>,
) -> ProblemDetails {
    let mut err = ProblemDetails::from_code(code, detail)
        .with_status(status)
        .with_hint(hint);
    let suffix = code
        .strip_prefix("aifina.promote.")
        .unwrap_or(code)
        .replace('_', "-");
    err.problem_type = format!("urn:aifina:problem:promote:{suffix}");
    err.category = match status {
        409 => ProblemKind::ConflictFailure.as_category().to_owned(),
        403 => ProblemKind::PermissionFailure.as_category().to_owned(),
        _ => ProblemKind::ValidationFailure.as_category().to_owned(),
    };
    err
}

pub(crate) fn bad_req(code: &str, detail: impl ToString, hint: &str) -> ProblemDetails {
    promote_problem(422, code, detail.to_string(), hint)
}

/// Incremental O(1) commutative 32-byte `XOR-SHA256` row accumulator (`0` `SEQ SCAN` at cutover).
pub fn xor_accumulate_row(acc: &mut [u8; 32], prefixed_ulid: &str, row_jcs_bytes: &[u8]) {
    let mut h = Sha256::new();
    h.update(b"aifina:promote-row:v1\0");
    h.update(prefixed_ulid.as_bytes());
    h.update(b"\0");
    h.update(row_jcs_bytes);
    for (a, b) in acc.iter_mut().zip(h.finalize().iter()) {
        *a ^= *b;
    }
}

/// Canonicalizes `row` with RFC 8785 JCS and XOR-accumulates its 32-byte digest into `acc`.
pub fn xor_accumulate_canonical<T: Serialize>(
    acc: &mut [u8; 32],
    prefixed_ulid: &str,
    row: &T,
) -> Result<(), ProblemDetails> {
    let jcs = canonicalize_jcs_bytes(row).map_err(|e| {
        bad_req(
            "aifina.promote.jcs_canonicalization_failed",
            e,
            "Use valid JCS without floats.",
        )
    })?;
    xor_accumulate_row(acc, prefixed_ulid, &jcs);
    Ok(())
}

/// O(1) triple-parity snapshot compared across `cst_*` and `plg_<short>_<uid8>` at Phase 3.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CutoverSnapshot {
    /// Total rows visible in the scoped `(org_id, is_sandbox, entity)` slice.
    pub row_count: u64,
    /// Exact integer sum of monetary minor units (`i128`, `0` float).
    pub total_amount_minor: i128,
    /// Order-independent 32-byte `XOR-SHA256` over canonical RFC 8785 JCS rows.
    pub xor_sha256: [u8; 32],
}

/// Verifies exact triple parity (`count`, `SUM(amount_minor)`, `xor_sha256`); returns `409` on drift.
pub fn verify_cutover_parity(
    cst: &CutoverSnapshot,
    plg: &CutoverSnapshot,
) -> Result<(), ProblemDetails> {
    if cst.row_count != plg.row_count {
        return Err(promote_problem(
            409,
            "aifina.promote.row_count_mismatch",
            format!("cst {} != plg {}", cst.row_count, plg.row_count),
            "Roll back to zero_ddl_cst and inspect lag.",
        ));
    }
    if cst.total_amount_minor != plg.total_amount_minor {
        return Err(promote_problem(
            409,
            "aifina.promote.amount_sum_mismatch",
            format!(
                "cst {} != plg {}",
                cst.total_amount_minor, plg.total_amount_minor
            ),
            "Monetary drift blocked cutover; rolled back.",
        ));
    }
    if cst.xor_sha256 != plg.xor_sha256 {
        return Err(promote_problem(
            409,
            "aifina.promote.xor_digest_mismatch",
            format!(
                "cst {} != plg {}",
                hex::encode(cst.xor_sha256),
                hex::encode(plg.xor_sha256)
            ),
            "Digest drift blocked cutover; rolled back.",
        ));
    }
    Ok(())
}

/// Deterministic 32-bit FNV-1a hash (`offset=0x811c9dc5`, `prime=0x01000193`).
#[must_use]
pub fn fnv1a32(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5_u32, |h, &b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// Deterministic `pg_advisory_xact_lock` key for `(org_id || ':' || ir_uid)`.
#[must_use]
pub fn advisory_lock_key_fnv1a32(org_id: &str, ir_uid: &str) -> i64 {
    i64::from(fnv1a32(format!("{org_id}:{ir_uid}").as_bytes()).cast_signed())
}
