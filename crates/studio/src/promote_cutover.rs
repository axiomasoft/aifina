//! Promotion cutover thresholds, version guards, 1% parity verification, and REPACK space checks.

use erp_sdk_studio::promote::promote_problem;
use aifina_core::ProblemDetails;

/// Row-count threshold triggering promotion from custom JSON storage to physical tables.
pub const PROMOTE_THRESHOLD_ROWS: u64 = 100_000;
/// Read-latency p95 threshold (milliseconds, strictly greater than) triggering promotion.
pub const PROMOTE_THRESHOLD_P95_MS: u64 = 50;
/// Denominator for the 1% parity sample check (integer-only, zero floats).
pub const PARITY_SAMPLE_DIVISOR: u64 = 100;
/// Numerator for the 2.2x free-space requirement for online `REPACK`.
pub const REPACK_SPACE_NUM: u128 = 22;
/// Denominator for the 2.2x free-space requirement for online `REPACK`.
pub const REPACK_SPACE_DEN: u128 = 10;

/// Outcome of evaluating promotion thresholds against observed workload metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromotionDecision {
    /// Metrics remain within custom JSON storage limits.
    StayCustom,
    /// Promote because row count reached [`PROMOTE_THRESHOLD_ROWS`].
    PromoteByRowCount,
    /// Promote because p95 latency exceeded [`PROMOTE_THRESHOLD_P95_MS`].
    PromoteByLatencyP95,
    /// Promote because both row count and p95 latency thresholds were crossed.
    PromoteByBoth,
}

impl PromotionDecision {
    /// Returns `true` when promotion to physical storage should proceed.
    #[must_use]
    pub const fn should_promote(self) -> bool {
        !matches!(self, Self::StayCustom)
    }
}

/// Evaluates whether an entity should be promoted based on row count and p95 read latency.
#[must_use]
pub const fn evaluate_promotion_thresholds(
    row_count: u64,
    p95_latency_ms: u64,
) -> PromotionDecision {
    let over_rows = row_count >= PROMOTE_THRESHOLD_ROWS;
    let over_latency = p95_latency_ms > PROMOTE_THRESHOLD_P95_MS;
    match (over_rows, over_latency) {
        (false, false) => PromotionDecision::StayCustom,
        (true, false) => PromotionDecision::PromoteByRowCount,
        (false, true) => PromotionDecision::PromoteByLatencyP95,
        (true, true) => PromotionDecision::PromoteByBoth,
    }
}

/// Ensures an incoming promotion/row version cannot overwrite a newer version.
pub fn guard_version_advance(
    current_version: u64,
    incoming_version: u64,
) -> Result<(), ProblemDetails> {
    if incoming_version < current_version {
        return Err(promote_problem(
            409,
            "aifina.promote.stale_version",
            format!("incoming version {incoming_version} is older than current {current_version}"),
            "Refresh promotion state and retry with a version >= current.",
        ));
    }
    Ok(())
}

/// Computes the minimum number of rows required for a 1% parity sample (rounded up).
#[must_use]
pub const fn required_parity_sample_size(total_rows: u64) -> u64 {
    total_rows.div_ceil(PARITY_SAMPLE_DIVISOR)
}

/// Observed counts from a cutover read-parity sample comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParitySampleResult {
    /// Number of rows compared between source and promoted tables.
    pub sampled_rows: u64,
    /// Number of rows where source and promoted payloads differed.
    pub mismatched_rows: u64,
}

/// Proof token minted only after a 1% sample parity check completes with zero mismatches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedParityToken {
    total_rows: u64,
    sampled_rows: u64,
}

impl VerifiedParityToken {
    /// Total row count covered by the verified parity check.
    #[must_use]
    pub const fn total_rows(&self) -> u64 {
        self.total_rows
    }

    /// Number of sampled rows verified with zero mismatches.
    #[must_use]
    pub const fn sampled_rows(&self) -> u64 {
        self.sampled_rows
    }
}

/// Stops cutover if the 1% sample is incomplete or contains any mismatch.
pub fn verify_cutover_parity(
    total_rows: u64,
    sample: ParitySampleResult,
) -> Result<VerifiedParityToken, ProblemDetails> {
    let required = required_parity_sample_size(total_rows);
    if sample.sampled_rows < required {
        return Err(promote_problem(
            422,
            "aifina.promote.insufficient_sample",
            format!(
                "sampled {} rows for {total_rows} total; at least {required} required (1%)",
                sample.sampled_rows
            ),
            "Sample at least 1% of rows before cutover.",
        ));
    }
    if sample.mismatched_rows > 0 {
        return Err(promote_problem(
            409,
            "aifina.promote.parity_mismatch",
            format!(
                "cutover halted: {} mismatched rows in sample of {}",
                sample.mismatched_rows, sample.sampled_rows
            ),
            "Re-run backfill and resolve parity mismatches before cutover.",
        ));
    }
    Ok(VerifiedParityToken {
        total_rows,
        sampled_rows: sample.sampled_rows,
    })
}

/// Allows legacy table cleanup only when backed by a [`VerifiedParityToken`].
pub fn authorize_cleanup(token: Option<&VerifiedParityToken>) -> Result<(), ProblemDetails> {
    if token.is_none() {
        return Err(promote_problem(
            409,
            "aifina.promote.cleanup_without_parity",
            "legacy cleanup denied: parity check has not been verified",
            "Complete a 1% sample parity check with zero mismatches before cleanup.",
        ));
    }
    Ok(())
}

/// Computes the minimum free bytes required for `REPACK` (`2.2x` table size, rounded up).
#[must_use]
pub const fn required_repack_free_bytes(table_bytes: u64) -> u128 {
    (table_bytes as u128 * REPACK_SPACE_NUM).div_ceil(REPACK_SPACE_DEN)
}

/// Verifies that available disk space is at least `2.2x` the table size before `REPACK`.
pub fn check_repack_free_space(table_bytes: u64, free_bytes: u64) -> Result<(), ProblemDetails> {
    let required = required_repack_free_bytes(table_bytes);
    if (free_bytes as u128) < required {
        return Err(promote_problem(
            507,
            "aifina.promote.insufficient_repack_space",
            format!(
                "REPACK requires at least {required} free bytes (2.2x {table_bytes}), found {free_bytes}"
            ),
            "Free disk space or expand storage volume before running REPACK.",
        ));
    }
    Ok(())
}
