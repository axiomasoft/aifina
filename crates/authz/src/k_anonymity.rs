//! `k >= 3` and `<= 50%` single-contributor dominance guard for sensitive payroll summaries.

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;

pub use crate::payroll_aggregation::{
    MIN_K_ANONYMITY, PayrollAccrualInput, PayrollPostingBucket, StickyPayrollRouter,
};
pub use crate::product_catalogs::DefaultKAnonymityGuard;
pub use crate::spi::{KAnonymityGuard, KAnonymityVerdict};

/// Evaluated sticky cohort state for a target reporting period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StickyCohortPlan {
    /// Non-rolled-up `(direction_id, cost_account) -> distinct_people` buckets.
    pub unrolled: BTreeMap<(Option<String>, String), usize>,
    /// Distinct person count in the rolled-up company-wide overhead pool.
    pub pool_k: usize,
}

/// Verifies that the configured `min_k_anonymity` matches [`MIN_K_ANONYMITY`] (`k >= 3`).
pub fn validate_min_k_anonymity(configured_k: usize) -> Result<(), ProblemDetails> {
    if configured_k != MIN_K_ANONYMITY {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "min_k_anonymity mismatch",
        )
        .with_status(422));
    }
    Ok(())
}

/// Evaluates `k >= 3` and `<= 50%` dominance across chronological periods up to `target_period`.
///
/// Once a `(direction_id, cost_account)` bucket rolls up in a fiscal year, it remains rolled up
/// for all subsequent periods in that year. Returns `403` if the target period's disclosed pool
/// fails contributor protection.
pub fn evaluate_sticky_cohort<P: Ord + PartialEq>(
    periods: impl IntoIterator<Item = (P, Vec<PayrollAccrualInput>)>,
    target_period: &P,
) -> Result<StickyCohortPlan, ProblemDetails> {
    let mut router = StickyPayrollRouter::default();
    let mut target_buckets = Vec::new();
    let mut target_ok = true;

    for (period, inputs) in periods {
        let res = router.summary_for_egress(&inputs);
        if &period == target_period {
            (target_buckets, target_ok) = res;
        }
    }

    if !target_ok {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.summary_pool_identifiable",
            "identifiable pool",
        )
        .with_status(403));
    }

    let mut unrolled = BTreeMap::new();
    let mut pool_k = 0usize;
    for bucket in target_buckets {
        if bucket.rolled_up && bucket.direction_id.is_none() {
            pool_k = bucket.distinct_people;
        } else {
            unrolled.insert(
                (bucket.direction_id, bucket.cost_account),
                bucket.distinct_people,
            );
        }
    }
    Ok(StickyCohortPlan { unrolled, pool_k })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::OrgId;

    #[test]
    fn sticky_cohort_rejects_identifiable_pool_and_preserves_unrolled_buckets() {
        let org = OrgId::from_parts(0, 0, 1);
        let mk = |person: &str, gross: i64| PayrollAccrualInput {
            org_id: org.clone(),
            fiscal_year: 2026,
            direction_id: Some("dir_01".into()),
            cost_account: "20.01".into(),
            person_id: person.into(),
            gross_minor: gross,
            is_executive_secret: false,
        };
        let period = "2026-01";
        // Dominant contributor (700 > 50% of 1000) triggers rollup; single bucket -> identifiable pool.
        let dominant = vec![mk("p1", 700), mk("p2", 200), mk("p3", 100)];
        assert!(evaluate_sticky_cohort([(period, dominant)], &period).is_err());

        // Balanced contributors (400, 300, 300) pass k >= 3 and <= 50% dominance.
        let balanced = vec![mk("p1", 400), mk("p2", 300), mk("p3", 300)];
        let plan = evaluate_sticky_cohort([(period, balanced)], &period).expect("balanced");
        assert_eq!(
            plan.unrolled.get(&(Some("dir_01".into()), "20.01".into())),
            Some(&3)
        );
    }
}
