//! Admissible transitions evaluated against facts read under the period lock.
use crate::domain::settlement::PeriodLockState;
use aifina_core::ProblemDetails;

fn invalid_transition(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.ledger.invalid_period_transition", detail).with_status(409)
}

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
            return Err(ProblemDetails::from_code(
                "aifina.ledger.sealed_bfo_immutable",
                "ERR_SEALED_BFO_IMMUTABLE",
            )
            .with_status(409));
        }
        if epoch < 1 || epoch != expected {
            return Err(invalid_transition("stale period epoch"));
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
                )
                .with_status(409));
            }
            (
                S::HardClosed,
                T::Seal {
                    owners_approved: true,
                },
            ) => S::BfoApprovedSealed,
            _ => return Err(invalid_transition("unauthorized period transition")),
        };
        Ok((
            next,
            epoch
                .checked_add(1)
                .ok_or_else(|| invalid_transition("period epoch exhausted"))?,
        ))
    }

    /// Validates period lock state and epoch under the period lock before month-close execution.
    ///
    /// Rejects `BfoApprovedSealed` (`409`), `HardClosed` (`409`), and stale epochs (`409`).
    /// Transitions `Open -> SoftClosed` (advancing epoch) and allows authorized re-close on
    /// `SoftClosed` when the epoch matches without mutating the lock state.
    pub fn verify_close_admission(
        state: PeriodLockState,
        epoch: i64,
        expected: i64,
    ) -> Result<(PeriodLockState, i64), ProblemDetails> {
        use PeriodLockState as S;
        match state {
            S::BfoApprovedSealed => Err(ProblemDetails::from_code(
                "aifina.ledger.sealed_bfo_immutable",
                "ERR_SEALED_BFO_IMMUTABLE",
            )
            .with_status(409)),
            S::HardClosed => Err(ProblemDetails::from_code(
                "aifina.ledger.period_closed",
                "ERR_PERIOD_CLOSED",
            )
            .with_status(409)),
            S::Open => Self::transition(state, epoch, expected, PeriodTransition::SoftClose),
            S::SoftClosed => {
                if epoch < 1 || epoch != expected {
                    return Err(invalid_transition("stale period epoch"));
                }
                Ok((S::SoftClosed, epoch))
            }
        }
    }
}
