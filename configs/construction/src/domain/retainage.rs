//! Guarantee retainage lifecycle and four statutory settlement outcomes.

use aifina_core::{
    BusinessDate, DocumentId, Money, ProblemDetails, RationalRate, RoundingMode,
    apply_rational_rate,
};
use serde::{Deserialize, Serialize};

use super::{bad, err, me, money, same_cur};

/// Canonical RFC 9457 error code when price-reduction settlement omits `ukd_doc_id`.
pub const ERR_UKD_REQUIRED: &str = "aifina.construction.ukd_required";

/// Counterparty perspective on a guarantee retainage position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RetentionSide {
    /// Retainage receivable asset held by the contractor.
    ContractorAsset,
    /// Retainage payable liability held by the customer.
    CustomerLiability,
}

/// Lifecycle status of a guarantee retainage position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RetentionStatus {
    /// Open retainage withheld until defect-liability expiry.
    Open,
    /// Partially released; open balance remains `> 0`.
    PartiallyReleased,
    /// Fully released back to regular AR/AP.
    ReleasedToArAp,
    /// Settled as a price reduction backed by a corrective document.
    PriceReductionUkd,
    /// Offset against defect damages/penalties (zero VAT mutation).
    DamageClaim7602,
    /// Written off upon expiration of statutory limitation.
    WrittenOffLimitation,
}

/// Current state of an open guarantee retainage record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RetentionState {
    /// Asset or liability side.
    pub side: RetentionSide,
    /// Original retained amount (`> 0`).
    pub retained_total: Money,
    /// Remaining open amount (`0 <= open_amount <= retained_total`).
    pub open_amount: Money,
    /// Contractual release date.
    pub release_date: BusinessDate,
}

/// One of the four legal outcomes for closing or reducing guarantee retainage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetentionOutcome {
    /// Release retainage back to regular AR/AP.
    ReleaseToArAp,
    /// Contract price reduction requiring `ukd_doc_id`.
    PriceReductionUkd {
        /// Mandatory corrective document identifier.
        ukd_doc_id: Option<DocumentId>,
        /// Output VAT rate and explicit rounding mode.
        vat: (RationalRate, RoundingMode),
    },
    /// Offset against defect damages/penalties (zero VAT mutation).
    DamageClaim,
    /// Write-off upon expiry of statutory limitation.
    WrittenOffLimitation,
}

/// Verified movement plan produced by [`apply_retention_outcome`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionMovementPlan {
    /// Resulting retainage status.
    pub resulting_status: RetentionStatus,
    /// Settled amount (`> 0`) and remaining open balance (`(applied, open_after)`).
    pub applied_and_open: (Money, Money),
    /// Corrective document ID (`PriceReductionUkd` only).
    pub ukd_doc_id: Option<DocumentId>,
    /// Price-reduction split `(net_reduction, vat_adjustment)`; both `0` unless `PriceReductionUkd`.
    pub reduction_and_vat: (Money, Money),
    /// True only for `PriceReductionUkd`.
    pub mutates_vat: bool,
}

/// Applies one of the four legal outcomes to an open guarantee retainage balance.
pub fn apply_retention_outcome(
    st: &RetentionState,
    out: &RetentionOutcome,
    amt: Money,
) -> Result<RetentionMovementPlan, ProblemDetails> {
    let cur = st.retained_total.currency;
    same_cur(cur, &[st.open_amount, amt])?;
    let invalid = st.retained_total.minor <= 0
        || st.open_amount.minor < 0
        || st.open_amount.minor > st.retained_total.minor
        || amt.minor <= 0
        || amt.minor > st.open_amount.minor;
    if invalid {
        return Err(bad("invalid retainage state or amount"));
    }
    let open_after = st.open_amount.checked_sub(amt).map_err(me)?;
    let z = Money::zero(cur);
    let plain = |s| RetentionMovementPlan {
        resulting_status: s,
        applied_and_open: (amt, open_after),
        ukd_doc_id: None,
        reduction_and_vat: (z, z),
        mutates_vat: false,
    };
    match out {
        RetentionOutcome::ReleaseToArAp => Ok(plain(if open_after.minor == 0 {
            RetentionStatus::ReleasedToArAp
        } else {
            RetentionStatus::PartiallyReleased
        })),
        RetentionOutcome::DamageClaim => Ok(plain(RetentionStatus::DamageClaim7602)),
        RetentionOutcome::WrittenOffLimitation => Ok(plain(RetentionStatus::WrittenOffLimitation)),
        RetentionOutcome::PriceReductionUkd { ukd_doc_id, vat } => {
            let h = Some("Attach ukd_doc_id.");
            let doc = ukd_doc_id
                .clone()
                .ok_or_else(|| err(ERR_UKD_REQUIRED, 422, "ukd_doc_id required", h))?;
            if vat.0.num() < 0 {
                return Err(bad("vat_rate < 0"));
            }
            let den = vat
                .0
                .den()
                .checked_add(vat.0.num())
                .ok_or_else(|| bad("overflow"))?;
            let inc = RationalRate::new(vat.0.num(), den).map_err(me)?;
            let v = money(apply_rational_rate(amt.minor, inc, vat.1).map_err(me)?, cur)?;
            let net = amt.checked_sub(v).map_err(me)?;
            Ok(RetentionMovementPlan {
                resulting_status: RetentionStatus::PriceReductionUkd,
                applied_and_open: (amt, open_after),
                ukd_doc_id: Some(doc),
                reduction_and_vat: (net, v),
                mutates_vat: true,
            })
        }
    }
}
