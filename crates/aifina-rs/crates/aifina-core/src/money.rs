//! Zero-float monetary, quantity, rational tax rate, and calendar date primitives (`v2/01 §5`).

use std::fmt;
use std::str::FromStr;

use jiff::civil::Date;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

/// GL invariant ceiling: `|minor| <= 999_999_999_999_999` (`10^15 - 1`, exact IEEE-754 Excel safe).
pub const MAX_GL_MINOR: i64 = 999_999_999_999_999;

/// Errors returned by monetary, rate, quantity, or date operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MoneyError {
    /// Currency code is not a 3-character uppercase ASCII ISO 4217 code.
    #[error("invalid ISO 4217 currency code `{0}`")]
    InvalidCurrency(String),

    /// Minor units exceed the GL invariant ceiling `±999_999_999_999_999`.
    #[error("monetary minor units {0} exceed GL invariant ceiling ±{MAX_GL_MINOR}")]
    AmountOutOfRange(i64),

    /// Wire decimal string for money/quantity failed canonical grammar check.
    #[error("invalid canonical integer string `{0}`")]
    InvalidIntegerString(String),

    /// Currency mismatch on binary money operation.
    #[error("currency mismatch: `{left}` != `{right}`")]
    CurrencyMismatch {
        /// Left operand currency.
        left: CurrencyCode,
        /// Right operand currency.
        right: CurrencyCode,
    },

    /// Integer overflow during checked arithmetic.
    #[error("integer overflow in monetary arithmetic")]
    Overflow,

    /// Rational rate denominator must be strictly positive (`den > 0`).
    #[error("rational rate denominator must be > 0, got {0}")]
    NonPositiveDenominator(i64),

    /// Invalid ISO 8601 `YYYY-MM-DD` business date or inverted date range.
    #[error("invalid business date or range: {0}")]
    InvalidDate(String),
}

/// 3-character uppercase ASCII ISO 4217 currency code (e.g. `RUB`, `KZT`, `AED`, `USD`, `EUR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CurrencyCode([u8; 3]);

impl CurrencyCode {
    /// Russian Ruble (`RUB`).
    pub const RUB: Self = Self(*b"RUB");
    /// US Dollar (`USD`).
    pub const USD: Self = Self(*b"USD");
    /// Euro (`EUR`).
    pub const EUR: Self = Self(*b"EUR");
    /// Kazakhstani Tenge (`KZT`).
    pub const KZT: Self = Self(*b"KZT");
    /// UAE Dirham (`AED`).
    pub const AED: Self = Self(*b"AED");
    /// Chinese Yuan (`CNY`).
    pub const CNY: Self = Self(*b"CNY");

    /// Parses a 3-letter uppercase ASCII ISO 4217 code.
    pub fn parse(raw: &str) -> Result<Self, MoneyError> {
        let bytes = raw.as_bytes();
        if bytes.len() != 3 || !bytes.iter().all(u8::is_ascii_uppercase) {
            return Err(MoneyError::InvalidCurrency(raw.to_owned()));
        }
        Ok(Self([bytes[0], bytes[1], bytes[2]]))
    }

    /// Returns the 3-character ASCII string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or("XXX")
    }
}

impl fmt::Display for CurrencyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CurrencyCode {
    type Err = MoneyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for CurrencyCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CurrencyCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(de::Error::custom)
    }
}

fn validate_canonical_int_string(s: &str) -> Result<(), MoneyError> {
    if s.is_empty() {
        return Err(MoneyError::InvalidIntegerString(s.to_owned()));
    }
    let bytes = s.as_bytes();
    let digits = if bytes[0] == b'-' {
        if bytes.len() == 1 || bytes[1] == b'0' {
            return Err(MoneyError::InvalidIntegerString(s.to_owned()));
        }
        &bytes[1..]
    } else {
        if bytes.len() > 1 && bytes[0] == b'0' {
            return Err(MoneyError::InvalidIntegerString(s.to_owned()));
        }
        bytes
    };
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err(MoneyError::InvalidIntegerString(s.to_owned()));
    }
    Ok(())
}

/// Exact monetary value in ISO 4217 minor units (`i64`) with canonical wire format
/// `{"currency":"RUB","minor":"1250050"}` (strictly decimal string on wire, zero floats).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Money {
    /// Signed ISO 4217 minor units (`|minor| <= 999_999_999_999_999`).
    pub minor: i64,
    /// 3-character uppercase ISO 4217 currency code.
    pub currency: CurrencyCode,
}

