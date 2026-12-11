//! Rational tax amounts and signed repartition of a rounded total.
use aifina_core::{
    Money, MoneyError, RationalRate, RoundingMode, apply_rational_rate, div_rounded,
};

/// Apply one rule with a single rounding at the reporting currency's precision.
pub fn calculate(
    base: Money,
    rate: RationalRate,
    mode: RoundingMode,
    exponent: u8,
) -> Result<Money, MoneyError> {
    Money::new(base.minor, base.currency)?;
    RationalRate::new(rate.num(), rate.den())?;
    if exponent > 6 {
        return Err(MoneyError::Overflow);
    }
    let minor = if mode == RoundingMode::WholeUnitHalfUp {
        let scale = 10_i128.pow(u32::from(exponent));
        let units = div_rounded(
            i128::from(base.minor) * i128::from(rate.num()),
            i128::from(rate.den()) * scale,
            RoundingMode::HalfUp,
        )?;
        i64::try_from(units.checked_mul(scale).ok_or(MoneyError::Overflow)?)
            .map_err(|_| MoneyError::Overflow)?
    } else {
        apply_rational_rate(base.minor, rate, mode)?
    };
    Money::new(minor, base.currency)
}
