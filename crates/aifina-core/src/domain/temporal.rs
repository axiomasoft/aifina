//! Valid time and system time use independent half-open intervals.
use crate::BusinessDate;
use serde::{Deserialize, Serialize};

/// Coordinates of a reproducible snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemporalSlice {
    /// Effective business date.
    pub valid_on: BusinessDate,
    /// What was recorded by this instant.
    pub known_at_ms: i64,
}

/// Business-time interval of a version.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValidInterval {
    /// Inclusive start.
    pub valid_from: BusinessDate,
    /// Exclusive end, open when absent.
    pub valid_to: Option<BusinessDate>,
}
impl ValidInterval {
    /// Reject empty and inverted intervals.
    pub fn is_valid(self) -> bool {
        self.valid_to.is_none_or(|end| self.valid_from < end)
    }
    /// Evaluate both half-open axes.
    pub fn visible(self, slice: TemporalSlice, recorded: i64, superseded: Option<i64>) -> bool {
        self.valid_from <= slice.valid_on
            && self.valid_to.is_none_or(|end| slice.valid_on < end)
            && recorded <= slice.known_at_ms
            && superseded.is_none_or(|end| slice.known_at_ms < end)
    }
}
