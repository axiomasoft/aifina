//! Calendar-year retention measured from the close of the relevant period.

use aifina_core::{BusinessDate, ProblemDetails};
use serde::{Deserialize, Serialize};

/// Rule selected by the archive classification policy.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RetentionRule {
    /// Five complete calendar years following the reporting year.
    FiveYears,
    /// Six complete calendar years following the reporting year.
    SixYears,
    /// Five years after the asset exits the register.
    #[serde(rename = "FA_5Y_POST_EXIT")]
    Fa5yPostExit,
    /// Fifteen years following the last application of a loss.
    #[serde(rename = "LOSS_CARRY_15Y")]
    LossCarry15y,
    /// Personnel records subject to fifty-year retention.
    FiftyYears,
    /// Personnel records subject to seventy-five-year retention.
    SeventyFiveYears,
    /// Indefinite legal hold.
    OpenHold,
}

impl RetentionRule {
    /// Last protected day. Event-based rules remain open until the triggering
    /// event (asset exit or last use of loss) has occurred. Later settlement
    /// or termination extends the corresponding reporting-year floor.
    pub fn horizon(
        self,
        period_end: BusinessDate,
        event: Option<BusinessDate>,
    ) -> Result<Option<BusinessDate>, ProblemDetails> {
        let (base, years) = match self {
            Self::FiveYears => (Some(event.unwrap_or(period_end)), 5),
            Self::SixYears => (Some(period_end), 6),
            Self::Fa5yPostExit => (event, 5),
            Self::LossCarry15y => (event, 15),
            Self::FiftyYears => (Some(event.unwrap_or(period_end)), 50),
            Self::SeventyFiveYears => (Some(event.unwrap_or(period_end)), 75),
            Self::OpenHold => return Ok(None),
        };
        base.map(|date| {
            let year = period_end.max(date).inner().year() + years;
            BusinessDate::new(year, 12, 31).map_err(crate::invalid)
        })
        .transpose()
    }
}

/// Validate a replacement hold, treating an open horizon as infinity.
pub fn extend_hold(
    current: Option<BusinessDate>,
    proposed: Option<BusinessDate>,
) -> Result<Option<BusinessDate>, ProblemDetails> {
    if proposed.is_some_and(|end| current.is_none_or(|old| end < old)) {
        return Err(aifina_core::problem_from_code(
            "aifina.archive.legal_hold_locked",
            "retention horizon cannot be shortened",
        )
        .with_status(423));
    }
    Ok(proposed)
}
