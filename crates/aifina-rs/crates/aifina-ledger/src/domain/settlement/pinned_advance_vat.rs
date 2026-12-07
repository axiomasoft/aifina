//! Pinned-basis advance VAT coordinator (`AdvanceVatCoordinatorPort` implementation).
//!
//! Pure domain computation (`#![forbid(unsafe_code)]`, 0 country tokens, 0 hardcoded rates):
//! - Computes initial advance VAT strictly from the caller/profile-supplied [`AdvanceVatBasis`]
//!   using [`AccountPolicyValidator::allocate_monetary_share`] with explicit [`RoundingMode`].
//! - Computes partial/full clearing VAT deductions/restorations strictly from remaining
//!   `open_vat` via [`TelescopicVatAllocator`], never re-multiplying by current tax rates.
//! - Builds concrete GL delta plans and tracks cleared `advance_vat_invoice_id` references.

use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails, RoundingMode};
use serde::{Deserialize, Serialize};

use crate::domain::coa::AccountPolicyValidator;
use crate::ports::settlement::AdvanceVatCoordinatorPort;

use super::invalid_settlement;
use super::telescopic_vat::TelescopicVatAllocator;
use super::types::{AdvanceVatBasis, OpenItem, SettlementAccountMap, SettlementSide, VatSheetKind};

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

/// Result produced by [`AdvanceVatCoordinatorPort`] operations.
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

/// Pure coordinator operating strictly on pinned advance VAT bases stored in the ledger.
pub struct PinnedAdvanceVatCoordinator;

impl PinnedAdvanceVatCoordinator {
    /// Derives canonical quarterly VAT period (`YYYY-Q1`..`YYYY-Q4`) from a business date.
    #[must_use]
    pub fn vat_period_for_date(date: BusinessDate) -> String {
        let d = date.inner();
        let q = ((d.month() - 1) / 3) + 1;
        format!("{:04}-Q{q}", d.year())
    }
}

