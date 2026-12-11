//! Canonical string-serialized [`FxRate`] (`10^-10` fixed scale / `NUMERIC(20,10)`) and checked
//! `i128` intermediate math helpers (`mul_ratio_i128`, `convert_fx_i128`).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use super::rate::div_round_half;
use super::{CurrencyScale, MoneyError, RoundingMode, RoundingPolicy, div_rounded};

/// Fixed decimal scale factor for [`FxRate`] (`10^10`, matching SQL `NUMERIC(20, 10)`).
pub const FX_RATE_SCALE: i128 = 10_000_000_000;

/// Maximum representable scaled [`FxRate`] value (`10^20 - 1`, matching SQL `NUMERIC(20, 10)`).
pub const FX_RATE_MAX_SCALED: i128 = 99_999_999_999_999_999_999;

const FX_RATE_FRAC_DIGITS: usize = 10;
const FX_RATE_MAX_INT_DIGITS: usize = 10;

/// Strictly positive fixed-scale (`10^-10`) foreign exchange rate matching SQL `NUMERIC(20, 10)`.
///
/// Represents target major units per 1 source major unit. Always serialized and deserialized
/// as a canonical decimal string (never a JSON number or float).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FxRate {
    scaled_10: i128,
}

impl FxRate {
    /// Identity exchange rate (`1.0000000000`).
    pub const ONE: Self = Self {
        scaled_10: FX_RATE_SCALE,
    };

    /// Constructs a validated [`FxRate`] from a `10^-10`-scaled integer (`1..=FX_RATE_MAX_SCALED`).
    pub const fn from_scaled_10(scaled_10: i128) -> Result<Self, MoneyError> {
        if scaled_10 <= 0 || scaled_10 > FX_RATE_MAX_SCALED {
            return Err(MoneyError::Overflow);
        }
        Ok(Self { scaled_10 })
    }

    /// Returns the underlying `10^-10`-scaled integer value.
    #[must_use]
    pub const fn scaled_10(self) -> i128 {
        self.scaled_10
    }

    /// Parses a strictly positive canonical decimal string with up to 10 integer and 10 fractional
    /// digits (e.g. `"3.672500"`, `"0.003486"`, `"1"`). Rejects signs, whitespace, leading zeros,
    /// scientific notation, zero, and excess precision.
    pub fn parse(raw: &str) -> Result<Self, MoneyError> {
        let invalid = || MoneyError::InvalidFxRate(raw.to_owned());
        if raw.is_empty() {
            return Err(invalid());
        }
        let (int_str, frac_str) = match raw.split_once('.') {
            Some((i, f)) => {
                if f.is_empty() || f.len() > FX_RATE_FRAC_DIGITS || f.contains('.') {
                    return Err(invalid());
                }
                (i, Some(f))
            }
            None => (raw, None),
        };
        if int_str.is_empty()
            || int_str.len() > FX_RATE_MAX_INT_DIGITS
            || (int_str.len() > 1 && int_str.starts_with('0'))
            || !int_str.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        let int_val: i128 = int_str.parse().map_err(|_| invalid())?;
        let frac_scaled: i128 = if let Some(frac) = frac_str {
            if !frac.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            let frac_val: i128 = frac.parse().map_err(|_| invalid())?;
            let pad = FX_RATE_FRAC_DIGITS - frac.len();
            let pow = pow10_i128(pad).ok_or_else(invalid)?;
            frac_val.checked_mul(pow).ok_or_else(invalid)?
        } else {
            0
        };
        let scaled = int_val
            .checked_mul(FX_RATE_SCALE)
            .and_then(|v| v.checked_add(frac_scaled))
            .ok_or_else(invalid)?;
        if scaled <= 0 || scaled > FX_RATE_MAX_SCALED {
            return Err(invalid());
        }
        Ok(Self { scaled_10: scaled })
    }

    /// Formats the rate as a canonical `NUMERIC(20, 10)` decimal string with 10 fractional digits.
    #[must_use]
    pub fn to_canonical_string(self) -> String {
        let int_part = self.scaled_10 / FX_RATE_SCALE;
        let frac_part = self.scaled_10 % FX_RATE_SCALE;
        format!("{int_part}.{frac_part:010}")
    }

