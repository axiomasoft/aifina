//! Fixed-point factors and dated implicit yields. Internal series terms truncate at 18 places.
#![forbid(unsafe_code)]

use super::PaymentTiming;
use crate::model::AssetError;
use aifina_core::{MoneyError, RationalRate};

/// One unit of a rate or factor.
pub const SCALE: i128 = 1_000_000_000_000_000_000;
type Result<T> = std::result::Result<T, AssetError>;

/// Exact signed product divided by a positive denominator, truncated toward zero.
/// The slow path forms two 128-bit words, then performs binary long division.
pub fn mul_div_i128(a: i128, b: i128, den: i128) -> Result<i128> {
    if den <= 0 {
        return Err(AssetError::Invalid("positive divisor required"));
    }
    if let Some(product) = a.checked_mul(b) {
        return Ok(product / den);
    }
    let negative = (a < 0) != (b < 0);
    let [low, high] = wide_product(a.unsigned_abs(), b.unsigned_abs());
    let divisor = den.unsigned_abs();
    if high >= divisor {
        return Err(MoneyError::Overflow.into());
    }
    let mut remainder = high;
    let mut quotient = 0_u128;
    for bit in (0..128).rev() {
        remainder = (remainder << 1) | ((low >> bit) & 1);
        if remainder >= divisor {
            remainder -= divisor;
            quotient |= 1 << bit;
        }
    }
    if negative && quotient == i128::MIN.unsigned_abs() {
        return Ok(i128::MIN);
    }
    let value = i128::try_from(quotient).map_err(|_| MoneyError::Overflow)?;
    Ok(if negative { -value } else { value })
}

fn wide_product(a: u128, b: u128) -> [u128; 2] {
    const MASK: u128 = u64::MAX as u128;
    let (a0, a1) = (a & MASK, a >> 64);
    let (b0, b1) = (b & MASK, b >> 64);
    let low = a0 * b0;
    let cross = a1 * b0 + (low >> 64);
    let middle = a0 * b1 + (cross & MASK);
    [
        (middle << 64) | (low & MASK),
        a1 * b1 + (cross >> 64) + (middle >> 64),
    ]
}

pub(super) fn annual(rate: RationalRate) -> Result<i128> {
    if rate.num() < 0 {
        return Err(AssetError::Invalid("negative annual yield"));
    }
    mul_div_i128(i128::from(rate.num()), SCALE, i128::from(rate.den()))
}

// ln(1+r) = k ln(2) + 2 atanh((x-1)/(x+1)), with 1 <= x < 2.
fn log_growth(rate: i128) -> Result<i128> {
    let mut x = SCALE.checked_add(rate).ok_or(MoneyError::Overflow)?;
    let mut log = 0;
    while x >= 2 * SCALE {
        x /= 2;
        log += 693_147_180_559_945_309;
    }
    let z = mul_div_i128(x - SCALE, SCALE, x + SCALE)?;
    let z2 = mul_div_i128(z, z, SCALE)?;
    let mut term = z;
    let mut odd = 1;
    while term / odd > 0 {
        log += 2 * (term / odd);
        term = mul_div_i128(term, z2, SCALE)?;
        odd += 2;
    }
    Ok(log)
}

/// ACT/365 factor (1 + annual yield) raised to actual_days / 365.
pub(super) fn daily_factors(rate: i128) -> impl Fn(i128) -> Result<i128> {
    let log = std::cell::LazyCell::new(move || log_growth(rate));
    move |days| {
        if days == 365 {
            return SCALE.checked_add(rate).ok_or(MoneyError::Overflow.into());
        }
        exp_fixed(mul_div_i128(log.clone()?, days, 365)?)
    }
}

fn exp_fixed(mut x: i128) -> Result<i128> {
    let mut squares = 0;
    while x > SCALE / 2 {
        x /= 2;
        squares += 1;
    }
    let (mut sum, mut term) = (SCALE, SCALE);
    for n in 1.. {
        term = mul_div_i128(term, x, SCALE * n)?;
        if term == 0 {
            break;
        }
        sum += term;
    }
    for _ in 0..squares {
        sum = mul_div_i128(sum, sum, SCALE)?;
    }
    Ok(sum)
}

// Present value and magnitude of its first derivative at a candidate yield.
// Discount forward one interval at a time to avoid large long-dated powers.
fn pv_slope(flows: &[(i128, i64)], timing: PaymentTiming, rate: i128) -> Result<(i128, i128)> {
    let (mut discount, mut elapsed, mut pv, mut slope) = (SCALE, 0, 0_i128, 0_i128);
    let factor = daily_factors(rate);
    for &(days, net) in flows {
        let next = mul_div_i128(discount, SCALE, factor(days)?)?;
        let (weight, age) = match timing {
            PaymentTiming::Advance => (discount, elapsed),
            PaymentTiming::Arrears => (next, elapsed + days),
        };
        let cash = weight
            .checked_mul(i128::from(net))
            .ok_or(MoneyError::Overflow)?;
        pv = pv.checked_add(cash).ok_or(MoneyError::Overflow)?;
        slope = slope
            .checked_add(mul_div_i128(cash, age, 365)?)
            .ok_or(MoneyError::Overflow)?;
        elapsed += days;
        discount = next;
    }
    Ok((pv, mul_div_i128(slope, SCALE, SCALE + rate)?))
}

/// Solve the unique nonnegative yield for positive net receipts. A bracket
/// safeguards Newton steps when the derivative vanishes or the step overshoots.
pub(super) fn xirr(
    flows: &[(i128, i64)],
    timing: PaymentTiming,
    target_minor: i64,
) -> Result<i128> {
    let target = i128::from(target_minor) * SCALE;
    let immediate = if timing == PaymentTiming::Advance {
        flows[0].1
    } else {
        0
    };
    if target_minor <= immediate || target > pv_slope(flows, timing, 0)?.0 {
        return Err(AssetError::Invalid("no unique nonnegative implicit yield"));
    }
    let (mut lo, mut hi) = (0, SCALE);
    while pv_slope(flows, timing, hi)?.0 > target {
        hi = hi.checked_mul(2).ok_or(MoneyError::Overflow)?;
    }
    let mut rate = lo;
    for _ in 0..256 {
        let (pv, slope) = pv_slope(flows, timing, rate)?;
        let gap = pv - target;
        if gap == 0 || hi - lo <= 1 {
            return Ok(rate);
        }
        if gap > 0 {
            lo = rate;
        } else {
            hi = rate;
        }
        let newton = if slope > 0 {
            mul_div_i128(gap, SCALE, slope)
                .ok()
                .and_then(|step| rate.checked_add(step))
        } else {
            None
        };
        rate = newton
            .filter(|&r| lo < r && r < hi)
            .unwrap_or(lo + (hi - lo) / 2);
    }
    Err(AssetError::Invalid("implicit yield did not converge"))
}
