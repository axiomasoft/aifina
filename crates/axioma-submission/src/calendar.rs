//! Pluggable business-day deadline calculator using `calendar_<year>.json`.

use std::collections::BTreeMap;
use std::path::Path;

use aifina_core::{BusinessDate, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::invalid;

/// Day classification in a production calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DayKind {
    /// Standard working day.
    Working,
    /// Shortened pre-holiday working day (still counts as a working day).
    Shortened,
    /// Weekend non-working day.
    Weekend,
    /// Public holiday non-working day.
    Holiday,
}

impl DayKind {
    /// Returns `true` when this day counts as a business/working day.
    #[must_use]
    pub const fn is_working(self) -> bool {
        matches!(self, Self::Working | Self::Shortened)
    }
}

/// Single day entry in `calendar_<year>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarDay {
    /// Calendar date (`YYYY-MM-DD`).
    pub date: BusinessDate,
    /// Day classification.
    pub kind: DayKind,
}

/// Parsed `calendar_<year>.json` schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarYear {
    /// Calendar year (e.g. `2026`).
    pub year: i16,
    /// Map from date to [`DayKind`].
    pub days: BTreeMap<BusinessDate, DayKind>,
}

impl CalendarYear {
    /// Parses a `calendar_<year>.json` payload from JSON text.
    pub fn from_json_str(raw: &str) -> Result<Self, ProblemDetails> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawCalendar {
            year: i16,
            days: Vec<CalendarDay>,
        }
        let parsed: RawCalendar = serde_json::from_str(raw).map_err(invalid)?;
        let mut days = BTreeMap::new();
        for entry in parsed.days {
            if entry.date.inner().year() != parsed.year {
                return Err(invalid("calendar entry year mismatch"));
            }
            days.insert(entry.date, entry.kind);
        }
        Ok(Self {
            year: parsed.year,
            days,
        })
    }

    /// Loads `calendar_<year>.json` from `dir`.
    pub fn load_for_year(dir: &Path, year: i16) -> Result<Self, ProblemDetails> {
        let path = dir.join(format!("calendar_{year}.json"));
        let raw = std::fs::read_to_string(&path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.submission.calendar_unavailable",
                format!("unable to read {}: {e}", path.display()),
            )
            .with_status(422)
        })?;
        Self::from_json_str(&raw)
    }

    /// Returns `Some(true)` for working/shortened days, `Some(false)` for
    /// weekend/holiday, or `None` if `date` is missing from the calendar.
    #[must_use]
    pub fn is_working_day(&self, date: BusinessDate) -> Option<bool> {
        self.days.get(&date).map(|k| k.is_working())
    }
}

/// Pluggable business-day deadline calculator.
pub trait DeadlineCalculator {
    /// Advances `working_days` business days strictly after `start`.
    fn add_working_days(
        &self,
        start: BusinessDate,
        working_days: u32,
    ) -> Result<BusinessDate, ProblemDetails>;
}

/// [`DeadlineCalculator`] backed by a loaded [`CalendarYear`].
pub struct CalendarDeadlineCalculator<'a> {
    calendar: &'a CalendarYear,
}

impl<'a> CalendarDeadlineCalculator<'a> {
    /// Creates a calculator using `calendar`.
    #[must_use]
    pub const fn new(calendar: &'a CalendarYear) -> Self {
        Self { calendar }
    }
}

impl DeadlineCalculator for CalendarDeadlineCalculator<'_> {
    fn add_working_days(
        &self,
        start: BusinessDate,
        working_days: u32,
    ) -> Result<BusinessDate, ProblemDetails> {
        let mut cursor = start;
        if working_days == 0 {
            return loop {
                match self.calendar.is_working_day(cursor) {
                    Some(true) => break Ok(cursor),
                    Some(false) => {
                        let next = cursor.inner().tomorrow().map_err(invalid)?;
                        cursor = BusinessDate::new(next.year(), next.month(), next.day())
                            .map_err(invalid)?;
                    }
                    None => {
                        break Err(ProblemDetails::from_code(
                            "aifina.submission.calendar_incomplete",
                            format!("missing calendar entry for {cursor}"),
                        )
                        .with_status(422));
                    }
                }
            };
        }

        let mut remaining = working_days;
        while remaining > 0 {
            let next = cursor.inner().tomorrow().map_err(invalid)?;
            cursor = BusinessDate::new(next.year(), next.month(), next.day()).map_err(invalid)?;
            match self.calendar.is_working_day(cursor) {
                Some(true) => remaining -= 1,
                Some(false) => {}
                None => {
                    return Err(ProblemDetails::from_code(
                        "aifina.submission.calendar_incomplete",
                        format!("missing calendar entry for {cursor}"),
                    )
                    .with_status(422));
                }
            }
        }
        Ok(cursor)
    }
}
