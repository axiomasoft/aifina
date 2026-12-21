//! Unit tests for promotion cutover thresholds, version guards, parity checks, and REPACK space.

use aifina_studio::promote_cutover::{
    PROMOTE_THRESHOLD_P95_MS, PROMOTE_THRESHOLD_ROWS, ParitySampleResult, PromotionDecision,
    authorize_cleanup, check_repack_free_space, evaluate_promotion_thresholds,
    guard_version_advance, required_parity_sample_size, required_repack_free_bytes,
    verify_cutover_parity,
};

#[test]
fn promotion_thresholds_enforce_100k_rows_and_50ms_p95() {
    assert_eq!(
        evaluate_promotion_thresholds(PROMOTE_THRESHOLD_ROWS - 1, PROMOTE_THRESHOLD_P95_MS),
        PromotionDecision::StayCustom
    );
    assert!(!evaluate_promotion_thresholds(99_999, 50).should_promote());

    assert_eq!(
        evaluate_promotion_thresholds(PROMOTE_THRESHOLD_ROWS, 50),
        PromotionDecision::PromoteByRowCount
    );
    assert_eq!(
        evaluate_promotion_thresholds(10, PROMOTE_THRESHOLD_P95_MS + 1),
        PromotionDecision::PromoteByLatencyP95
    );
    assert_eq!(
        evaluate_promotion_thresholds(PROMOTE_THRESHOLD_ROWS, PROMOTE_THRESHOLD_P95_MS + 1),
        PromotionDecision::PromoteByBoth
    );
}

#[test]
fn stale_version_cannot_overwrite_newer_version() {
    assert!(guard_version_advance(5, 5).is_ok());
    assert!(guard_version_advance(5, 6).is_ok());
    let err = guard_version_advance(5, 4).expect_err("stale version must be rejected");
    assert_eq!(err.status, 409);
}

#[test]
fn parity_sample_stops_cutover_on_mismatch_and_gates_cleanup() {
    assert_eq!(required_parity_sample_size(0), 0);
    assert_eq!(required_parity_sample_size(1), 1);
    assert_eq!(required_parity_sample_size(100), 1);
    assert_eq!(required_parity_sample_size(101), 2);
    assert_eq!(required_parity_sample_size(100_000), 1_000);

    // Cleanup denied without verified parity.
    assert!(authorize_cleanup(None).is_err());

    // Insufficient sample rejected.
    let err = verify_cutover_parity(
        10_000,
        ParitySampleResult {
            sampled_rows: 99,
            mismatched_rows: 0,
        },
    )
    .expect_err("sample below 1% must be rejected");
    assert_eq!(err.status, 422);

    // Any mismatch stops cutover.
    let err = verify_cutover_parity(
        10_000,
        ParitySampleResult {
            sampled_rows: 100,
            mismatched_rows: 1,
        },
    )
    .expect_err("mismatch in 1% sample must halt cutover");
    assert_eq!(err.status, 409);

    // Zero mismatches mints proof token and unlocks cleanup.
    let token = verify_cutover_parity(
        10_000,
        ParitySampleResult {
            sampled_rows: 100,
            mismatched_rows: 0,
        },
    )
    .expect("clean 1% sample must verify");
    assert_eq!(token.total_rows(), 10_000);
    assert_eq!(token.sampled_rows(), 100);
    assert!(authorize_cleanup(Some(&token)).is_ok());
}

#[test]
fn repack_requires_at_least_2_2x_free_space() {
    assert_eq!(required_repack_free_bytes(1_000), 2_200);
    assert_eq!(required_repack_free_bytes(101), 223);

    assert!(check_repack_free_space(1_000, 2_200).is_ok());
    assert!(check_repack_free_space(1_000, 3_000).is_ok());
    let err = check_repack_free_space(1_000, 2_199).expect_err("below 2.2x must fail");
    assert_eq!(err.status, 507);
}
