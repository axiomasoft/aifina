//! Explicit calendar math primitives consuming signed `.atcp` `calendar_<year>.json`.
//!
//! Eliminates implicit weekend/month-end assumptions across jurisdictions by requiring
//! versioned yearly calendar data (`weekend_days`, `holidays`, `working_day_overrides`)
//! and exposing strictly deterministic primitives:
//! - [`add_months_clamp_end`]
//! - [`next_business_day`]
//! - [`business_days_between`]

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, ProblemDetails};
use jiff::civil::{Date, Weekday};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum consecutive non-working days allowed when advancing to the next business day.
const MAX_BUSINESS_DAY_SEARCH_STEPS: u16 = 366;

/// Weekday identifier used in `.atcp` `calendar_<year>.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CalendarWeekday {
    /// Monday.
    Mon,
    /// Tuesday.
    Tue,
    /// Wednesday.
    Wed,
    /// Thursday.
    Thu,
    /// Friday.
    Fri,
    /// Saturday.
    Sat,
    /// Sunday.
    Sun,
}

impl From<Weekday> for CalendarWeekday {
    fn from(wd: Weekday) -> Self {
        match wd {
            Weekday::Monday => Self::Mon,
            Weekday::Tuesday => Self::Tue,
            Weekday::Wednesday => Self::Wed,
            Weekday::Thursday => Self::Thu,
            Weekday::Friday => Self::Fri,
            Weekday::Saturday => Self::Sat,
            Weekday::Sunday => Self::Sun,
        }
    }
}

/// Versioned single-year statutory calendar loaded from `.atcp` `calendar_<year>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackCalendarYear {
    /// Four-digit calendar year covered by this file (e.g. `2026`).
    pub year: i16,
    /// Weekly non-working days (e.g. `[SAT, SUN]` or `[FRI, SAT]`).
    pub weekend_days: BTreeSet<CalendarWeekday>,
    /// Public holidays and transferred non-working dates within `year`.
    #[serde(default)]
    pub holidays: BTreeSet<BusinessDate>,
    /// Transferred working days within `year` that override `weekend_days`.
    #[serde(default)]
    pub working_day_overrides: BTreeSet<BusinessDate>,
}

impl PackCalendarYear {
    /// Validates year alignment, disjoint holiday/override sets, and non-empty workweek.
    pub fn validate(&self) -> Result<(), CalendarError> {
        if self.weekend_days.len() >= 7 {
            return Err(CalendarError::InvalidCalendar(format!(
                "year {} marks all 7 weekdays as non-working",
                self.year
            )));
        }
        for &holiday in &self.holidays {
            if holiday.inner().year() != self.year {
                return Err(CalendarError::DateOutsideCalendarYear {
                    date: holiday,
                    year: self.year,
                });
            }
            if self.working_day_overrides.contains(&holiday) {
                return Err(CalendarError::ConflictingDayClassification(holiday));
            }
        }
        for &workday in &self.working_day_overrides {
            if workday.inner().year() != self.year {
                return Err(CalendarError::DateOutsideCalendarYear {
                    date: workday,
                    year: self.year,
                });
            }
        }
        Ok(())
    }

    /// Parses and validates one `.atcp` `calendar_<year>.json` payload.
    pub fn from_json(raw_json: &str) -> Result<Self, CalendarError> {
        let parsed: Self = serde_json::from_str(raw_json)
            .map_err(|e| CalendarError::InvalidCalendar(e.to_string()))?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Evaluates whether `date` (within `self.year`) is a business day.
    #[must_use]
    pub fn is_business_day(&self, date: BusinessDate) -> bool {
        if self.working_day_overrides.contains(&date) {
            return true;
        }
        if self.holidays.contains(&date) {
            return false;
        }
        let weekday = CalendarWeekday::from(date.inner().weekday());
        !self.weekend_days.contains(&weekday)
    }
}

/// Multi-year jurisdiction calendar loaded from `.atcp` `calendar_<year>.json` files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JurisdictionCalendar {
    years: BTreeMap<i16, PackCalendarYear>,
}

impl JurisdictionCalendar {
    /// Builds a validated calendar from parsed [`PackCalendarYear`] definitions.
    pub fn new(entries: Vec<PackCalendarYear>) -> Result<Self, CalendarError> {
        let mut years = BTreeMap::new();
        for entry in entries {
            entry.validate()?;
            if years.insert(entry.year, entry).is_some() {
                return Err(CalendarError::InvalidCalendar(
                    "duplicate calendar year".to_owned(),
                ));
            }
        }
        Ok(Self { years })
    }

