//! Pure domain types and zero-drift cumulative fee math for `RegHub` Merchant of Record billing.

use aifina_core::{
    BusinessDate, CurrencyCode, MoneyError, PrefixedUlid, RationalRate, RoundingMode, div_rounded,
};
use thiserror::Error;

use crate::ports::RegHubStoreError;

/// Errors raised by Merchant of Record billing and holdback reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MoRBillingError {
    /// Invalid non-positive amount, empty INN, or refund exceeding settled gross.
    #[error("invalid MoR input: {0}")]
    InvalidInput(String),
    /// Currency mismatch against configured policy.
    #[error("currency mismatch: expected {0}, got {1}")]
    CurrencyMismatch(CurrencyCode, CurrencyCode),
    /// Unknown vendor tax profile.
    #[error("unknown vendor_inn `{0}`")]
    UnknownVendor(String),
    /// Monetary primitive error.
    #[error(transparent)]
    Money(#[from] MoneyError),
    /// Hexagonal port error.
    #[error(transparent)]
    Store(#[from] RegHubStoreError),
    /// Checked integer overflow.
    #[error("integer overflow in MoR calculation")]
    Overflow,
}

pub(crate) fn add(a: i64, b: i64) -> Result<i64, MoRBillingError> {
    a.checked_add(b).ok_or(MoRBillingError::Overflow)
}
pub(crate) fn sub(a: i64, b: i64) -> Result<i64, MoRBillingError> {
    a.checked_sub(b).ok_or(MoRBillingError::Overflow)
}

/// Config-driven fiscal agency tag codes (`1222`/`1224`/`1226`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgencyFiscalTags(pub String, pub String, pub String);

/// Config-driven Merchant of Record policy (zero hardcoded country rates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoRPolicyConfig {
    /// Settlement currency.
    pub currency: CurrencyCode,
    /// Zero-commission YTD threshold per unique `vendor_inn`.
    pub free_threshold_minor: i64,
    /// Excess commission `(rate, rounding)`.
    pub excess_fee: (RationalRate, RoundingMode),
    /// Agency commission VAT `(rate, rounding)`.
    pub commission_vat: (RationalRate, RoundingMode),
    /// Holdback `(rate, rounding, maturity_days)`.
    pub holdback: (RationalRate, RoundingMode, i32),
    /// Overdue clawback SLA days before doubtful debt accrual.
    pub doubtful_debt_sla_days: i32,
    /// Agency fiscal tags (`1222`/`1224`/`1226`).
    pub agency_tags: AgencyFiscalTags,
    /// Cross-quarter correction `(format_version, operation_code)` (`("5.02", "18")`).
    pub correction_meta: (String, String),
}

/// Zero-drift cumulative fee calculator built on `aifina_core::div_rounded`.
pub struct CumulativeFeePlanner;

impl CumulativeFeePlanner {
    /// Exact target cumulative fee for a vendor's YTD gross amount.
    pub fn target_cumulative_fee(
        ytd_gross: i64,
        threshold: i64,
        rate: RationalRate,
        rounding: RoundingMode,
    ) -> Result<i64, MoRBillingError> {
        let tax = (i128::from(ytd_gross) - i128::from(threshold)).max(0);
        if tax == 0 {
            return Ok(0);
        }
        let num = tax
            .checked_mul(i128::from(rate.num()))
            .ok_or(MoRBillingError::Overflow)?;
        i64::try_from(div_rounded(num, i128::from(rate.den()), rounding)?)
            .map_err(|_| MoRBillingError::Overflow)
    }

    /// Computes `(new_ytd_gross, new_fee_cum, fee_delta)` for a sale (`is_refund = false`)
    /// or `(new_ytd_gross, new_fee_cum, fee_unwind)` unwinding 15% excess tranche first (`is_refund = true`).
    pub fn step(
        prev_ytd: i64,
        prev_fee: i64,
        amount: i64,
        is_refund: bool,
        p: &MoRPolicyConfig,
    ) -> Result<(i64, i64, i64), MoRBillingError> {
        if amount <= 0 {
            return Err(MoRBillingError::InvalidInput(format!(
                "non-positive amount {amount}"
            )));
        }
        if is_refund && amount > prev_ytd {
            return Err(MoRBillingError::InvalidInput(format!(
                "refund {amount} > settled {prev_ytd}"
            )));
        }
        let ytd = if is_refund {
            sub(prev_ytd, amount)?
        } else {
            add(prev_ytd, amount)?
        };
        let cum = Self::target_cumulative_fee(
            ytd,
            p.free_threshold_minor,
            p.excess_fee.0,
            p.excess_fee.1,
        )?;
        let delta = if is_refund {
            sub(prev_fee, cum)?.max(0)
        } else {
            sub(cum, prev_fee)?
        };
        Ok((ytd, cum, delta))
    }
}

/// Formats `YYYY-QN` (7 chars) for a [`BusinessDate`].
#[must_use]
pub fn fiscal_quarter_of(date: BusinessDate) -> String {
    let d = date.inner();
    format!("{:04}-Q{}", d.year(), ((d.month() - 1) / 3) + 1)
}

/// Vendor tax profile keyed uniquely by `vendor_inn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorTaxProfile {
    /// Canonical vendor ULID.
    pub vendor_id: PrefixedUlid,
    /// Unique vendor tax identifier.
    pub vendor_inn: String,
    /// Cumulative YTD gross across all accounts for `vendor_inn`.
    pub ytd_gross_minor: i64,
    /// Cumulative charged commission in minor units.
    pub fee_charged_cum_minor: i64,
}

