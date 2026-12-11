//! Disjoint rollup and raw journal scans at a fixed committed-sequence horizon.
use std::ops::RangeInclusive;

/// Deterministic stripe for a committed journal sequence, identical on both backends.
pub const fn stripe_for_sequence(committed_seq: u64) -> u8 {
    (committed_seq % 16) as u8
}

/// Sequence bounds to bind to both branches of a single tenant and visibility snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LambdaTailPlan {
    /// Materialized prefix through the last fully published commit.
    pub rollup: Option<RangeInclusive<u64>>,
    /// Raw journal suffix strictly after that prefix.
    pub tail: Option<RangeInclusive<u64>>,
}

impl LambdaTailPlan {
    /// Construct a union of disjoint ranges. Sequence zero denotes the empty journal.
    /// The rollup source must retain its per-entry committed sequence.
    pub fn new(rollup_watermark: u64, read_through: u64) -> Self {
        let covered = rollup_watermark.min(read_through);
        Self {
            rollup: (covered > 0).then_some(1..=covered),
            tail: (covered < read_through).then(|| covered + 1..=read_through),
        }
    }

    /// Selects the appropriate version of each fact without collapsing peer rows of a commit.
    pub fn merge<'a, T: 'a>(
        &'a self,
        rollup: impl IntoIterator<Item = (u64, T)> + 'a,
        journal: impl IntoIterator<Item = (u64, T)> + 'a,
    ) -> impl Iterator<Item = T> + 'a {
        let select = |range: &'a Option<RangeInclusive<u64>>| {
            move |(seq, fact)| {
                range
                    .as_ref()
                    .is_some_and(|r| r.contains(&seq))
                    .then_some(fact)
            }
        };
        rollup
            .into_iter()
            .filter_map(select(&self.rollup))
            .chain(journal.into_iter().filter_map(select(&self.tail)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merge_uses_the_watermark_exactly_once() {
        assert_eq!(
            (1..=16)
                .map(stripe_for_sequence)
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            16
        );
        let plan = LambdaTailPlan::new(8, 10);
        assert_eq!(
            plan.merge(
                [(8, 3), (9, 40)],
                [(8, 30), (9, 4), (9, 6), (10, 5), (11, 50)]
            )
            .collect::<Vec<_>>(),
            [3, 4, 6, 5]
        );
        assert_eq!(LambdaTailPlan::new(u64::MAX, u64::MAX).tail, None);
        assert_eq!(LambdaTailPlan::new(0, 0).rollup, None);
    }
}
