//! Admissible transitions evaluated against facts read under the period lock.
use super::invalid;
use crate::domain::settlement::PeriodLockState;
use aifina_core::ProblemDetails;

/// Evidence supplied by the transaction that owns the lock.
pub enum PeriodTransition {
    /// Start month close.
    SoftClose,
    /// End month close after checking open quarantine cases.
    HardClose {
        /// Whether an unresolved item blocks close.
        quarantined: bool,
    },
    /// Reopen using a second actor's period/epoch-bound decision.
    Reopen {
        /// Whether approval was consumed in this transaction.
        approved: bool,
        /// Existing approved annual financial statement.
        year_sealed: bool,
    },
    /// Seal against a verified owners' resolution.
    Seal {
        /// Verified approval of the annual financial statement.
        owners_approved: bool,
    },
}
/// Validates the expected epoch and adjacent lock states.
pub struct PeriodLockStateMachine;
impl PeriodLockStateMachine {
    /// Returns the next state and epoch or an actionable rejection.
    pub fn transition(
        state: PeriodLockState,
        epoch: i64,
        expected: i64,
        action: PeriodTransition,
    ) -> Result<(PeriodLockState, i64), ProblemDetails> {
        use PeriodLockState as S;
        use PeriodTransition as T;
        if state == S::BfoApprovedSealed {
            return Err(invalid("ERR_SEALED_BFO_IMMUTABLE"));
        }
        if epoch < 1 || epoch != expected {
            return Err(invalid("stale period epoch"));
        }
        let next = match (state, action) {
            (S::Open, T::SoftClose)
            | (
                S::HardClosed,
                T::Reopen {
                    approved: true,
                    year_sealed: false,
                },
            ) => S::SoftClosed,
            (S::SoftClosed, T::HardClose { quarantined: false }) => S::HardClosed,
            (S::SoftClosed, T::HardClose { quarantined: true }) => {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.period_close_blocked_by_quarantine",
                    "resolve quarantine before close",
                ));
            }
            (
                S::HardClosed,
                T::Seal {
                    owners_approved: true,
                },
            ) => S::BfoApprovedSealed,
            _ => return Err(invalid("unauthorized period transition")),
        };
        Ok((
            next,
            epoch
                .checked_add(1)
                .ok_or_else(|| invalid("period epoch exhausted"))?,
        ))
    }
}
