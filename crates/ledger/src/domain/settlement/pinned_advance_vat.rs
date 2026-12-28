//! Advance VAT calculation using the basis pinned to the original open item.
//!
//! Pure domain computation (`#![forbid(unsafe_code)]`, 0 country tokens, 0 hardcoded rates):
//! - Computes initial advance VAT strictly from the caller/profile-supplied [`AdvanceVatBasis`]
//!   using [`AccountPolicyValidator::allocate_monetary_share`] with explicit [`RoundingMode`].
//! - Computes partial/full clearing VAT deductions/restorations strictly from remaining
//!   `open_vat` via [`TelescopicVatAllocator`], never re-multiplying by current tax rates.
//! - Builds concrete GL delta plans and tracks cleared `advance_vat_invoice_id` references.

use aifina_core::{BusinessDate, Money, ProblemDetails, RationalRate, RoundingMode};

use crate::domain::coa::AccountPolicyValidator;

use super::invalid_settlement;
pub use super::telescopic_vat::{AdvanceVatGlDelta, AdvanceVatPostingPlan, TelescopicVatAllocator};
use super::types::{AdvanceVatBasis, OpenItem, SettlementAccountMap, SettlementSide, VatSheetKind};

/// One recipient obligation participating in a multi-recipient advance clearing batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchVatClearingRecipient<'a> {
    /// Deterministic recipient open-item ID (used for keyed Hamilton byte-order tie-break).
    pub recipient_id: &'a str,
    /// Principal settled for this recipient.
    pub settle_amount: Money,
    /// Effective posting date for this recipient's VAT entry.
    pub occurred_on: BusinessDate,
    /// VAT tax period (`YYYY-Qn`).
    pub vat_period: String,
    /// VAT register sheet kind.
    pub vat_sheet_kind: VatSheetKind,
}

/// Pure coordinator operating strictly on pinned advance VAT bases stored in the ledger.
pub struct PinnedAdvanceVatCoordinator;

fn ovf(e: impl ToString) -> ProblemDetails {
    invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
}

fn err(code: &str, msg: &str) -> ProblemDetails {
    invalid_settlement(code, msg)
}

fn vat_gl_sides(
    side: SettlementSide,
    open: bool,
    vat_sub: &str,
    a: &SettlementAccountMap,
) -> (String, String, String, String) {
    match (side, open) {
        (SettlementSide::Ar, true) | (SettlementSide::Ap, false) => (
            vat_sub.to_owned(),
            a.statutory_vat_payable_code.clone(),
            a.mgmt_vat_rec_code.clone(),
            a.mgmt_vat_pay_code.clone(),
        ),
        (SettlementSide::Ar, false) | (SettlementSide::Ap, true) => (
            a.statutory_vat_payable_code.clone(),
            vat_sub.to_owned(),
            a.mgmt_vat_pay_code.clone(),
            a.mgmt_vat_rec_code.clone(),
        ),
    }
}

impl PinnedAdvanceVatCoordinator {
    /// Derives canonical quarterly VAT period (`YYYY-Qn`) from a business date.
    #[must_use]
    pub fn vat_period_for_date(date: BusinessDate) -> String {
        let d = date.inner();
        let q = ((d.month() - 1) / 3) + 1;
        format!("{:04}-Q{q}", d.year())
    }

    /// Functional share of a taxable advance fixed at opening and released at cumulative VAT boundaries.
    pub fn functional_vat_slice(advance: &OpenItem, take: Money) -> Result<Money, ProblemDetails> {
        if advance.orig_amount == advance.orig_bu_base {
            return Ok(take);
        }
        let missing = || {
            err(
                "aifina.ledger.missing_advance_vat_basis",
                "foreign advance lacks its original VAT rate or rounding",
            )
        };
        let num = advance.vat_rate_num.ok_or_else(missing)?;
        let den = advance.vat_rate_den.ok_or_else(missing)?;
        let rounding = advance.vat_rounding_mode.ok_or_else(missing)?;
        let rate = aifina_core::RationalRate::new(num, den).map_err(|e| {
            invalid_settlement("aifina.ledger.invalid_advance_vat_basis", e.to_string())
        })?;
        let original_base_vat =
            AccountPolicyValidator::allocate_monetary_share(advance.orig_bu_base, rate, rounding)?;
        let used = advance
            .orig_vat
            .checked_sub(advance.open_vat)
            .map_err(ovf)?;
        TelescopicVatAllocator::allocate_cumulative_slice(
            advance.orig_vat,
            original_base_vat,
            used,
            take,
            rounding,
        )
    }

