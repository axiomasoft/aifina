use std::{fmt, str::FromStr};

use super::MoneyError;
use jiff::civil::Date;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Calendar accounting/business date (`YYYY-MM-DD`) backed by `jiff::civil::Date` (zero `chrono`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BusinessDate(Date);

impl BusinessDate {
    /// Constructs a validated calendar date from year, month (`1..=12`), day (`1..=31`).
    pub fn new(year: i16, month: i8, day: i8) -> Result<Self, MoneyError> {
        Date::new(year, month, day).map(Self).map_err(bad_date)
    }

    /// Parses strict ISO `YYYY-MM-DD`.
    pub fn parse(raw: &str) -> Result<Self, MoneyError> {
        if raw.len() != 10 {
            return Err(MoneyError::InvalidDate(format!(
                "expected YYYY-MM-DD, got `{raw}`"
            )));
        }
        Date::from_str(raw).map(Self).map_err(bad_date)
    }

    /// Returns the underlying `jiff::civil::Date`.
    #[must_use]
    pub const fn inner(self) -> Date {
        self.0
    }

    /// Shifts this calendar date by signed `days`.
    pub fn checked_add_days(self, days: i32) -> Result<Self, MoneyError> {
        let span = jiff::Span::new().days(days);
        self.0.checked_add(span).map(Self).map_err(bad_date)
    }
    /// Returns UTC midnight Unix epoch milliseconds for this calendar date.
    pub fn to_utc_midnight_ms(self) -> Result<i64, MoneyError> {
        let dt = self.0.at(0, 0, 0, 0);
        jiff::tz::Offset::UTC
            .to_timestamp(dt)
            .map(jiff::Timestamp::as_millisecond)
            .map_err(bad_date)
    }
    /// Converts UTC Unix epoch milliseconds to [`BusinessDate`].
    pub fn from_utc_ms(ms: i64) -> Result<Self, MoneyError> {
        let ts = jiff::Timestamp::from_millisecond(ms).map_err(bad_date)?;
        Ok(Self(jiff::tz::Offset::UTC.to_datetime(ts).date()))
    }
}
fn bad_date(e: jiff::Error) -> MoneyError {
    MoneyError::InvalidDate(e.to_string())
}

impl fmt::Display for BusinessDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl FromStr for BusinessDate {
    type Err = MoneyError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}
impl Serialize for BusinessDate {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for BusinessDate {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?).map_err(de::Error::custom)
    }
}

/// Inclusive calendar date interval `[start, end]` where `start <= end`.
///
/// Deserialization goes through [`DateRange::new`] so an inverted wire range is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "DateRangeWire")]
pub struct DateRange {
    start: BusinessDate,
    end: BusinessDate,
}

impl DateRange {
    /// Creates a validated inclusive date range enforcing `start <= end`.
    pub fn new(start: BusinessDate, end: BusinessDate) -> Result<Self, MoneyError> {
        if start > end {
            return Err(MoneyError::InvalidDate(format!(
                "start {start} > end {end}"
            )));
        }
        Ok(Self { start, end })
    }

    /// Inclusive start date.
    #[must_use]
    pub const fn start(&self) -> BusinessDate {
        self.start
    }

    /// Inclusive end date.
    #[must_use]
    pub const fn end(&self) -> BusinessDate {
        self.end
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DateRangeWire {
    start: BusinessDate,
    end: BusinessDate,
}

impl TryFrom<DateRangeWire> for DateRange {
    type Error = MoneyError;

    fn try_from(raw: DateRangeWire) -> Result<Self, Self::Error> {
        Self::new(raw.start, raw.end)
    }
}

/// IANA time zone of an organisation (`Europe/Moscow`, `Asia/Kamchatka`), used to turn local
/// statutory deadlines into UTC instants. Validated against the tz database on construction.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OrgTimeZone(String);

impl OrgTimeZone {
    /// Parses and validates an IANA zone name.
    pub fn parse(raw: &str) -> Result<Self, MoneyError> {
        jiff::tz::TimeZone::get(raw).map_err(|_| MoneyError::InvalidTimeZone(raw.to_owned()))?;
        Ok(Self(raw.to_owned()))
    }

    /// Returns the IANA zone name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns UTC epoch milliseconds of the last second (`23:59:59` local) of `date` in this zone.
    pub fn end_of_day_utc_ms(&self, date: BusinessDate) -> Result<i64, MoneyError> {
        let zoned = date
            .inner()
            .at(23, 59, 59, 0)
            .in_tz(&self.0)
            .map_err(bad_date)?;
        Ok(zoned.timestamp().as_millisecond())
    }
}

impl fmt::Display for OrgTimeZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl FromStr for OrgTimeZone {
    type Err = MoneyError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}
impl Serialize for OrgTimeZone {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for OrgTimeZone {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(d)?).map_err(de::Error::custom)
    }
}