impl AdvanceVatCoordinatorPort for PinnedAdvanceVatCoordinator {
    fn on_advance_opened(
        &self,
        side: SettlementSide,
        advance_amount: Money,
        occurred_on: BusinessDate,
        basis: Option<&AdvanceVatBasis>,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        if advance_amount.minor <= 0 {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_advance_amount",
                "advance amount must be > 0",
            ));
        }
        let basis = basis.ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.missing_advance_vat_basis",
                "ERR_MISSING_ADVANCE_VAT_BASIS: taxable advance requires pinned VAT basis (or explicit tax_exempt=true)",
            )
        })?;
        if basis.tax_exempt {
            if basis.rate.num != 0 {
                return Err(invalid_settlement(
                    "aifina.ledger.invalid_advance_vat_basis",
                    "tax_exempt advance must specify zero rate numerator",
                ));
            }
            return Ok(AdvanceVatPostingPlan {
                vat_amount: Money::new(0, advance_amount.currency).map_err(|e| {
                    invalid_settlement("aifina.ledger.amount_overflow", e.to_string())
                })?,
                gl_delta: None,
                cleared_advance_vat_invoice_ids: Vec::new(),
            });
        }
        if basis.rate.num <= 0 || basis.vat_subaccount_code.trim().is_empty() {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_advance_vat_basis",
                "taxable advance requires positive rational rate and pinned vat_subaccount_code",
            ));
        }
        let vat_amount = AccountPolicyValidator::allocate_monetary_share(
            advance_amount,
            basis.rate,
            basis.rounding,
        )?;
        if vat_amount.minor <= 0 {
            return Err(invalid_settlement(
                "aifina.ledger.invalid_advance_vat_basis",
                "taxable advance computed non-positive VAT; set tax_exempt=true for zero-VAT advances",
            ));
        }
        let (stat_dr, stat_cr, mgmt_dr, mgmt_cr) = match side {
            SettlementSide::Ar => (
                basis.vat_subaccount_code.clone(),
                accounts.statutory_vat_payable_code.clone(),
                accounts.mgmt_vat_rec_code.clone(),
                accounts.mgmt_vat_pay_code.clone(),
            ),
            SettlementSide::Ap => (
                accounts.statutory_vat_payable_code.clone(),
                basis.vat_subaccount_code.clone(),
                accounts.mgmt_vat_pay_code.clone(),
                accounts.mgmt_vat_rec_code.clone(),
            ),
        };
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

    fn on_advance_cleared(
        &self,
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
        let (stat_dr, stat_cr, mgmt_dr, mgmt_cr) = match advance.item_kind.side() {
            SettlementSide::Ar => (
                accounts.statutory_vat_payable_code.clone(),
                vat_sub.to_owned(),
                accounts.mgmt_vat_pay_code.clone(),
                accounts.mgmt_vat_rec_code.clone(),
            ),
            SettlementSide::Ap => (
                vat_sub.to_owned(),
                accounts.statutory_vat_payable_code.clone(),
                accounts.mgmt_vat_rec_code.clone(),
                accounts.mgmt_vat_pay_code.clone(),
            ),
        };
        let cleared_ids = advance.advance_vat_invoice_id.clone().into_iter().collect();
        Ok(AdvanceVatPostingPlan {
            vat_amount: vat_slice,
            gl_delta: Some(AdvanceVatGlDelta {
                statutory_debit_code: stat_dr,
                statutory_credit_code: stat_cr,
                mgmt_debit_code: mgmt_dr,
                mgmt_credit_code: mgmt_cr,
                amount: vat_slice,
                occurred_on,
                vat_period,
                vat_sheet_kind,
                is_red_storno: false,
                advance_vat_invoice_id: advance.advance_vat_invoice_id.clone(),
            }),
            cleared_advance_vat_invoice_ids: cleared_ids,
        })
    }

    fn on_advance_reclassified_storno(
        &self,
        advance: &OpenItem,
        reclass_amount: Money,
        occurred_on: BusinessDate,
        vat_period: String,
        vat_sheet_kind: VatSheetKind,
        rounding: RoundingMode,
        accounts: &SettlementAccountMap,
    ) -> Result<AdvanceVatPostingPlan, ProblemDetails> {
        let effective_rounding = advance.vat_rounding_mode.unwrap_or(rounding);
        let vat_slice = TelescopicVatAllocator::allocate_vat_slice(
            reclass_amount,
            advance.open_amount,
            advance.open_vat,
            effective_rounding,
        )?;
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
        // Red storno keeps the ORIGINAL opening sides with negative amount.
        let neg_vat = super::neg_money(vat_slice)?;
        let (stat_dr, stat_cr, mgmt_dr, mgmt_cr) = match advance.item_kind.side() {
            SettlementSide::Ar => (
                vat_sub.to_owned(),
                accounts.statutory_vat_payable_code.clone(),
                accounts.mgmt_vat_rec_code.clone(),
                accounts.mgmt_vat_pay_code.clone(),
            ),
            SettlementSide::Ap => (
                accounts.statutory_vat_payable_code.clone(),
                vat_sub.to_owned(),
                accounts.mgmt_vat_pay_code.clone(),
                accounts.mgmt_vat_rec_code.clone(),
            ),
        };
        let cleared_ids = advance.advance_vat_invoice_id.clone().into_iter().collect();
        Ok(AdvanceVatPostingPlan {
            vat_amount: vat_slice,
            gl_delta: Some(AdvanceVatGlDelta {
                statutory_debit_code: stat_dr,
                statutory_credit_code: stat_cr,
                mgmt_debit_code: mgmt_dr,
                mgmt_credit_code: mgmt_cr,
                amount: neg_vat,
                occurred_on,
                vat_period,
                vat_sheet_kind,
                is_red_storno: true,
                advance_vat_invoice_id: advance.advance_vat_invoice_id.clone(),
            }),
            cleared_advance_vat_invoice_ids: cleared_ids,
        })
    }
}
