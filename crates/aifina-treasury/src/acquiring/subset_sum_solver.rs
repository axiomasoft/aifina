//! Bounded exact settlement matching over open shifts.
use std::collections::BTreeSet;

use aifina_core::{
    BusinessDate, Money, MoneyError, PrefixedUlid, RationalRate, RoundingMode, WireMoney,
    apply_rational_rate,
};

use crate::dedup::StatementScope;

use super::AcquiringError;

/// Net proceeds expected from an open shift in one bank account.
#[derive(Clone, Debug)]
pub struct ShiftCandidate {
    /// Organization and destination account.
    pub scope: StatementScope,
    /// Stable source shift.
    pub shift_id: PrefixedUlid,
    /// Shift closing date.
    pub closed_on: BusinessDate,
    /// Expected credit after contractual commission.
    pub net: WireMoney,
}

impl ShiftCandidate {
    /// Estimate the net of one open shift using its contracted, tax-inclusive commission.
    pub fn from_gross(
        scope: StatementScope,
        shift_id: PrefixedUlid,
        closed_on: BusinessDate,
        gross: Money,
        fee_rate: RationalRate,
    ) -> Result<Self, AcquiringError> {
        if gross.minor <= 0 || fee_rate.num() < 0 || fee_rate.num() > fee_rate.den() {
            return Err(AcquiringError::InvalidShift);
        }
        let fee = apply_rational_rate(gross.minor, fee_rate, RoundingMode::HalfUp)?;
        let net = gross.checked_sub(Money::new(fee, gross.currency)?)?;
        if net.minor <= 0 {
            return Err(AcquiringError::InvalidShift);
        }
        Ok(Self {
            scope,
            shift_id,
            closed_on,
            net: net.into(),
        })
    }
}

/// Search outcome. A unique inference still requires registry confirmation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubsetMatch {
    /// One exact nonempty set, ordered oldest shift first.
    SubsetSumProvisional(Vec<PrefixedUlid>),
    /// No safe automatic allocation.
    DiscrepancyHold,
}

/// Exact meet-in-the-middle search, bounded to two sets of at most 4096 sums.
pub struct SubsetSumShiftSolver;

impl SubsetSumShiftSolver {
    /// Search the five calendar dates ending on the credit date, inclusive.
    pub fn solve(
        scope: &StatementScope,
        booked_on: BusinessDate,
        target: WireMoney,
        shifts: &[ShiftCandidate],
    ) -> Result<SubsetMatch, AcquiringError> {
        let start = booked_on.checked_add_days(-4)?;
        let mut candidates: Vec<_> = shifts
            .iter()
            .filter(|s| {
                &s.scope == scope
                    && (start..=booked_on).contains(&s.closed_on)
                    && s.net.currency == target.currency
            })
            .take(25)
            .collect();
        if candidates.len() > 24 || target.minor <= 0 {
            return Ok(SubsetMatch::DiscrepancyHold);
        }
        candidates.sort_unstable_by_key(|s| (s.closed_on, &s.shift_id));
        let mut ids = BTreeSet::new();
        let mut total = 0i64;
        for shift in &candidates {
            if shift.net.minor <= 0 || !ids.insert(&shift.shift_id) {
                return Err(AcquiringError::InvalidShift);
            }
            total = total
                .checked_add(shift.net.minor)
                .ok_or(MoneyError::Overflow)?;
        }
        if total < target.minor {
            return Ok(SubsetMatch::DiscrepancyHold);
        }
        // All nets are strictly positive. Only the full set can reach its total.
        if total == target.minor {
            return Ok(SubsetMatch::SubsetSumProvisional(
                candidates.into_iter().map(|s| s.shift_id.clone()).collect(),
            ));
        }
        candidates.retain(|s| s.net.minor <= target.minor);
        let mid = candidates.len() / 2;
        let left = sums(&candidates[..mid], target.minor);
        let mut right = sums(&candidates[mid..], target.minor);
        right.sort_unstable();
        let mut solution = None;
        for (sum, mask) in left {
            let needed = target.minor - sum;
            let pos = right.partition_point(|(value, _)| *value < needed);
            if let Some(&(found, other)) = right.get(pos)
                && found == needed
            {
                if solution.is_some() || right.get(pos + 1).is_some_and(|(v, _)| *v == needed) {
                    return Ok(SubsetMatch::DiscrepancyHold);
                }
                solution = Some(mask | (other << mid));
            }
        }
        Ok(match solution {
            None => SubsetMatch::DiscrepancyHold,
            Some(mask) => SubsetMatch::SubsetSumProvisional(
                candidates
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| mask & (1 << i) != 0)
                    .map(|(_, s)| s.shift_id.clone())
                    .collect(),
            ),
        })
    }
}

/// Each subset retains its own mask, including subsets with equal totals.
fn sums(shifts: &[&ShiftCandidate], target: i64) -> Vec<(i64, u32)> {
    let mut sums = Vec::with_capacity(1 << shifts.len());
    sums.push((0i64, 0));
    for (i, shift) in shifts.iter().enumerate() {
        for j in 0..sums.len() {
            let (total, mask) = sums[j];
            if total <= target - shift.net.minor {
                sums.push((total + shift.net.minor, mask | (1 << i)));
            }
        }
    }
    sums
}
