//! Telescopic advance VAT and base-measure proportional allocator (`i128` + explicit `RoundingMode`).
//!
//! Guarantees zero-kopeck drift across arbitrary partial clearances and tax-rate transitions:
//! - Terminal slice (`settle == open_amount`) returns 100% of remaining `open_measure` without division.
//! - Partial slice uses `AccountPolicyValidator::allocate_monetary_share` with explicit `RoundingMode`.
//! - Multi-recipient batch splits delegate to `aifina_core::MoneyAllocation::allocate_keyed`.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, Money, MoneyAllocation, PrefixedUlid, ProblemDetails, RationalRate, RoundingMode,
};
use serde::{Deserialize, Serialize};

use crate::domain::coa::AccountPolicyValidator;

use super::invalid_settlement;
use super::types::VatSheetKind;

/// One pure balanced GL delta emitted by the advance VAT coordinator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvanceVatGlDelta {
    /// Debit account code in statutory book (resolved from pinned CoA profile).
    pub statutory_debit_code: String,
    /// Credit account code in statutory book (resolved from pinned CoA profile).
    pub statutory_credit_code: String,
    /// Debit account code in management book.
    pub mgmt_debit_code: String,
    /// Credit account code in management book.
    pub mgmt_credit_code: String,
    /// Signed or positive VAT amount (negative only for red storno).
    pub amount: Money,
    /// Effective posting date for the VAT entry.
    pub occurred_on: BusinessDate,
    /// VAT tax period (`YYYY-Qn`).
    pub vat_period: String,
    /// Main or additional tax register sheet.
    pub vat_sheet_kind: VatSheetKind,
    /// True when this delta represents a red storno of an earlier advance VAT entry.
    pub is_red_storno: bool,
    /// Optional advance VAT invoice document cleared or cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance_vat_invoice_id: Option<PrefixedUlid>,
}

/// Result produced by `AdvanceVatCoordinatorPort` operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdvanceVatPostingPlan {
    /// Computed VAT amount (`0` when explicitly exempt or advance has `open_vat == 0`).
    pub vat_amount: Money,
    /// Optional balanced GL delta to commit via `PostingPipeline`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gl_delta: Option<AdvanceVatGlDelta>,
    /// Advance VAT invoice identifiers cleared/referenced by this operation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleared_advance_vat_invoice_ids: Vec<PrefixedUlid>,
}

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

    /// Allocates a slice of a pinned measure by subtracting the rounded cumulative boundaries.
    /// The sum of any complete sequence of tranches equals the original measure in its own currency.
    pub fn allocate_cumulative_slice(
        original: Money,
        original_measure: Money,
        already_allocated: Money,
        take: Money,
        rounding: RoundingMode,
    ) -> Result<Money, ProblemDetails> {
        if original.currency != already_allocated.currency || original.currency != take.currency {
            return Err(invalid_settlement(
                "aifina.ledger.currency_mismatch",
                "mixed allocation currencies",
            ));
        }
        let amount_error = |e: aifina_core::MoneyError| {
            invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
        };
        let next = already_allocated.checked_add(take).map_err(amount_error)?;
        if original.minor <= 0
            || original_measure.minor < 0
            || already_allocated.minor < 0
            || take.minor <= 0
            || next.minor > original.minor
        {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_telescopic_slice",
                "slice outside original balance",
            ));
        }
        let previous_measure = if already_allocated.minor == 0 {
            Money::zero(original_measure.currency)
        } else {
            Self::allocate_measure_slice(already_allocated, original, original_measure, rounding)?
        };
        Self::allocate_measure_slice(next, original, original_measure, rounding)?
            .checked_sub(previous_measure)
            .map_err(amount_error)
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
