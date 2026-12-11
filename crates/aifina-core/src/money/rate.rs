use super::MoneyError;
use serde::{Deserialize, Serialize};

/// Exact rational tax/calculation rate (`num / den`, strictly `den > 0`).
///
/// Deserialization goes through [`RationalRate::new`]: callers compare rates by
/// cross-multiplication, which silently flips when a stored or wire `den` is not positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "RationalRateWire")]
pub struct RationalRate {
    num: i64,
    den: i64,
}

impl RationalRate {
    /// Creates a validated rational rate enforcing `den > 0`.
    pub fn new(num: i64, den: i64) -> Result<Self, MoneyError> {
        if den <= 0 {
            return Err(MoneyError::NonPositiveDenominator(den));
        }
        Ok(Self { num, den })
    }

    /// Numerator (e.g. `22` for 22/100 or 22/122).
    #[must_use]
    pub const fn num(&self) -> i64 {
        self.num
    }

    /// Strictly positive denominator (`den > 0`).
    #[must_use]
    pub const fn den(&self) -> i64 {
        self.den
    }
}

#[derive(Deserialize)]
struct RationalRateWire {
    num: i64,
    den: i64,
}

impl TryFrom<RationalRateWire> for RationalRate {
    type Error = MoneyError;

    fn try_from(raw: RationalRateWire) -> Result<Self, Self::Error> {
        Self::new(raw.num, raw.den)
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
    /// Whole currency unit half-away-from-zero rounding (e.g. statutory full major-unit rounding).
    WholeUnitHalfUp,
}

/// Divides signed `num` by strictly positive `den` (`den > 0`) using an explicit [`RoundingMode`].
pub fn div_rounded(num: i128, den: i128, rounding: RoundingMode) -> Result<i128, MoneyError> {
    if den <= 0 {
        return Err(MoneyError::NonPositiveDenominator(
            i64::try_from(den).unwrap_or(i64::MIN),
        ));
    }
    match rounding {
        RoundingMode::WholeUnitHalfUp => {
            let unit_den = den.checked_mul(100).ok_or(MoneyError::Overflow)?;
            div_round_half(num, unit_den, false)?
                .checked_mul(100)
                .ok_or(MoneyError::Overflow)
        }
        RoundingMode::HalfUp => div_round_half(num, den, false),
        RoundingMode::HalfEven => div_round_half(num, den, true),
        RoundingMode::Floor | RoundingMode::Ceil => {
            let (q, r) = (num / den, num % den);
            let adj = match rounding {
                RoundingMode::Floor if r < 0 => -1,
                RoundingMode::Ceil if r > 0 => 1,
                _ => 0,
            };
            q.checked_add(adj).ok_or(MoneyError::Overflow)
        }
    }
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
    let num = i128::from(minor)
        .checked_mul(i128::from(rate.num))
        .ok_or(MoneyError::Overflow)?;
    i64::try_from(div_rounded(num, i128::from(rate.den), rounding)?)
        .map_err(|_| MoneyError::Overflow)
}

pub(super) fn div_round_half(num: i128, den: i128, tie_to_even: bool) -> Result<i128, MoneyError> {
    let (q, r) = (num / den, num % den);
    let twice = r
        .unsigned_abs()
        .checked_mul(2)
        .ok_or(MoneyError::Overflow)?;
    let abs_den = den.unsigned_abs();
    let bump = if tie_to_even {
        twice > abs_den || (twice == abs_den && q % 2 != 0)
    } else {
        twice >= abs_den
    };
    let step = match (bump, num >= 0) {
        (false, _) => 0,
        (true, true) => 1,
        (true, false) => -1,
    };
    q.checked_add(step).ok_or(MoneyError::Overflow)
}
