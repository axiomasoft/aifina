//! Retention horizon calculation and WORM custody mutation guards.

use aifina_core::{BusinessDate, ProblemDetails};
pub use aifina_docs::archive::retention_policy::{RetentionRule, extend_hold};
pub use aifina_docs::archive::worm_custody_service::{
    CustodyMutation, guard_mutation, manifest_blake3,
};
use aifina_ports::CustodyHoldMode;

use crate::invalid;

/// Stateless retention horizon calculator for WORM-sealed documents.
pub struct RetentionHorizonCalculator;

impl RetentionHorizonCalculator {
    /// Computes the inclusive last protected day for `rule` from `period_end`
    /// and an optional triggering `event` date. Returns `None` for open holds.
    pub fn calculate_horizon(
        rule: RetentionRule,
        period_end: BusinessDate,
        event: Option<BusinessDate>,
    ) -> Result<Option<BusinessDate>, ProblemDetails> {
        rule.horizon(period_end, event)
    }

    /// Converts an optional horizon date into a Unix epoch seconds timestamp
    /// (`23:59:59 UTC` of the horizon date, or `i64::MAX` for open holds).
    pub fn retain_until_epoch_seconds(
        horizon: Option<BusinessDate>,
    ) -> Result<i64, ProblemDetails> {
        match horizon {
            Some(day) => day
                .to_utc_midnight_ms()
                .map(|ms| ms / 1000 + 86_399)
                .map_err(invalid),
            None => Ok(i64::MAX),
        }
    }

    /// Maps an optional horizon date to the corresponding [`CustodyHoldMode`].
    #[must_use]
    pub const fn hold_mode(horizon: Option<BusinessDate>) -> CustodyHoldMode {
        if horizon.is_some() {
            CustodyHoldMode::WormRetention
        } else {
            CustodyHoldMode::LegalHold
        }
    }
}