    /// Formats the rate without trailing fractional zeros (e.g. `"3.6725"` or `"1"`).
    #[must_use]
    pub fn to_trimmed_string(self) -> String {
        let full = self.to_canonical_string();
        let trimmed = full.trim_end_matches('0').trim_end_matches('.');
        trimmed.to_owned()
    }
}

impl fmt::Display for FxRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let int_part = self.scaled_10 / FX_RATE_SCALE;
        let frac_part = self.scaled_10 % FX_RATE_SCALE;
        write!(f, "{int_part}.{frac_part:010}")
    }
}

impl FromStr for FxRate {
    type Err = MoneyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for FxRate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_canonical_string())
    }
}

impl<'de> Deserialize<'de> for FxRate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(de::Error::custom)
    }
}

/// Checked `i128` intermediate multiplication by an exact rational ratio `num / den` (`den > 0`),
/// quantized with an explicit [`RoundingMode`]. Zero float arithmetic.
pub fn mul_ratio_i128(
    value: i128,
    num: i128,
    den: i128,
    rounding: RoundingMode,
) -> Result<i128, MoneyError> {
    if den <= 0 {
        return Err(MoneyError::NonPositiveDenominator(
            i64::try_from(den).unwrap_or(i64::MIN),
        ));
    }
    let product = value.checked_mul(num).ok_or(MoneyError::Overflow)?;
    div_rounded(product, den, rounding)
}

/// Checked `i128` foreign exchange conversion from `source_minor` (in `source_scale` minor units)
/// to target minor units using `rate` (`target major / source major`) and an explicit
/// [`RoundingPolicy`]. Handles cross-scale conversions (`0` / `2` / `3` decimals) with zero floats.
pub fn convert_fx_i128(
    source_minor: i128,
    source_scale: CurrencyScale,
    rate: FxRate,
    policy: RoundingPolicy,
) -> Result<i128, MoneyError> {
    let base_num = source_minor
        .checked_mul(rate.scaled_10())
        .ok_or(MoneyError::Overflow)?;
    let src_dec = source_scale.decimals();
    let dst_dec = policy.target_scale.decimals();

    let (num, den) = if dst_dec >= src_dec {
        let factor = pow10_i128(usize::from(dst_dec - src_dec)).ok_or(MoneyError::Overflow)?;
        (
            base_num.checked_mul(factor).ok_or(MoneyError::Overflow)?,
            FX_RATE_SCALE,
        )
    } else {
        let factor = pow10_i128(usize::from(src_dec - dst_dec)).ok_or(MoneyError::Overflow)?;
        (
            base_num,
            FX_RATE_SCALE
                .checked_mul(factor)
                .ok_or(MoneyError::Overflow)?,
        )
    };

    div_rounded_with_policy(num, den, policy)
}

fn div_rounded_with_policy(
    num: i128,
    den: i128,
    policy: RoundingPolicy,
) -> Result<i128, MoneyError> {
    match policy.mode {
        RoundingMode::WholeUnitHalfUp => {
            let major_unit = policy.target_scale.minor_units_per_major();
            let unit_den = den.checked_mul(major_unit).ok_or(MoneyError::Overflow)?;
            div_round_half(num, unit_den, false)?
                .checked_mul(major_unit)
                .ok_or(MoneyError::Overflow)
        }
        other => div_rounded(num, den, other),
    }
}