    /// Extracts and validates all `calendar_<year>.json` entries from an `.atcp` file map.
    pub fn from_archive_files(files: &BTreeMap<String, Vec<u8>>) -> Result<Self, CalendarError> {
        let mut entries = Vec::new();
        for (path, bytes) in files {
            let Some(name) = path.rsplit('/').next() else {
                continue;
            };
            let Some(year_part) = name
                .strip_prefix("calendar_")
                .and_then(|rest| rest.strip_suffix(".json"))
            else {
                continue;
            };
            let expected_year: i16 = year_part.parse().map_err(|_| {
                CalendarError::InvalidCalendar(format!("invalid calendar filename `{name}`"))
            })?;
            let raw = std::str::from_utf8(bytes)
                .map_err(|e| CalendarError::InvalidCalendar(e.to_string()))?;
            let cal = PackCalendarYear::from_json(raw)?;
            if cal.year != expected_year {
                return Err(CalendarError::InvalidCalendar(format!(
                    "filename `{name}` year {expected_year} does not match payload year {}",
                    cal.year
                )));
            }
            entries.push(cal);
        }
        Self::new(entries)
    }

    /// Returns `true` if `date` is a business day under the loaded pack calendar.
    pub fn is_business_day(&self, date: BusinessDate) -> Result<bool, CalendarError> {
        let year = date.inner().year();
        let cal = self
            .years
            .get(&year)
            .ok_or(CalendarError::MissingCalendarYear(year))?;
        Ok(cal.is_business_day(date))
    }
}

/// Failure during explicit calendar loading or arithmetic.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CalendarError {
    /// Malformed `calendar_<year>.json` payload.
    #[error("invalid pack calendar: {0}")]
    InvalidCalendar(String),
    /// Date listed in holidays/overrides falls outside the file's `year`.
    #[error("calendar date {date} does not belong to year {year}")]
    DateOutsideCalendarYear {
        /// Offending date.
        date: BusinessDate,
        /// Declared calendar year.
        year: i16,
    },
    /// Date appears in both `holidays` and `working_day_overrides`.
    #[error("date {0} cannot be both a holiday and a working-day override")]
    ConflictingDayClassification(BusinessDate),
    /// Calendar arithmetic crossed into a year not present in `.atcp` `calendar_<year>.json`.
    #[error("missing calendar_{0}.json for calendar calculation")]
    MissingCalendarYear(i16),
    /// Date calculation exceeded valid civil date range or search bound.
    #[error("calendar date out of range: {0}")]
    DateOutOfRange(String),
}

impl CalendarError {
    /// Maps this error to an RFC 9457 [`ProblemDetails`].
    #[must_use]
    pub fn problem(self) -> ProblemDetails {
        ProblemDetails::from_code("aifina.tax.calendar_error", self.to_string()).with_status(422)
    }
}

/// Shifts `date` by signed `months`, clamping the day to the last valid day of the target month.
///
/// Examples:
/// - `2026-01-31` + `1` month -> `2026-02-28`
/// - `2024-01-31` + `1` month -> `2024-02-29`
/// - `2026-03-31` + `-1` month -> `2026-02-28`
pub fn add_months_clamp_end(
    date: BusinessDate,
    months: i32,
) -> Result<BusinessDate, CalendarError> {
    let inner = date.inner();
    let total_months =
        i64::from(inner.year()) * 12 + i64::from(inner.month() - 1) + i64::from(months);
    let target_year = i16::try_from(total_months.div_euclid(12))
        .map_err(|_| CalendarError::DateOutOfRange("target year out of i16 range".to_owned()))?;
    let target_month = i8::try_from(total_months.rem_euclid(12) + 1)
        .map_err(|_| CalendarError::DateOutOfRange("target month out of range".to_owned()))?;
    let first_of_month = Date::new(target_year, target_month, 1)
        .map_err(|e| CalendarError::DateOutOfRange(e.to_string()))?;
    let clamped_day = inner.day().min(first_of_month.days_in_month());
    BusinessDate::new(target_year, target_month, clamped_day)
        .map_err(|e| CalendarError::DateOutOfRange(e.to_string()))
}

/// Returns `date` if it is a business day, or the earliest business day strictly after `date`
/// according to the loaded `.atcp` `calendar_<year>.json`.
pub fn next_business_day(
    calendar: &JurisdictionCalendar,
    date: BusinessDate,
) -> Result<BusinessDate, CalendarError> {
    let mut cursor = date;
    for _ in 0..=MAX_BUSINESS_DAY_SEARCH_STEPS {
        if calendar.is_business_day(cursor)? {
            return Ok(cursor);
        }
        cursor = cursor
            .checked_add_days(1)
            .map_err(|e| CalendarError::DateOutOfRange(e.to_string()))?;
    }
    Err(CalendarError::DateOutOfRange(format!(
        "no business day found within {MAX_BUSINESS_DAY_SEARCH_STEPS} days of {date}"
    )))
}