impl Money {
    /// Creates a validated [`Money`] enforcing the GL invariant ceiling.
    pub fn new(minor: i64, currency: CurrencyCode) -> Result<Self, MoneyError> {
        if !(-MAX_GL_MINOR..=MAX_GL_MINOR).contains(&minor) {
            return Err(MoneyError::AmountOutOfRange(minor));
        }
        Ok(Self { minor, currency })
    }

    /// Creates a zero amount in the given currency.
    #[must_use]
    pub const fn zero(currency: CurrencyCode) -> Self {
        Self { minor: 0, currency }
    }

    /// Checked same-currency addition enforcing the GL ceiling.
    pub fn checked_add(self, rhs: Self) -> Result<Self, MoneyError> {
        if self.currency != rhs.currency {
            return Err(MoneyError::CurrencyMismatch {
                left: self.currency,
                right: rhs.currency,
            });
        }
        let sum = self
            .minor
            .checked_add(rhs.minor)
            .ok_or(MoneyError::Overflow)?;
        Self::new(sum, self.currency)
    }

    /// Checked same-currency subtraction enforcing the GL ceiling.
    pub fn checked_sub(self, rhs: Self) -> Result<Self, MoneyError> {
        if self.currency != rhs.currency {
            return Err(MoneyError::CurrencyMismatch {
                left: self.currency,
                right: rhs.currency,
            });
        }
        let diff = self
            .minor
            .checked_sub(rhs.minor)
            .ok_or(MoneyError::Overflow)?;
        Self::new(diff, self.currency)
    }
}

impl Serialize for Money {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut st = serializer.serialize_struct("Money", 2)?;
        // Emit fields in JCS order (`currency`, `minor`) with `minor` strictly as decimal string.
        st.serialize_field("currency", &self.currency)?;
        st.serialize_field("minor", &self.minor.to_string())?;
        st.end()
    }
}

impl<'de> Deserialize<'de> for Money {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct WireMoney {
            currency: CurrencyCode,
            minor: String,
        }

        let wire = WireMoney::deserialize(deserializer)?;
        validate_canonical_int_string(&wire.minor).map_err(de::Error::custom)?;
        let minor = wire
            .minor
            .parse::<i64>()
            .map_err(|_| de::Error::custom(format!("invalid i64 minor string `{}`", wire.minor)))?;
        Self::new(minor, wire.currency).map_err(de::Error::custom)
    }
}

/// Exact rational tax/calculation rate (`num / den`, strictly `den > 0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RationalRate {
    /// Numerator (e.g. `22` for 22/100 or 22/122).
    pub num: i64,
    /// Strictly positive denominator (`den > 0`).
    pub den: i64,
}

impl RationalRate {
    /// Creates a validated rational rate enforcing `den > 0`.
    pub fn new(num: i64, den: i64) -> Result<Self, MoneyError> {
        if den <= 0 {
            return Err(MoneyError::NonPositiveDenominator(den));
        }
        Ok(Self { num, den })
    }
}

/// Explicit rounding mode required by every tax and finance calculation (NO `Default` impl!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RoundingMode {
    /// Half away from zero (standard statutory tax rounding).
    HalfUp,
    /// Banker's rounding to nearest even.
    HalfEven,
    /// Round toward negative infinity.
    Floor,
    /// Round toward positive infinity.
    Ceil,
    /// Whole currency unit (100 minor units) half-away-from-zero rounding (e.g. full rubles).
    WholeUnitHalfUp,
}

/// Applies an exact [`RationalRate`] to signed minor units with an explicit [`RoundingMode`].
pub fn apply_rational_rate(
    minor: i64,
    rate: RationalRate,
    rounding: RoundingMode,
) -> Result<i64, MoneyError> {
    if rate.den <= 0 {
        return Err(MoneyError::NonPositiveDenominator(rate.den));
    }
    let numerator = i128::from(minor)
        .checked_mul(i128::from(rate.num))
        .ok_or(MoneyError::Overflow)?;
    let denominator = i128::from(rate.den);

    let rounded = match rounding {
        RoundingMode::WholeUnitHalfUp => {
            // Round to nearest multiple of 100 minor units (half away from zero).
            let unit_den = denominator.checked_mul(100).ok_or(MoneyError::Overflow)?;
            let units = div_round_half_up(numerator, unit_den)?;
            units.checked_mul(100).ok_or(MoneyError::Overflow)?
        }
        RoundingMode::HalfUp => div_round_half_up(numerator, denominator)?,
        RoundingMode::HalfEven => div_round_half_even(numerator, denominator)?,
        RoundingMode::Floor => {
            let q = numerator / denominator;
            let r = numerator % denominator;
            if r < 0 {
                q.checked_sub(1).ok_or(MoneyError::Overflow)?
            } else {
                q
            }
        }
        RoundingMode::Ceil => {
            let q = numerator / denominator;
            let r = numerator % denominator;
            if r > 0 {
                q.checked_add(1).ok_or(MoneyError::Overflow)?
            } else {
                q
            }
        }
    };

    i64::try_from(rounded).map_err(|_| MoneyError::Overflow)
}

