//! Zero-float monetary, quantity, rational tax rate, and calendar date primitives (`v2/01 §5`).

use std::fmt;
use std::str::FromStr;

mod calendar;
mod fx;
mod quantity;
mod rate;
mod scale;
mod wire;

pub use calendar::{BusinessDate, DateRange, OrgTimeZone};
pub use fx::{FX_RATE_MAX_SCALED, FX_RATE_SCALE, FxRate, convert_fx_i128, mul_ratio_i128};
pub use quantity::{QtyMicro, QtyScaled11};
pub use rate::{RationalRate, RoundingMode, apply_rational_rate, div_rounded};
pub use scale::{CurrencyScale, RoundingPolicy};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;
pub use wire::{WireMoney, decimal_i64};

/// Safe monetary invariant ceiling: `|minor| <= 999_999_999_999_999` (`10^15 - 1`, exact IEEE-754 safe).
pub const MAX_SAFE_MONEY_MINOR: i64 = 999_999_999_999_999;

/// Backward-compatible alias for [`MAX_SAFE_MONEY_MINOR`].
pub const MAX_GL_MINOR: i64 = MAX_SAFE_MONEY_MINOR;

/// Errors returned by monetary, rate, quantity, or date operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MoneyError {
    /// Currency code is not a 3-character uppercase ASCII ISO 4217 code.
    #[error("invalid ISO 4217 currency code `{0}`")]
    InvalidCurrency(String),
    /// Currency decimal scale is not a supported ISO 4217 scale (`0`, `2`, or `3`).
    #[error("unsupported ISO 4217 currency scale `{0}` (expected 0, 2, or 3)")]
    InvalidCurrencyScale(u8),
    /// Minor units exceed the safe monetary invariant ceiling `±999_999_999_999_999`.
    #[error("monetary minor units {0} exceed safe money ceiling ±{MAX_SAFE_MONEY_MINOR}")]
    AmountOutOfRange(i64),
    /// Wire decimal string for money/quantity failed canonical grammar check.
    #[error("invalid canonical integer string `{0}`")]
    InvalidIntegerString(String),
    /// Canonical fixed-scale FX rate string failed validation.
    #[error("invalid canonical FX rate string `{0}`")]
    InvalidFxRate(String),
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
    /// Value is not a known IANA time zone name (e.g. `Europe/Moscow`).
    #[error("unknown IANA time zone `{0}`")]
    InvalidTimeZone(String),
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
    /// Belarusian Ruble (`BYN`).
    pub const BYN: Self = Self(*b"BYN");
    /// UAE Dirham (`AED`).
    pub const AED: Self = Self(*b"AED");
    /// Chinese Yuan (`CNY`).
    pub const CNY: Self = Self(*b"CNY");
    /// British Pound (`GBP`).
    pub const GBP: Self = Self(*b"GBP");
    /// Swiss Franc (`CHF`).
    pub const CHF: Self = Self(*b"CHF");
    /// Japanese Yen (`JPY`, 0 minor-unit decimals).
    pub const JPY: Self = Self(*b"JPY");
    /// South Korean Won (`KRW`, 0 minor-unit decimals).
    pub const KRW: Self = Self(*b"KRW");
    /// Bahraini Dinar (`BHD`, 3 minor-unit decimals).
    pub const BHD: Self = Self(*b"BHD");
    /// Kuwaiti Dinar (`KWD`, 3 minor-unit decimals).
    pub const KWD: Self = Self(*b"KWD");
    /// Omani Rial (`OMR`, 3 minor-unit decimals).
    pub const OMR: Self = Self(*b"OMR");
    /// Jordanian Dinar (`JOD`, 3 minor-unit decimals).
    pub const JOD: Self = Self(*b"JOD");
    /// Tunisian Dinar (`TND`, 3 minor-unit decimals).
    pub const TND: Self = Self(*b"TND");

    /// Parses a 3-letter uppercase ASCII ISO 4217 code.
    pub fn parse(raw: &str) -> Result<Self, MoneyError> {
        let bytes = raw.as_bytes();
        if bytes.len() != 3 || !bytes.iter().all(u8::is_ascii_uppercase) {
            return Err(MoneyError::InvalidCurrency(raw.to_owned()));
        }
        Ok(Self([bytes[0], bytes[1], bytes[2]]))
    }

    /// Returns the raw 3-byte ASCII representation.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 3] {
        &self.0
    }

    /// Returns the ISO 4217 minor-unit decimal scale for this currency.
    #[must_use]
    pub const fn scale(self) -> CurrencyScale {
        CurrencyScale::for_currency(self)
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
        Self::parse(&String::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

/// Accepts exactly `0` or `-?[1-9][0-9]*`, independently of the destination integer's range.
pub fn validate_canonical_int_string(s: &str) -> Result<(), MoneyError> {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "WireMoney", into = "WireMoney")]
pub struct Money {
    /// Signed ISO 4217 minor units (`|minor| <= 999_999_999_999_999`).
    pub minor: i64,
    /// 3-character uppercase ISO 4217 currency code.
    pub currency: CurrencyCode,
}

impl Money {
    /// Creates a validated [`Money`] enforcing the safe money invariant ceiling.
    pub fn new(minor: i64, currency: CurrencyCode) -> Result<Self, MoneyError> {
        if !(-MAX_SAFE_MONEY_MINOR..=MAX_SAFE_MONEY_MINOR).contains(&minor) {
            return Err(MoneyError::AmountOutOfRange(minor));
        }
        Ok(Self { minor, currency })
    }
    /// Creates a zero amount in the given currency.
    #[must_use]
    pub const fn zero(currency: CurrencyCode) -> Self {
        Self { minor: 0, currency }
    }
    /// Checked same-currency addition enforcing the safe money ceiling.
    pub fn checked_add(self, rhs: Self) -> Result<Self, MoneyError> {
        if self.currency != rhs.currency {
            return Err(MoneyError::CurrencyMismatch {
                left: self.currency,
                right: rhs.currency,
            });
        }
        Self::new(
            self.minor
                .checked_add(rhs.minor)
                .ok_or(MoneyError::Overflow)?,
            self.currency,
        )
    }
    /// Checked same-currency subtraction enforcing the safe money ceiling.
    pub fn checked_sub(self, rhs: Self) -> Result<Self, MoneyError> {
        if self.currency != rhs.currency {
            return Err(MoneyError::CurrencyMismatch {
                left: self.currency,
                right: rhs.currency,
            });
        }
        Self::new(
            self.minor
                .checked_sub(rhs.minor)
                .ok_or(MoneyError::Overflow)?,
            self.currency,
        )
    }
    /// Converts this amount into `target_currency` using `rate` (`target major / source major`)
    /// and an explicit [`RoundingMode`], enforcing [`MAX_SAFE_MONEY_MINOR`] on the result.
    pub fn convert_fx(
        self,
        target_currency: CurrencyCode,
        rate: FxRate,
        mode: RoundingMode,
    ) -> Result<Self, MoneyError> {
        let policy = RoundingPolicy::for_currency(mode, target_currency);
        let converted =
            convert_fx_i128(i128::from(self.minor), self.currency.scale(), rate, policy)?;
        let minor = i64::try_from(converted).map_err(|_| MoneyError::Overflow)?;
        Self::new(minor, target_currency)
    }
}