/// Counts signed business days in `(start, end]` when `start <= end`, and `-business_days_between(end, start)`
/// when `start > end`, using strictly the loaded `.atcp` `calendar_<year>.json`.
pub fn business_days_between(
    calendar: &JurisdictionCalendar,
    start: BusinessDate,
    end: BusinessDate,
) -> Result<i64, CalendarError> {
    if start == end {
        // Still validate that the calendar covers the requested year.
        let _ = calendar.is_business_day(start)?;
        return Ok(0);
    }
    let (from, to, sign) = if start < end {
        (start, end, 1_i64)
    } else {
        (end, start, -1_i64)
    };
    let mut count = 0_i64;
    let mut cursor = from;
    while cursor < to {
        cursor = cursor
            .checked_add_days(1)
            .map_err(|e| CalendarError::DateOutOfRange(e.to_string()))?;
        if calendar.is_business_day(cursor)? {
            count = count
                .checked_add(1)
                .ok_or_else(|| CalendarError::DateOutOfRange("day count overflow".to_owned()))?;
        }
    }
    Ok(count * sign)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Result<BusinessDate, CalendarError> {
        BusinessDate::parse(s).map_err(|e| CalendarError::DateOutOfRange(e.to_string()))
    }

    fn sample_calendar() -> Result<JurisdictionCalendar, CalendarError> {
        let json_2026 = r#"{
          "year": 2026,
          "weekend_days": ["SAT", "SUN"],
          "holidays": ["2026-01-01", "2026-01-02", "2026-05-01"],
          "working_day_overrides": ["2026-05-02"]
        }"#;
        let files = BTreeMap::from([(
            "calendars/calendar_2026.json".to_owned(),
            json_2026.as_bytes().to_vec(),
        )]);
        JurisdictionCalendar::from_archive_files(&files)
    }

    #[test]
    fn add_months_clamps_end_of_month_across_leap_and_non_leap_years() -> Result<(), CalendarError>
    {
        assert_eq!(add_months_clamp_end(d("2026-01-31")?, 1)?, d("2026-02-28")?);
        assert_eq!(add_months_clamp_end(d("2024-01-31")?, 1)?, d("2024-02-29")?);
        assert_eq!(
            add_months_clamp_end(d("2024-02-29")?, 12)?,
            d("2025-02-28")?
        );
        assert_eq!(
            add_months_clamp_end(d("2026-03-31")?, -1)?,
            d("2026-02-28")?
        );
        assert_eq!(
            add_months_clamp_end(d("2026-01-15")?, 13)?,
            d("2027-02-15")?
        );
        Ok(())
    }

    #[test]
    fn next_business_day_and_between_honor_holidays_and_working_overrides()
    -> Result<(), CalendarError> {
        let cal = sample_calendar()?;
        // 2026-01-01 (Thu holiday), 01-02 (Fri holiday), 01-03 (Sat), 01-04 (Sun) -> 01-05 (Mon)
        assert_eq!(next_business_day(&cal, d("2026-01-01")?)?, d("2026-01-05")?);
        // 2026-05-01 is Fri holiday, 2026-05-02 is Sat working-day override -> 05-02
        assert_eq!(next_business_day(&cal, d("2026-05-01")?)?, d("2026-05-02")?);
        assert_eq!(next_business_day(&cal, d("2026-05-02")?)?, d("2026-05-02")?);

        // From 2026-04-30 (Thu) to 2026-05-04 (Mon):
        // 05-01 holiday (no), 05-02 override Sat (yes), 05-03 Sun (no), 05-04 Mon (yes) => 2 days.
        assert_eq!(
            business_days_between(&cal, d("2026-04-30")?, d("2026-05-04")?)?,
            2
        );
        assert_eq!(
            business_days_between(&cal, d("2026-05-04")?, d("2026-04-30")?)?,
            -2
        );
        assert_eq!(
            business_days_between(&cal, d("2026-05-04")?, d("2026-05-04")?)?,
            0
        );

        // Missing calendar year fails closed instead of guessing weekends.
        assert_eq!(
            next_business_day(&cal, d("2027-01-01")?),
            Err(CalendarError::MissingCalendarYear(2027))
        );
        Ok(())
    }
}