fn div_round_half_up(num: i128, den: i128) -> Result<i128, MoneyError> {
    let q = num / den;
    let r = num % den;
    let twice_abs_r = r
        .unsigned_abs()
        .checked_mul(2)
        .ok_or(MoneyError::Overflow)?;
    let abs_den = den.unsigned_abs();
    if twice_abs_r >= abs_den {
        if num >= 0 {
            q.checked_add(1).ok_or(MoneyError::Overflow)
        } else {
            q.checked_sub(1).ok_or(MoneyError::Overflow)
        }
    } else {
        Ok(q)
    }
}

fn div_round_half_even(num: i128, den: i128) -> Result<i128, MoneyError> {
    let q = num / den;
    let r = num % den;
    let twice_abs_r = r
        .unsigned_abs()
        .checked_mul(2)
        .ok_or(MoneyError::Overflow)?;
    let abs_den = den.unsigned_abs();
    if twice_abs_r > abs_den || (twice_abs_r == abs_den && q % 2 != 0) {
        if num >= 0 {
            q.checked_add(1).ok_or(MoneyError::Overflow)
        } else {
            q.checked_sub(1).ok_or(MoneyError::Overflow)
        }
    } else {
        Ok(q)
    }
}

/// Primary document quantity scaled by `10^11` (`i128`), serialized strictly as a decimal string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QtyScaled11(pub i128);

impl QtyScaled11 {
    /// Scale factor `10^11`.
    pub const SCALE: i128 = 100_000_000_000;

    /// Returns the raw scaled integer.
    #[must_use]
    pub const fn raw(self) -> i128 {
        self.0
    }
}

impl Serialize for QtyScaled11 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for QtyScaled11 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        validate_canonical_int_string(&s).map_err(de::Error::custom)?;
        let val = s
            .parse::<i128>()
            .map_err(|_| de::Error::custom(format!("invalid i128 QtyScaled11 `{s}`")))?;
        Ok(Self(val))
    }
}

/// Warehouse/stock quantity scaled by `10^6` (`i64`), serialized strictly as a decimal string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QtyMicro(pub i64);

impl QtyMicro {
    /// Scale factor `10^6`.
    pub const SCALE: i64 = 1_000_000;

    /// Returns the raw scaled integer.
    #[must_use]
    pub const fn raw(self) -> i64 {
        self.0
    }
}

impl Serialize for QtyMicro {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for QtyMicro {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        validate_canonical_int_string(&s).map_err(de::Error::custom)?;
        let val = s
            .parse::<i64>()
            .map_err(|_| de::Error::custom(format!("invalid i64 QtyMicro `{s}`")))?;
        Ok(Self(val))
    }
}

/// Calendar accounting/business date (`YYYY-MM-DD`) backed by `jiff::civil::Date` (zero `chrono`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BusinessDate(Date);

impl BusinessDate {
    /// Constructs a validated calendar date from year, month (`1..=12`), day (`1..=31`).
    pub fn new(year: i16, month: i8, day: i8) -> Result<Self, MoneyError> {
        Date::new(year, month, day)
            .map(Self)
            .map_err(|e| MoneyError::InvalidDate(e.to_string()))
    }

    /// Parses strict ISO `YYYY-MM-DD`.
    pub fn parse(raw: &str) -> Result<Self, MoneyError> {
        if raw.len() != 10 {
            return Err(MoneyError::InvalidDate(format!(
                "expected YYYY-MM-DD, got `{raw}`"
            )));
        }
        Date::from_str(raw)
            .map(Self)
            .map_err(|e| MoneyError::InvalidDate(e.to_string()))
    }

    /// Returns the underlying `jiff::civil::Date`.
    #[must_use]
    pub const fn inner(self) -> Date {
        self.0
    }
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
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for BusinessDate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(de::Error::custom)
    }
}

/// Inclusive calendar date interval `[start, end]` where `start <= end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateRange {
    /// Inclusive start date.
    pub start: BusinessDate,
    /// Inclusive end date.
    pub end: BusinessDate,
}

impl DateRange {
    /// Creates a validated inclusive date range enforcing `start <= end`.
    pub fn new(start: BusinessDate, end: BusinessDate) -> Result<Self, MoneyError> {
        if start > end {
            return Err(MoneyError::InvalidDate(format!(
                "date range start {start} is after end {end}"
            )));
        }
        Ok(Self { start, end })
    }
}
