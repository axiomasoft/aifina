//! Exact Hamilton largest-remainder monetary allocation and cumulative target planning.
//!
//! Pure `i128` arithmetic (`#![forbid(unsafe_code)]`, zero floating-point):
//! - Sum conservation: `Σ allocated == total`
//! - Exact sign antisymmetry: `allocate(-x) == -allocate(x)`
//! - Deterministic keyed tie-breaking: `(remainder DESC, weight DESC, key ASC (byte-wise))`

use std::cmp::Ordering;
use std::collections::BTreeMap;

use thiserror::Error;

use crate::money::{Money, MoneyError};

/// Errors produced by [`MoneyAllocation`] operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AllocationError {
    /// Input weights or buckets list was empty.
    #[error("allocation buckets must be non-empty")]
    EmptyBuckets,

    /// Duplicate bucket key detected in keyed allocation.
    #[error("duplicate allocation bucket key `{0}`")]
    DuplicateKey(String),

    /// Negative weight supplied to Hamilton allocation.
    #[error("allocation weights must be >= 0")]
    NegativeWeight,

    /// Total weight across all buckets was zero.
    #[error("sum of allocation weights must be > 0")]
    ZeroTotalWeight,

    /// Underlying monetary arithmetic, currency mismatch, or overflow error.
    #[error("{0}")]
    Money(#[from] MoneyError),
}

/// One weighted bucket for cumulative target delta planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetBucket<'a> {
    /// Stable deterministic bucket key.
    pub key_id: &'a str,
    /// Current accumulated balance in the target currency.
    pub current_balance: Money,
    /// Non-negative allocation weight.
    pub weight: i128,
}

/// Non-zero delta planned between a bucket's new allocated target and its current balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedTargetDelta {
    /// Bucket key.
    pub key_id: String,
    /// New cumulative target share.
    pub target: Money,
    /// Previous accumulated balance.
    pub current_balance: Money,
    /// Signed posting delta (`target - current_balance`).
    pub delta: Money,
    /// True when the delta is negative and requires a Red Storno posting.
    pub is_red_storno: bool,
}

/// Exact Hamilton largest-remainder allocator in checked `i128`.
pub struct MoneyAllocation;

impl MoneyAllocation {
    /// Distributes `total` across positional `weights`, breaking remainder ties by smaller index.
    pub fn allocate_indexed(total: Money, weights: &[i64]) -> Result<Vec<Money>, AllocationError> {
        if weights.is_empty() {
            return Err(AllocationError::EmptyBuckets);
        }
        if weights.iter().any(|&w| w < 0) {
            return Err(AllocationError::NegativeWeight);
        }
        let big_weights: Vec<i128> = weights.iter().map(|&w| i128::from(w)).collect();
        let distributed = hamilton_distribute(total.minor, &big_weights, |a, b| a.cmp(&b))?;
        distributed
            .into_iter()
            .map(|share| {
                let value = i64::try_from(share).map_err(|_| MoneyError::Overflow)?;
                Ok(Money::new(value, total.currency)?)
            })
            .collect()
    }

    /// Distributes `total` across uniquely keyed buckets with deterministic tie-breaking:
    /// `(remainder DESC, weight DESC, key ASC (byte-wise))`.
    pub fn allocate_keyed(
        total: Money,
        buckets: &[(&str, i128)],
    ) -> Result<BTreeMap<String, Money>, AllocationError> {
        if buckets.is_empty() {
            return Err(AllocationError::EmptyBuckets);
        }
        let mut sorted: Vec<(&str, i128)> = buckets.to_vec();
        sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        for pair in sorted.windows(2) {
            if pair[0].0 == pair[1].0 {
                return Err(AllocationError::DuplicateKey(pair[0].0.to_owned()));
            }
        }
        if sorted.iter().any(|(_, w)| *w < 0) {
            return Err(AllocationError::NegativeWeight);
        }
        let weights: Vec<i128> = sorted.iter().map(|(_, w)| *w).collect();
        let distributed = hamilton_distribute(total.minor, &weights, |a, b| {
            sorted[b]
                .1
                .cmp(&sorted[a].1)
                .then_with(|| sorted[a].0.as_bytes().cmp(sorted[b].0.as_bytes()))
        })?;
        let mut out = BTreeMap::new();
        for (idx, (k, _)) in sorted.into_iter().enumerate() {
            let value = i64::try_from(distributed[idx]).map_err(|_| MoneyError::Overflow)?;
            let share = Money::new(value, total.currency)?;
            out.insert(k.to_owned(), share);
        }
        Ok(out)
    }

    /// Distributes `total` across keyed buckets weighted by non-negative `i64` rates (`rate_nano`).
    pub fn allocate_by_rates(
        total: Money,
        buckets: &[(&str, i64)],
    ) -> Result<BTreeMap<String, Money>, AllocationError> {
        let weighted: Vec<(&str, i128)> =
            buckets.iter().map(|&(k, r)| (k, i128::from(r))).collect();
        Self::allocate_keyed(total, &weighted)
    }

