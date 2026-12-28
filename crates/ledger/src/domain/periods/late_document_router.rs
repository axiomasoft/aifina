//! Effective book dates and reporting roles for primary corrections.
use super::{
    invalid,
    late_date_decision::{LateDateResolution, LateDocumentDateDecisionReceipt},
};
use crate::domain::{journal::ReconBridgeCode, settlement::PeriodLockState};
use aifina_core::{BusinessDate, Money, ProblemDetails};

/// Account mapping key resolved against the organization's pinned profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CorrectionOrigin {
    /// Operating accounts in the open fiscal year.
    Operating,
    /// Other income or expense in profit and loss.
    #[serde(rename = "pnl_99")]
    ProfitAndLoss,
    /// Prior-period opening equity.
    #[serde(rename = "equity_84")]
    Equity,
}
/// Statutory classification and its bridge to management reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct BookRoute {
    /// Date admitted to the statutory journal.
    pub occurred_on: BusinessDate,
    /// Account role and deferred-tax origin.
    pub origin: CorrectionOrigin,
    /// Explanation shared by the book emissions.
    pub bridge: ReconBridgeCode,
    /// Comparative financial year to restate.
    pub restatement_year: Option<i16>,
}
/// Signed accounting policy in force for the organization.
pub struct LateDocumentRouter {
    /// Equality with this amount is material.
    pub materiality: Money,
    /// Small enterprise applies simplified accounting.
    pub simplified: bool,
}
impl LateDocumentRouter {
    /// Resolve an accounting route after checking posting admission.
    pub fn primary(
        &self,
        amount: Money,
        economic: BusinessDate,
        first_open: BusinessDate,
        state: PeriodLockState,
    ) -> Result<BookRoute, ProblemDetails> {
        if self.materiality.currency != amount.currency || self.materiality.minor < 0 {
            return Err(invalid("invalid materiality policy"));
        }
        let year = economic.inner().year();
        let same_year = year == first_open.inner().year();
        let (occurred_on, origin, bridge) = match state {
            PeriodLockState::Open => (
                economic,
                CorrectionOrigin::Operating,
                ReconBridgeCode::Identical,
            ),
            PeriodLockState::SoftClosed => {
                return Err(invalid("explicit soft admission or redirect required"));
            }
            PeriodLockState::HardClosed if same_year && first_open >= economic => (
                first_open,
                CorrectionOrigin::Operating,
                ReconBridgeCode::TimingAccrualDiff,
            ),
            PeriodLockState::BfoApprovedSealed if first_open.inner().year() > year => {
                if !self.simplified
                    && i128::from(amount.minor).abs() >= i128::from(self.materiality.minor)
                {
                    (
                        first_open,
                        CorrectionOrigin::Equity,
                        ReconBridgeCode::PriorPeriodRestatement84,
                    )
                } else {
                    (
                        first_open,
                        CorrectionOrigin::ProfitAndLoss,
                        ReconBridgeCode::TimingAccrualDiff,
                    )
                }
            }
            _ => return Err(invalid("approved reopening and statement version required")),
        };
        Ok(BookRoute {
            occurred_on,
            origin,
            bridge,
            restatement_year: (origin == CorrectionOrigin::Equity).then_some(year),
        })
    }

