//! `MonotonicClockGuard` (`<= 300 s` non-overridable rollback tolerance) over `lic_clock_anchor`,
//! signed TKS/EDO/bank receipts, `fin_journal_entry.max_posted_at`, `lic_state.updated_at`,
//! and monotonic OS timer checks.

use aifina_core::{ProblemDetails, ProblemViolation};
use serde::{Deserialize, Serialize};

/// Hard non-overridable rollback tolerance (`<= 300 s` inclusive).
pub const MAX_CLOCK_ROLLBACK_SECS: i64 = 300;

/// Inputs evaluated by [`MonotonicClockGuard::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockAnchorCheckInput {
    /// Current wall-clock time in Unix epoch seconds.
    pub os_now_epoch_secs: i64,
    /// Stored monotonic high-water mark from `lic_clock_anchor.max_observed_utc_secs`.
    pub stored_hwm_epoch_secs: i64,
    /// Optional latest signed TKS/EDO/bank receipt timestamp.
    pub signed_receipt_utc_secs: Option<i64>,
    /// Optional maximum `posted_at` across `fin_journal_entry` (epoch seconds).
    pub journal_max_posted_secs: Option<i64>,
    /// Optional `lic_state.updated_at` timestamp (epoch seconds).
    pub lic_state_updated_secs: Option<i64>,
    /// Optional signed `monotonicClockAnchorEpochSec` from `.axlic` payload.
    pub envelope_clock_anchor_secs: Option<i64>,
    /// Optional monotonic OS timer check: `(previous_os_wall_secs, elapsed_monotonic_secs)`.
    pub monotonic_timer_sample: Option<(i64, i64)>,
    /// Whether `lic_clock_anchor.tamper_detected` was already persisted.
    pub persisted_tamper_detected: bool,
}

/// Outcome of [`MonotonicClockGuard::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClockGuardVerdict {
    /// Clock is monotonic within `<= 300 s`; caller MUST persist `new_hwm_epoch_secs`.
    Valid {
        /// Effective high-water mark before this observation.
        previous_hwm_epoch_secs: i64,
        /// Monotonically non-decreasing new high-water mark (`>= previous_hwm_epoch_secs`).
        new_hwm_epoch_secs: i64,
    },
    /// Clock rolled back by `> 300 s` or persistent tamper already recorded -> `TAMPER_FAIL_CLOSED`.
    TamperRollbackDetected {
        /// Effective high-water mark that was violated.
        hwm_epoch_secs: i64,
        /// Observed wall-clock seconds.
        os_now_epoch_secs: i64,
        /// Rollback magnitude in seconds (`> 300`).
        rollback_secs: i64,
        /// Canonical `HTTP 403 aifina.license.clock_rollback_detected`.
        problem: Box<ProblemDetails>,
    },
}

/// Stateless monotonic clock rollback detector (`<= 300 s` tolerance).
pub struct MonotonicClockGuard;

impl MonotonicClockGuard {
    /// Computes effective HWM from all trusted sources and checks `os_now >= hwm - 300`.
    #[must_use]
    pub fn evaluate(input: &ClockAnchorCheckInput) -> ClockGuardVerdict {
        let mut hwm = input.stored_hwm_epoch_secs.max(0);
        if let Some(t) = input.signed_receipt_utc_secs {
            hwm = hwm.max(t);
        }
        if let Some(t) = input.journal_max_posted_secs {
            hwm = hwm.max(t);
        }
        if let Some(t) = input.lic_state_updated_secs {
            hwm = hwm.max(t);
        }
        if let Some(t) = input.envelope_clock_anchor_secs {
            hwm = hwm.max(t);
        }
        if let Some((prev_wall, elapsed_mono)) = input.monotonic_timer_sample
            && elapsed_mono >= 0
        {
            hwm = hwm.max(prev_wall.saturating_add(elapsed_mono));
        }

        if input.persisted_tamper_detected {
            let rollback_secs = hwm.saturating_sub(input.os_now_epoch_secs).max(0);
            let problem = ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                format!(
                    "TAMPER_FAIL_CLOSED: persistent clock/signature tamper anchor active (hwm={hwm}, os_now={})",
                    input.os_now_epoch_secs
                ),
            )
            .with_violations(vec![ProblemViolation {
                field: "monotonicClockAnchorEpochSec".to_owned(),
                code: "TAMPER_FAIL_CLOSED".to_owned(),
                message: "Persisted tamper flag requires authorized resynchronization and valid signed envelope.".to_owned(),
            }]);
            return ClockGuardVerdict::TamperRollbackDetected {
                hwm_epoch_secs: hwm,
                os_now_epoch_secs: input.os_now_epoch_secs,
                rollback_secs,
                problem: Box::new(problem),
            };
        }

        let rollback_secs = hwm.saturating_sub(input.os_now_epoch_secs);
        if rollback_secs > MAX_CLOCK_ROLLBACK_SECS {
            let problem = ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                format!(
                    "MonotonicClockGuard detected system clock rollback of {rollback_secs}s (> {MAX_CLOCK_ROLLBACK_SECS}s limit; hwm={hwm}, os_now={})",
                    input.os_now_epoch_secs
                ),
            )
            .with_violations(vec![ProblemViolation {
                field: "osNowEpochSecs".to_owned(),
                code: "clock_rollback_detected".to_owned(),
                message: format!(
                    "Rollback {rollback_secs}s exceeds {MAX_CLOCK_ROLLBACK_SECS}s tolerance; node transitioned to TAMPER_FAIL_CLOSED."
                ),
            }]);
            return ClockGuardVerdict::TamperRollbackDetected {
                hwm_epoch_secs: hwm,
                os_now_epoch_secs: input.os_now_epoch_secs,
                rollback_secs,
                problem: Box::new(problem),
            };
        }

        // HWM strictly non-decreasing.
        let new_hwm = hwm.max(input.os_now_epoch_secs);
        ClockGuardVerdict::Valid {
            previous_hwm_epoch_secs: hwm,
            new_hwm_epoch_secs: new_hwm,
        }
    }
}
