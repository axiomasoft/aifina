//! Telescopic advance VAT and base-measure proportional allocator (`i128` + explicit `RoundingMode`).
//!
//! Guarantees zero-kopeck drift across arbitrary partial clearances and tax-rate transitions:
//! - Terminal slice (`settle == open_amount`) returns 100% of remaining `open_measure` without division.
//! - Partial slice uses `AccountPolicyValidator::allocate_monetary_share` with explicit `RoundingMode`.
//! - Multi-recipient batch splits delegate to `aifina_core::MoneyAllocation::allocate_keyed`.

use std::collections::BTreeMap;

use aifina_core::{Money, MoneyAllocation, ProblemDetails, RationalRate, RoundingMode};

use crate::domain::coa::AccountPolicyValidator;

use super::invalid_settlement;

/// Pure telescopic allocator for advance VAT, BU base, and NU base slices.
pub struct TelescopicVatAllocator;

impl TelescopicVatAllocator {
    /// Computes the VAT slice to deduct or restore for a settlement tranche from remaining open balances.
    ///
    /// - Rejects currency mismatches before comparing minor units.
    /// - Requires `settle > 0 && settle <= open_amount && open_vat >= 0`.
    /// - Terminal rule: when `settle == open_amount`, returns `open_vat` verbatim without division.
    /// - Partial rule: applies `open_vat * (settle / open_amount)` using explicit `rounding`.
    pub fn allocate_vat_slice(
        settle: Money,
        open_amount: Money,
        open_vat: Money,
        rounding: RoundingMode,
    ) -> Result<Money, ProblemDetails> {
        if settle.currency != open_amount.currency || open_amount.currency != open_vat.currency {
            return Err(invalid_settlement(
                "aifina.ledger.currency_mismatch",
                format!(
                    "telescopic VAT slice currency mismatch: settle=`{}`, open=`{}`, vat=`{}`",
                    settle.currency, open_amount.currency, open_vat.currency
                ),
            ));
        }
        Self::allocate_measure_slice(settle, open_amount, open_vat, rounding)
    }

    /// Computes a proportional slice of any tracked open measure (`open_vat`, `open_bu_base`,
    /// `open_nu_base`) for a settlement tranche `settle` out of `open_amount`.
    ///
    /// Note: `open_measure` may be in the functional currency while `settle` and `open_amount`
    /// share the transaction currency; `settle.currency == open_amount.currency` is always enforced.
    pub fn allocate_measure_slice(
        settle: Money,
        open_amount: Money,
        open_measure: Money,
        rounding: RoundingMode,
    ) -> Result<Money, ProblemDetails> {
        if settle.currency != open_amount.currency {
            return Err(invalid_settlement(
                "aifina.ledger.currency_mismatch",
                format!(
                    "settlement currency mismatch: settle=`{}` != open_amount=`{}`",
                    settle.currency, open_amount.currency
                ),
            ));
        }
        if settle.minor <= 0 || settle.minor > open_amount.minor || open_measure.minor < 0 {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_telescopic_slice",
                format!(
                    "invalid telescopic inputs: settle={}, open_amount={}, open_measure={}",
                    settle.minor, open_amount.minor, open_measure.minor
                ),
            ));
        }
        if open_measure.minor == 0 {
            return Money::new(0, open_measure.currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()));
        }
        if settle.minor == open_amount.minor {
            return Ok(open_measure);
        }
        let share_rate = RationalRate::new(settle.minor, open_amount.minor).map_err(|e| {
            invalid_settlement("aifina.ledger.invalid_telescopic_slice", e.to_string())
        })?;
        let slice =
            AccountPolicyValidator::allocate_monetary_share(open_measure, share_rate, rounding)?;
        if slice.minor > open_measure.minor {
            return Ok(open_measure);
        }
        Ok(slice)
    }

    /// Distributes a total cleared share across multiple recipients using keyed Hamilton
    /// largest-remainder allocation `(remainder DESC, weight DESC, id ASC)`.
    pub fn allocate_batch_shares(
        total_share: Money,
        recipients: &[(&str, i128)],
    ) -> Result<BTreeMap<String, Money>, ProblemDetails> {
        MoneyAllocation::allocate_keyed(total_share, recipients)
            .map_err(|e| invalid_settlement("aifina.ledger.batch_allocation_error", e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::CurrencyCode;

    #[test]
    fn telescopic_three_tranches_close_to_exact_zero() -> Result<(), ProblemDetails> {
        let mut open_amt = Money::new(1_000_000, CurrencyCode::USD)
            .map_err(|e| invalid_settlement("aifina.ledger.test", e.to_string()))?;
        let mut open_vat = Money::new(180_328, CurrencyCode::USD)
            .map_err(|e| invalid_settlement("aifina.ledger.test", e.to_string()))?;
        let tranches = [333_333_i64, 333_333, 333_334];
        let mut deductions = Vec::new();
        for t in tranches {
            let settle = Money::new(t, CurrencyCode::USD)
                .map_err(|e| invalid_settlement("aifina.ledger.test", e.to_string()))?;
            let v = TelescopicVatAllocator::allocate_vat_slice(
                settle,
                open_amt,
                open_vat,
                RoundingMode::HalfUp,
            )?;
            deductions.push(v.minor);
            open_amt = open_amt
                .checked_sub(settle)
                .map_err(|e| invalid_settlement("aifina.ledger.test", e.to_string()))?;
            open_vat = open_vat
                .checked_sub(v)
                .map_err(|e| invalid_settlement("aifina.ledger.test", e.to_string()))?;
        }
        assert_eq!(deductions, vec![60_109, 60_109, 60_110]);
        assert_eq!(open_amt.minor, 0);
        assert_eq!(open_vat.minor, 0);
        Ok(())
    }

    #[test]
    fn half_minor_distinguishes_half_up_from_half_even() -> Result<(), ProblemDetails> {
        let settle = Money::new(1, CurrencyCode::EUR)
            .map_err(|e| invalid_settlement("aifina.ledger.test", e.to_string()))?;
        let open_amt = Money::new(2, CurrencyCode::EUR)
            .map_err(|e| invalid_settlement("aifina.ledger.test", e.to_string()))?;
        let open_vat = Money::new(5, CurrencyCode::EUR)
            .map_err(|e| invalid_settlement("aifina.ledger.test", e.to_string()))?;
        let up = TelescopicVatAllocator::allocate_vat_slice(
            settle,
            open_amt,
            open_vat,
            RoundingMode::HalfUp,
        )?;
        let even = TelescopicVatAllocator::allocate_vat_slice(
            settle,
            open_amt,
            open_vat,
            RoundingMode::HalfEven,
        )?;
        assert_eq!(up.minor, 3);
        assert_eq!(even.minor, 2);
        Ok(())
    }
}