    /// Resolve an accounting route using an explicit, non-confirming `D1` date decision.
    ///
    /// - `SoftClosed` without a `D1` decision always fails closed (no silent redirect).
    /// - `HardClosed` never permits `AdmitOriginalPeriod`; only explicit `RedirectOpenPeriod`
    ///   routes to `first_open`, leaving the closed month untouched.
    /// - `BfoApprovedSealed` never permits `AdmitOriginalPeriod` or `RequireReopen`.
    #[expect(
        clippy::too_many_arguments,
        reason = "pure router taking explicit lock epoch, policy version, and optional D1 receipt"
    )]
    pub fn primary_with_decision(
        &self,
        amount: Money,
        economic: BusinessDate,
        first_open: BusinessDate,
        state: PeriodLockState,
        current_epoch: i64,
        current_policy_version: &str,
        decision: Option<&LateDocumentDateDecisionReceipt>,
    ) -> Result<BookRoute, ProblemDetails> {
        if self.materiality.currency != amount.currency || self.materiality.minor < 0 {
            return Err(invalid("invalid materiality policy"));
        }
        let year = economic.inner().year();
        let same_year = year == first_open.inner().year();

        if let Some(d) = decision {
            d.verify_does_not_confirm_group()?;
            if d.bound_period_epoch != current_epoch {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.invalid_period_transition",
                    "D1 decision bound to a stale period epoch",
                )
                .with_status(409));
            }
            if d.policy_version != current_policy_version {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.policy_version_drift",
                    "D1 decision bound to an outdated policy version",
                )
                .with_status(409));
            }
            if d.economic_date != economic
                || d.amount.minor != amount.minor
                || d.amount.currency != amount.currency
                || d.reason.trim().is_empty()
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.date_decision_mismatch",
                    "D1 decision does not match document economic date, amount, or reason",
                )
                .with_status(409));
            }
        }

        let (occurred_on, origin, bridge) = match (state, decision.map(|d| (d.resolution, d))) {
            (PeriodLockState::Open, None)
            | (PeriodLockState::Open, Some((LateDateResolution::AdmitOriginalPeriod, _))) => (
                economic,
                CorrectionOrigin::Operating,
                ReconBridgeCode::Identical,
            ),
            (PeriodLockState::SoftClosed, None) => {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.late_date_decision_required",
                    "explicit D1 decision required for SoftClosed period; no silent redirect",
                )
                .with_status(409));
            }
            (PeriodLockState::SoftClosed, Some((LateDateResolution::AdmitOriginalPeriod, d)))
                if d.selected_date == economic =>
            {
                (
                    economic,
                    CorrectionOrigin::Operating,
                    ReconBridgeCode::Identical,
                )
            }
            (PeriodLockState::SoftClosed, Some((LateDateResolution::RedirectOpenPeriod, d)))
                if d.selected_date == first_open && first_open >= economic =>
            {
                (
                    first_open,
                    CorrectionOrigin::Operating,
                    ReconBridgeCode::TimingAccrualDiff,
                )
            }
            (PeriodLockState::HardClosed, Some((LateDateResolution::RedirectOpenPeriod, d)))
                if same_year && d.selected_date == first_open && first_open >= economic =>
            {
                (
                    first_open,
                    CorrectionOrigin::Operating,
                    ReconBridgeCode::TimingAccrualDiff,
                )
            }
            (PeriodLockState::HardClosed, Some((LateDateResolution::AdmitOriginalPeriod, _))) => {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.period_closed",
                    "ERR_PERIOD_CLOSED: hard close cannot be bypassed by D1",
                )
                .with_status(409));
            }
            (
                PeriodLockState::BfoApprovedSealed,
                Some((LateDateResolution::RedirectOpenPeriod, d)),
            ) if d.selected_date == first_open && first_open.inner().year() > year => {
                if !self.simplified
                    && i128::from(amount.minor).abs() >= i128::from(self.materiality.minor)
                {
                    (
                        first_open,
                        CorrectionOrigin::Equity,
                        ReconBridgeCode::PriorPeriodRestatement84,
                    )
                } else {
                    (
                        first_open,
                        CorrectionOrigin::ProfitAndLoss,
                        ReconBridgeCode::TimingAccrualDiff,
                    )
                }
            }
            (PeriodLockState::BfoApprovedSealed, _) => {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.sealed_bfo_immutable",
                    "ERR_SEALED_BFO_IMMUTABLE: approved financial statement excludes reopening",
                )
                .with_status(409));
            }
            _ => {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.invalid_date_decision",
                    "selected D1 decision does not authorize routing in the current period state",
                )
                .with_status(409));
            }
        };
        Ok(BookRoute {
            occurred_on,
            origin,
            bridge,
            restatement_year: (origin == CorrectionOrigin::Equity).then_some(year),
        })
    }
}