const fn pow10_i128(exp: usize) -> Option<i128> {
    match exp {
        0 => Some(1),
        1 => Some(10),
        2 => Some(100),
        3 => Some(1_000),
        4 => Some(10_000),
        5 => Some(100_000),
        6 => Some(1_000_000),
        7 => Some(10_000_000),
        8 => Some(100_000_000),
        9 => Some(1_000_000_000),
        10 => Some(10_000_000_000),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::money::{CurrencyCode, MAX_SAFE_MONEY_MINOR, Money};

    #[test]
    fn fx_rate_parses_serializes_canonically_and_rejects_invalid_wire() -> Result<(), MoneyError> {
        let cbuae = FxRate::parse("3.672500")?;
        assert_eq!(cbuae.scaled_10(), 36_725_000_000);
        assert_eq!(cbuae.to_canonical_string(), "3.6725000000");
        assert_eq!(cbuae.to_trimmed_string(), "3.6725");

        let tiny = FxRate::parse("0.003486")?;
        assert_eq!(tiny.scaled_10(), 34_860_000);
        assert_eq!(tiny.to_canonical_string(), "0.0034860000");

        let json =
            serde_json::to_string(&cbuae).map_err(|e| MoneyError::InvalidFxRate(e.to_string()))?;
        assert_eq!(json, r#""3.6725000000""#);
        let back: FxRate =
            serde_json::from_str(&json).map_err(|e| MoneyError::InvalidFxRate(e.to_string()))?;
        assert_eq!(back, cbuae);

        assert!(serde_json::from_str::<FxRate>("3.6725").is_err());

        for bad in [
            "",
            "0",
            "0.0000000000",
            "-3.6725",
            "+3.6725",
            "01.5",
            ".5",
            "1.",
            "1e2",
            "1.00000000001",
            "10000000000",
        ] {
            assert!(FxRate::parse(bad).is_err(), "must reject `{bad}`");
        }
        Ok(())
    }

    #[test]
    fn cross_scale_fx_conversions_are_exact_and_respect_rounding_policy() -> Result<(), MoneyError>
    {
        let usd_aed = FxRate::parse("3.672500")?;
        assert_eq!(
            convert_fx_i128(
                10_000,
                CurrencyScale::Two,
                usd_aed,
                RoundingPolicy::for_currency(RoundingMode::HalfUp, CurrencyCode::AED),
            )?,
            36_725
        );

        let usd_bhd = FxRate::parse("0.377000")?;
        assert_eq!(
            convert_fx_i128(
                10_000,
                CurrencyScale::Two,
                usd_bhd,
                RoundingPolicy::for_currency(RoundingMode::HalfUp, CurrencyCode::BHD),
            )?,
            37_700
        );

        let jpy_usd = FxRate::parse("0.006650")?;
        assert_eq!(
            convert_fx_i128(
                1_000,
                CurrencyScale::Zero,
                jpy_usd,
                RoundingPolicy::for_currency(RoundingMode::HalfUp, CurrencyCode::USD),
            )?,
            665
        );

        let bhd_jpy = FxRate::parse("400")?;
        assert_eq!(
            convert_fx_i128(
                10_000,
                CurrencyScale::Three,
                bhd_jpy,
                RoundingPolicy::for_currency(RoundingMode::HalfUp, CurrencyCode::JPY),
            )?,
            4_000
        );

        let half = FxRate::parse("0.5")?;
        let p_up = RoundingPolicy::new(RoundingMode::HalfUp, CurrencyScale::Two);
        let p_even = RoundingPolicy::new(RoundingMode::HalfEven, CurrencyScale::Two);
        assert_eq!(convert_fx_i128(1, CurrencyScale::Two, half, p_up)?, 1);
        assert_eq!(convert_fx_i128(1, CurrencyScale::Two, half, p_even)?, 0);

        let p_whole = RoundingPolicy::new(RoundingMode::WholeUnitHalfUp, CurrencyScale::Three);
        assert_eq!(
            convert_fx_i128(1_500, CurrencyScale::Three, FxRate::ONE, p_whole)?,
            2_000
        );

        let huge = Money::new(MAX_SAFE_MONEY_MINOR, CurrencyCode::USD)?;
        assert!(
            huge.convert_fx(CurrencyCode::AED, usd_aed, RoundingMode::HalfUp)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn mul_ratio_i128_handles_ties_negatives_and_overflow() -> Result<(), MoneyError> {
        assert_eq!(
            mul_ratio_i128(1_000_000, 22, 122, RoundingMode::HalfUp)?,
            180_328
        );
        assert_eq!(mul_ratio_i128(-5, 1, 2, RoundingMode::HalfUp)?, -3);
        assert_eq!(mul_ratio_i128(-5, 1, 2, RoundingMode::HalfEven)?, -2);
        assert_eq!(mul_ratio_i128(-5, 1, 2, RoundingMode::Floor)?, -3);
        assert_eq!(mul_ratio_i128(-5, 1, 2, RoundingMode::Ceil)?, -2);
        assert!(mul_ratio_i128(100, 1, 0, RoundingMode::HalfUp).is_err());
        assert_eq!(
            mul_ratio_i128(i128::MAX, 2, 1, RoundingMode::HalfUp),
            Err(MoneyError::Overflow)
        );
        Ok(())
    }
}
