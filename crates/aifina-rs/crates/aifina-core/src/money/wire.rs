use serde::{Deserialize, Serialize};

use super::{CurrencyCode, Money, MoneyError};

/// Currency-tagged amount on JSON/JCS boundaries. Aggregated balances may span the full
/// signed i64 range. Convert to [`Money`] to enforce the per-ledger-amount ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireMoney {
    /// ISO 4217 currency.
    pub currency: CurrencyCode,
    /// Minor units serialized as a canonical signed decimal string.
    #[serde(with = "decimal_i64")]
    pub minor: i64,
}

impl WireMoney {
    /// Creates a wire amount from exact minor units.
    #[must_use]
    pub const fn new(minor: i64, currency: CurrencyCode) -> Self {
        Self { currency, minor }
    }

    /// Extracts the amount after checking its currency against the owning ledger.
    pub fn minor_in(self, currency: CurrencyCode) -> Result<i64, MoneyError> {
        if self.currency != currency {
            return Err(MoneyError::CurrencyMismatch {
                left: self.currency,
                right: currency,
            });
        }
        Ok(self.minor)
    }
}

impl From<Money> for WireMoney {
    fn from(value: Money) -> Self {
        Self::new(value.minor, value.currency)
    }
}

impl TryFrom<WireMoney> for Money {
    type Error = MoneyError;

    fn try_from(value: WireMoney) -> Result<Self, Self::Error> {
        Self::new(value.minor, value.currency)
    }
}

/// Serde format for exact signed 64-bit integers carried as canonical decimal strings.
pub mod decimal_i64 {
    use crate::money::validate_canonical_int_string;
    use serde::{Deserialize, Deserializer, Serializer, de};

    /// Write a signed integer as a decimal string.
    pub fn serialize<S: Serializer>(value: &i64, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(value)
    }

    /// Reject JSON numbers, leading zeros, negative zero and values outside the i64 range.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        let raw = String::deserialize(d)?;
        validate_canonical_int_string(&raw).map_err(de::Error::custom)?;
        raw.parse().map_err(de::Error::custom)
    }
}