    fn build_clearing_plan(
        advance: &OpenItem,
        vat_slice: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        is_red_storno: bool,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        if vat_slice.minor == 0 {
            return Ok(AdvanceVatPostingPlan {
                vat_amount: vat_slice,
                gl_delta: None,
                cleared_advance_vat_invoice_ids: Vec::new(),
            });
        }
        let vat_sub = advance
            .vat_subaccount_code
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                invalid_settlement(
                    "aifina.ledger.missing_advance_vat_basis",
                    "advance with positive open_vat lacks pinned vat_subaccount_code",
                )
            })?;
        let (stat_dr, stat_cr, mgmt_dr, mgmt_cr) =
            vat_gl_sides(advance.item_kind.side(), is_red_storno, vat_sub, accounts);
        let gl_amount = if is_red_storno {
            super::neg_money(vat_slice)?
        } else {
            vat_slice
        };
        Ok(AdvanceVatPostingPlan {
            vat_amount: vat_slice,
            gl_delta: Some(AdvanceVatGlDelta {
                statutory_debit_code: stat_dr,
                statutory_credit_code: stat_cr,
                mgmt_debit_code: mgmt_dr,
                mgmt_credit_code: mgmt_cr,
                amount: gl_amount,
                occurred_on,
                vat_period,
                vat_sheet_kind,
                is_red_storno,
                advance_vat_invoice_id: advance.advance_vat_invoice_id.clone(),
            }),
            cleared_advance_vat_invoice_ids: advance
                .advance_vat_invoice_id
                .clone()
                .into_iter()
                .collect(),
        })
    }

    pub(crate) fn opening_plan(
        side: SettlementSide,
        advance_amount: Money,
        occurred_on: BusinessDate,
        basis: Option<&AdvanceVatBasis>,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        if advance_amount.minor <= 0 {
            return Err(err(
                "aifina.ledger.invalid_advance_amount",
                "advance amount must be > 0",
            ));
        }
        let basis = basis.ok_or_else(|| {
            err(
                "aifina.ledger.missing_advance_vat_basis",
                "ERR_MISSING_ADVANCE_VAT_BASIS: taxable advance requires pinned VAT basis (or explicit tax_exempt=true)",
            )
        })?;
        let expected_vat_sub = match side {
            SettlementSide::Ar => accounts.statutory_ar_advance_vat_code.as_str(),
            SettlementSide::Ap => accounts.statutory_ap_advance_vat_code.as_str(),
        };
        if let Some(supplied) = basis.vat_subaccount_code.as_deref()
            && supplied.trim() != expected_vat_sub
        {
            return Err(invalid_settlement(
                "aifina.ledger.account_role_mismatch",
                format!("advance VAT subaccount `{supplied}` != configured `{expected_vat_sub}`"),
            ));
        }
        if basis.tax_exempt {
            if basis.rate.num() != 0 {
                return Err(err(
                    "aifina.ledger.invalid_advance_vat_basis",
                    "tax_exempt advance requires zero rate",
                ));
            }
            return Ok(AdvanceVatPostingPlan {
                vat_amount: Money::new(0, advance_amount.currency).map_err(ovf)?,
                gl_delta: None,
                cleared_advance_vat_invoice_ids: Vec::new(),
            });
        }
        if basis.rate.num() <= 0 || expected_vat_sub.trim().is_empty() {
            return Err(err(
                "aifina.ledger.invalid_advance_vat_basis",
                "taxable advance requires positive rational rate",
            ));
        }
        let vat_amount = AccountPolicyValidator::allocate_monetary_share(
            advance_amount,
            basis.rate,
            basis.rounding,
        )?;
        if vat_amount.minor <= 0 {
            return Err(err(
                "aifina.ledger.invalid_advance_vat_basis",
                "taxable advance computed non-positive VAT",
            ));
        }
        let (stat_dr, stat_cr, mgmt_dr, mgmt_cr) =
            vat_gl_sides(side, true, expected_vat_sub, accounts);
        Ok(AdvanceVatPostingPlan {
            vat_amount,
            gl_delta: Some(AdvanceVatGlDelta {
                statutory_debit_code: stat_dr,
                statutory_credit_code: stat_cr,
                mgmt_debit_code: mgmt_dr,
                mgmt_credit_code: mgmt_cr,
                amount: vat_amount,
                occurred_on,
                vat_period: Self::vat_period_for_date(occurred_on),
                vat_sheet_kind: VatSheetKind::Main,
                is_red_storno: false,
                advance_vat_invoice_id: basis.advance_vat_invoice_id.clone(),
            }),
            cleared_advance_vat_invoice_ids: Vec::new(),
        })
    }

    pub(crate) fn clearing_plan(
        advance: &OpenItem,
        settle_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        let effective_rounding = advance.vat_rounding_mode.unwrap_or(rounding);
        let vat_slice = TelescopicVatAllocator::allocate_vat_slice(
            settle_amount,
            advance.open_amount,
            advance.open_vat,
            effective_rounding,
        )?;
        Self::build_clearing_plan(
            advance,
            vat_slice,
            occurred_on,
            vat_period,
            vat_sheet_kind,
            false,
            accounts,
        )
    }

    pub(crate) fn batch_clearing_plans(
        advance: &OpenItem,
        recipients: &[BatchVatClearingRecipient<'_>],
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<Vec<AdvanceVatPostingPlan>, ProblemDetails> {
        if recipients.is_empty() {
            return Ok(Vec::new());
        }
        let effective_rounding = advance.vat_rounding_mode.unwrap_or(rounding);
        let mut total_minor: i128 = 0;
        for r in recipients {
            if r.settle_amount.currency != advance.open_amount.currency {
                return Err(invalid_settlement(
                    "aifina.ledger.currency_mismatch",
                    "batch clearing currency mismatch",
                ));
            }
            total_minor = total_minor
                .checked_add(i128::from(r.settle_amount.minor))
                .ok_or_else(|| invalid_settlement("aifina.ledger.amount_overflow", "overflow"))?;
        }
        let total_settle = Money::new(
            i64::try_from(total_minor).map_err(|_| ovf("overflow"))?,
            advance.currency,
        )
        .map_err(ovf)?;

        let total_vat = if total_settle.minor == advance.open_amount.minor {
            advance.open_vat
        } else if recipients.len() == 1 {
            TelescopicVatAllocator::allocate_vat_slice(
                total_settle,
                advance.open_amount,
                advance.open_vat,
                effective_rounding,
            )?
        } else {
            let (mut rem_amt, mut rem_vat) = (advance.open_amount, advance.open_vat);
            for r in recipients {
                let slice = TelescopicVatAllocator::allocate_vat_slice(
                    r.settle_amount,
                    rem_amt,
                    rem_vat,
                    effective_rounding,
                )?;
                rem_amt = rem_amt.checked_sub(r.settle_amount).map_err(ovf)?;
                rem_vat = rem_vat.checked_sub(slice).map_err(ovf)?;
            }
            advance.open_vat.checked_sub(rem_vat).map_err(ovf)?
        };

        let slices: Vec<Money> = if recipients.len() == 1 {
            vec![total_vat]
        } else {
            let weights: Vec<(&str, i128)> = recipients
                .iter()
                .map(|r| (r.recipient_id, i128::from(r.settle_amount.minor)))
                .collect();
            let allocated = TelescopicVatAllocator::allocate_batch_shares(total_vat, &weights)?;
            recipients
                .iter()
                .map(|r| {
                    allocated.get(r.recipient_id).copied().ok_or_else(|| {
                        invalid_settlement("aifina.ledger.batch_allocation_error", "missing share")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?
        };

        recipients
            .iter()
            .zip(slices)
            .map(|(r, vat_slice)| {
                Self::build_clearing_plan(
                    advance,
                    vat_slice,
                    r.occurred_on,
                    r.vat_period.clone(),
                    r.vat_sheet_kind,
                    false,
                    accounts,
                )
            })
            .collect()
    }

    pub(crate) fn reclassification_storno_plan(
        advance: &OpenItem,
        reclass_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        let effective_rounding = advance.vat_rounding_mode.unwrap_or(rounding);
        let vat_slice = if advance.open_vat.minor == 0 {
            Money::new(0, advance.currency)
                .map_err(|e| invalid_settlement("aifina.ledger.amount_overflow", e.to_string()))?
        } else if reclass_amount.minor == advance.open_amount.minor {
            advance.open_vat
        } else if let (Some(num), Some(den)) = (advance.vat_rate_num, advance.vat_rate_den)
            && num > 0
            && den > 0
        {
            if reclass_amount.currency != advance.open_amount.currency {
                return Err(err(
                    "aifina.ledger.currency_mismatch",
                    "reclass currency mismatch",
                ));
            }
            if reclass_amount.minor <= 0 || reclass_amount.minor > advance.open_amount.minor {
                return Err(err(
                    "aifina.ledger.invalid_telescopic_slice",
                    "reclass amount out of bounds",
                ));
            }
            let remaining = advance
                .open_amount
                .checked_sub(reclass_amount)
                .map_err(ovf)?;
            let rate = RationalRate::new(num, den).map_err(|e| {
                invalid_settlement("aifina.ledger.invalid_advance_vat_basis", e.to_string())
            })?;
            let target_remaining = AccountPolicyValidator::allocate_monetary_share(
                remaining,
                rate,
                effective_rounding,
            )?;
            let delta = advance
                .open_vat
                .minor
                .saturating_sub(target_remaining.minor)
                .clamp(0, advance.open_vat.minor);
            Money::new(delta, advance.currency).map_err(ovf)?
        } else {
            TelescopicVatAllocator::allocate_vat_slice(
                reclass_amount,
                advance.open_amount,
                advance.open_vat,
                effective_rounding,
            )?
        };
        Self::build_clearing_plan(
            advance,
            vat_slice,
            occurred_on,
            vat_period,
            vat_sheet_kind,
            true,
            accounts,
        )
    }
}