    /// Plans cumulative target deltas (`delta = target - current_balance`) to avoid delta-of-delta drift.
    pub fn plan_cumulative_aggregate(
        aggregate_target: Money,
        buckets: &[TargetBucket<'_>],
    ) -> Result<Vec<PlannedTargetDelta>, AllocationError> {
        if buckets.is_empty() {
            return Ok(Vec::new());
        }
        for bucket in buckets {
            if bucket.current_balance.currency != aggregate_target.currency {
                return Err(AllocationError::Money(MoneyError::CurrencyMismatch {
                    left: aggregate_target.currency,
                    right: bucket.current_balance.currency,
                }));
            }
        }
        let weighted: Vec<(&str, i128)> = buckets.iter().map(|b| (b.key_id, b.weight)).collect();
        let allocated = Self::allocate_keyed(aggregate_target, &weighted)?;
        let mut result = Vec::new();
        for bucket in buckets {
            let target = *allocated
                .get(bucket.key_id)
                .ok_or(AllocationError::EmptyBuckets)?;
            let delta = target.checked_sub(bucket.current_balance)?;
            if delta.minor != 0 {
                result.push(PlannedTargetDelta {
                    key_id: bucket.key_id.to_owned(),
                    target,
                    current_balance: bucket.current_balance,
                    delta,
                    is_red_storno: delta.minor < 0,
                });
            }
        }
        Ok(result)
    }
}

fn hamilton_distribute<F>(
    amount: i64,
    weights: &[i128],
    tie_break: F,
) -> Result<Vec<i128>, AllocationError>
where
    F: Fn(usize, usize) -> Ordering,
{
    let mut sum_weights = 0i128;
    for &w in weights {
        sum_weights = sum_weights
            .checked_add(w)
            .ok_or(AllocationError::Money(MoneyError::Overflow))?;
    }
    if sum_weights <= 0 {
        return Err(AllocationError::ZeroTotalWeight);
    }
    let negative = amount < 0;
    let abs_total = i128::from(amount).abs();
    let mut base = vec![0i128; weights.len()];
    let mut rem = vec![0i128; weights.len()];
    let mut assigned = 0i128;
    for i in 0..weights.len() {
        let product = abs_total
            .checked_mul(weights[i])
            .ok_or(AllocationError::Money(MoneyError::Overflow))?;
        base[i] = product / sum_weights;
        rem[i] = product % sum_weights;
        assigned = assigned
            .checked_add(base[i])
            .ok_or(AllocationError::Money(MoneyError::Overflow))?;
    }
    let leftover = usize::try_from(abs_total - assigned)
        .map_err(|_| AllocationError::Money(MoneyError::Overflow))?;
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|&a, &b| rem[b].cmp(&rem[a]).then_with(|| tie_break(a, b)));
    for &idx in order.iter().take(leftover) {
        base[idx] += 1;
    }
    Ok(base
        .into_iter()
        .map(|v| if negative { -v } else { v })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::{CurrencyCode, MAX_GL_MINOR};

    #[test]
    fn keyed_tie_breaks_weight_desc_then_bytewise_key_asc() -> Result<(), AllocationError> {
        let total = Money::new(1, CurrencyCode::USD)?;
        let out = MoneyAllocation::allocate_keyed(total, &[("id_b", 5), ("id_a", 5)])?;
        assert_eq!(out["id_a"], Money::new(1, CurrencyCode::USD)?);
        assert_eq!(out["id_b"], Money::new(0, CurrencyCode::USD)?);

        let w_tie = MoneyAllocation::allocate_keyed(
            Money::new(2, CurrencyCode::USD)?,
            &[("id_a", 1), ("id_b", 3)],
        )?;
        assert_eq!(w_tie["id_a"], Money::new(0, CurrencyCode::USD)?);
        assert_eq!(w_tie["id_b"], Money::new(2, CurrencyCode::USD)?);
        Ok(())
    }

    #[test]
    fn rejects_invalid_inputs_and_preserves_gl_ceiling() -> Result<(), AllocationError> {
        let m = Money::new(100, CurrencyCode::EUR)?;
        assert_eq!(
            MoneyAllocation::allocate_keyed(m, &[]),
            Err(AllocationError::EmptyBuckets)
        );
        assert_eq!(
            MoneyAllocation::allocate_keyed(m, &[("k", 1), ("k", 2)]),
            Err(AllocationError::DuplicateKey("k".to_owned()))
        );
        assert_eq!(
            MoneyAllocation::allocate_keyed(m, &[("k", -1)]),
            Err(AllocationError::NegativeWeight)
        );
        assert_eq!(
            MoneyAllocation::allocate_keyed(m, &[("k", 0)]),
            Err(AllocationError::ZeroTotalWeight)
        );
        let max = Money::new(MAX_GL_MINOR, CurrencyCode::EUR)?;
        let parts = MoneyAllocation::allocate_indexed(max, &[7, 13, 29])?;
        assert_eq!(parts.iter().map(|p| p.minor).sum::<i64>(), MAX_GL_MINOR);
        Ok(())
    }
}