/// `reghub_fee_layer` entry unwound strictly in `layer_seq DESC` (LIFO) order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeLayerRecord {
    /// `(order_id, agent_upd_id)`.
    pub ids: (PrefixedUlid, PrefixedUlid),
    /// Monotonic LIFO sequence (`>= 1`).
    pub layer_seq: i64,
    /// `(fee_minor, vat_minor, unwound_minor)`.
    pub amounts: (i64, i64, i64),
    /// Original quarter (`YYYY-QN`).
    pub fiscal_quarter: String,
}

impl FeeLayerRecord {
    /// Remaining fee minor units available to unwind.
    #[must_use]
    pub const fn remaining_fee_minor(&self) -> i64 {
        self.amounts.0 - self.amounts.2
    }
}

/// Cross-quarter agency fee correction booked strictly in the refund quarter (`0` Q1 mutations).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFeeCorrection {
    /// `(correction_id, original_agent_upd_id)`.
    pub ids: (PrefixedUlid, PrefixedUlid),
    /// Unwound LIFO layer sequence.
    pub layer_seq: i64,
    /// `(original_quarter, correction_quarter)`.
    pub quarters: (String, String),
    /// Economic date strictly equal to `refund_date`.
    pub economic_date: BusinessDate,
    /// `(format_version, operation_code)` (`("5.02", "18")`).
    pub meta: (String, String),
    /// `(fee_reduction_minor, vat_reduction_minor)`.
    pub reductions: (i64, i64),
}

/// Signed vendor settlement balance (`balance_minor < 0` permitted for clawbacks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorSettlementBalance {
    /// Signed balance (`< 0` represents vendor clawback debt).
    pub balance_minor: i64,
    /// Doubtful debt reserve accrued past SLA (`>= 0`).
    pub doubtful_debt_minor: i64,
    /// Date balance first turned negative.
    pub negative_since: Option<BusinessDate>,
}

impl VendorSettlementBalance {
    /// Applies a post-holdback clawback, permitting `balance_minor < 0`.
    pub fn apply_clawback(&mut self, amt: i64, date: BusinessDate) -> Result<(), MoRBillingError> {
        if amt < 0 {
            return Err(MoRBillingError::InvalidInput(format!(
                "negative clawback {amt}"
            )));
        }
        if amt > 0 {
            self.balance_minor = sub(self.balance_minor, amt)?;
            if self.balance_minor < 0 && self.negative_since.is_none() {
                self.negative_since = Some(date);
            }
        }
        Ok(())
    }

    /// Auto-offsets incoming payout against debt: returns `(debt_offset, net_payout, balance_after)`.
    pub fn apply_payout_with_auto_offset(
        &mut self,
        gross: i64,
    ) -> Result<(i64, i64, i64), MoRBillingError> {
        if gross < 0 {
            return Err(MoRBillingError::InvalidInput(format!(
                "negative payout {gross}"
            )));
        }
        let debt = self
            .balance_minor
            .min(0)
            .checked_neg()
            .ok_or(MoRBillingError::Overflow)?;
        let (offset, net) = (debt.min(gross), sub(gross, debt)?.max(0));
        self.balance_minor = add(self.balance_minor, offset)?;
        if self.balance_minor >= 0 {
            self.negative_since = None;
        }
        Ok((offset, net, self.balance_minor))
    }

    /// Accrues doubtful debt reserve when negative balance exceeds `sla_days`.
    pub fn accrue_doubtful_debt_if_overdue(
        &mut self,
        as_of: BusinessDate,
        sla_days: i32,
    ) -> Result<i64, MoRBillingError> {
        let Some(since) = self.negative_since.filter(|_| self.balance_minor < 0) else {
            return Ok(0);
        };
        if as_of < since.checked_add_days(sla_days)? {
            return Ok(0);
        }
        let exp = self
            .balance_minor
            .checked_neg()
            .ok_or(MoRBillingError::Overflow)?;
        let delta = exp.saturating_sub(self.doubtful_debt_minor);
        self.doubtful_debt_minor = add(self.doubtful_debt_minor, delta)?;
        Ok(delta)
    }
}

/// Holdback status aligned with `reghub_payout_holdback.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldbackStatus {
    /// Held pending maturity and receipt verification.
    Held,
    /// Released for payout.
    Released,
    /// Frozen due to unlinked receipt annulment or lost status.
    HoldReceiptAnnulled,
    /// Closed due to linked customer refund.
    AnnulledByRefund,
    /// Absorbed by a refund clawback.
    ClawedBack,
}

/// Per-order holdback isolated by `(order_id, receipt_uuid, refund_link_id)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayoutHoldbackRecord {
    /// Order ULID.
    pub order_id: PrefixedUlid,
    /// Held minor units.
    pub holdback_minor: i64,
    /// Earliest release date (`order_date + holdback_days`).
    pub release_on: BusinessDate,
    /// Self-employed receipt UUID bound strictly to `order_id`.
    pub receipt_uuid: Option<String>,
    /// Refund link ULID justifying receipt annulment for `order_id`.
    pub refund_link_id: Option<PrefixedUlid>,
    /// Current holdback status.
    pub status: HoldbackStatus,
}

/// Outcome of per-order self-employed receipt reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptVerificationOutcome {
    /// Receipt valid (released if mature).
    Valid,
    /// Annulled strictly due to linked customer refund.
    AnnulledByRefund,
    /// Annulled without a valid refund link -> frozen.
    HoldReceiptAnnulled,
    /// Self-employed status lost -> frozen.
    StatusLost,
}
