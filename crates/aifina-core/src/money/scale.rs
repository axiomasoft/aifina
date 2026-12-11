//! ISO 4217 [`CurrencyScale`] and explicit [`RoundingPolicy`] (no `Default` impl).

use serde::{Deserialize, Serialize};

use super::{CurrencyCode, MoneyError, RoundingMode};

/// ISO 4217 minor-unit decimal scale for a currency (0, 2, or 3 decimal places).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CurrencyScale {
    /// Zero decimal places (`10^0 = 1`, e.g. `JPY`, `KRW`, `VND`).
    Zero = 0,
    /// Two decimal places (`10^2 = 100`, e.g. `RUB`, `USD`, `EUR`, `AED`, `KZT`, `BYN`, `CNY`).
    Two = 2,
    /// Three decimal places (`10^3 = 1_000`, e.g. `BHD`, `KWD`, `OMR`, `JOD`, `TND`, `IQD`, `LYD`).
    Three = 3,
}

impl CurrencyScale {
    /// Parses a raw decimal count (`0`, `2`, or `3`) into a [`CurrencyScale`].
    pub const fn from_decimals(decimals: u8) -> Result<Self, MoneyError> {
        match decimals {
            0 => Ok(Self::Zero),
            2 => Ok(Self::Two),
            3 => Ok(Self::Three),
            other => Err(MoneyError::InvalidCurrencyScale(other)),
        }
    }

    /// Resolves the ISO 4217 minor-unit scale for a [`CurrencyCode`].
    #[must_use]
    pub const fn for_currency(currency: CurrencyCode) -> Self {
        match currency.as_bytes() {
            b"BIF" | b"CLP" | b"DJF" | b"GNF" | b"ISK" | b"JPY" | b"KMF" | b"KRW" | b"PYG"
            | b"RWF" | b"UGX" | b"VND" | b"VUV" | b"XAF" | b"XOF" | b"XPF" => Self::Zero,
            b"BHD" | b"IQD" | b"JOD" | b"KWD" | b"LYD" | b"OMR" | b"TND" => Self::Three,
            _ => Self::Two,
        }
    }

    /// Number of decimal places (`0`, `2`, or `3`).
    #[must_use]
    pub const fn decimals(self) -> u8 {
        self as u8
    }

    /// Number of minor units in one major currency unit (`1`, `100`, or `1_000`).
    #[must_use]
    pub const fn minor_units_per_major(self) -> i128 {
        match self {
            Self::Zero => 1,
            Self::Two => 100,
            Self::Three => 1_000,
        }
    }

    /// Number of minor units in one major currency unit as `i64`.
    #[must_use]
    pub const fn minor_units_per_major_i64(self) -> i64 {
        match self {
            Self::Zero => 1,
            Self::Two => 100,
            Self::Three => 1_000,
        }
    }
}

/// Explicit rounding policy required by FX and monetary quantization operations (NO `Default` impl).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundingPolicy {
    /// Explicit rounding mode (`HalfUp`, `HalfEven`, `Floor`, `Ceil`, or `WholeUnitHalfUp`).
    pub mode: RoundingMode,
    /// Target ISO 4217 minor-unit scale.
    pub target_scale: CurrencyScale,
}

impl RoundingPolicy {
    /// Constructs an explicit rounding policy.
    #[must_use]
    pub const fn new(mode: RoundingMode, target_scale: CurrencyScale) -> Self {
        Self { mode, target_scale }
    }

    /// Constructs an explicit rounding policy targeting the ISO 4217 scale of `currency`.
    #[must_use]
    pub const fn for_currency(mode: RoundingMode, currency: CurrencyCode) -> Self {
        Self {
            mode,
            target_scale: CurrencyScale::for_currency(currency),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn currency_scales_cover_zero_two_and_three_decimal_currencies() -> Result<(), MoneyError> {
        assert_eq!(CurrencyCode::JPY.scale(), CurrencyScale::Zero);
        assert_eq!(CurrencyCode::KRW.scale(), CurrencyScale::Zero);
        assert_eq!(CurrencyScale::Zero.minor_units_per_major(), 1);

        for code in [
            CurrencyCode::RUB,
            CurrencyCode::USD,
            CurrencyCode::EUR,
            CurrencyCode::AED,
            CurrencyCode::KZT,
            CurrencyCode::BYN,
            CurrencyCode::CNY,
        ] {
            assert_eq!(code.scale(), CurrencyScale::Two);
        }
        assert_eq!(CurrencyScale::Two.minor_units_per_major(), 100);

        for code in [
            CurrencyCode::BHD,
            CurrencyCode::KWD,
            CurrencyCode::OMR,
            CurrencyCode::JOD,
            CurrencyCode::TND,
        ] {
            assert_eq!(code.scale(), CurrencyScale::Three);
        }
        assert_eq!(CurrencyScale::Three.minor_units_per_major(), 1_000);

        assert_eq!(CurrencyScale::from_decimals(0)?, CurrencyScale::Zero);
        assert_eq!(CurrencyScale::from_decimals(2)?, CurrencyScale::Two);
        assert_eq!(CurrencyScale::from_decimals(3)?, CurrencyScale::Three);
        assert_eq!(
            CurrencyScale::from_decimals(4),
            Err(MoneyError::InvalidCurrencyScale(4))
        );
        Ok(())
    }
}
