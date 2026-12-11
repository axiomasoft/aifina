//! Effective book dates and reporting roles for primary corrections.
use super::invalid;
use crate::domain::{journal::ReconBridgeCode, settlement::PeriodLockState};
use aifina_core::{BusinessDate, Money, ProblemDetails};

/// Account mapping key resolved against the organization's pinned profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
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
}
