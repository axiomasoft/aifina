//! Present value, interest allocation and straight-line right-of-use consumption.
use super::{
    DiscountMethod, LeaseBalances, LeaseMode, LeasePeriod, LeaseTerms, PaymentTiming,
    fixed_discount_math::{SCALE, annual, daily_factors, mul_div_i128, xirr},
};
use crate::model::AssetError;
use aifina_core::{CurrencyCode, Money, MoneyError, RoundingMode, div_rounded};

fn money(value: i128, currency: CurrencyCode) -> Result<Money, AssetError> {
    Ok(Money::new(
        i64::try_from(value).map_err(|_| MoneyError::Overflow)?,
        currency,
    )?)
}

/// Immutable result of measuring the contractual cash flows.
#[derive(Clone, Debug)]
pub struct LeaseSchedule {
    /// Annual rate in units of 10^-18, including the solved implicit yield.
    pub annual_yield: i128,
    /// Reconciled monthly service intervals.
    pub periods: Vec<LeasePeriod>,
}

/// Measure net-of-VAT rent at commencement.
pub fn measure(terms: &LeaseTerms) -> Result<LeaseSchedule, AssetError> {
    let first = terms
        .installments
        .first()
        .ok_or(AssetError::Invalid("empty payment stream"))?;
    let currency = first.net.currency;
    let zero = Money::zero(currency);
    let mut nominal = zero;
    let mut from = terms.start;
    let mut flows = Vec::with_capacity(terms.installments.len());
    for payment in &terms.installments {
        if payment.until <= from || payment.net.minor < 0 || payment.vat.minor < 0 {
            return Err(AssetError::Invalid("invalid payment or interval"));
        }
        // Validate the gross invoice including currency before any policy shortcut.
        zero.checked_add(payment.net)?.checked_add(payment.vat)?;
        nominal = nominal.checked_add(payment.net)?;
        let days = from.inner().duration_until(payment.until.inner()).as_secs() / 86_400;
        flows.push((i128::from(days), payment.net.minor));
        from = payment.until;
    }
    if nominal.minor == 0 {
        return Err(AssetError::Invalid("zero rent stream"));
    }
    let quoted = match terms.discount {
        DiscountMethod::MonthlyNominal(r) | DiscountMethod::DailyAct365(r) => annual(r)?,
        DiscountMethod::XirrExact(target) => {
            zero.checked_add(target)?;
            if target.minor <= 0 {
                return Err(AssetError::Invalid(
                    "positive implicit present value required",
                ));
            }
            if terms.mode == LeaseMode::Discounted {
                xirr(&flows, terms.timing, target.minor)?
            } else {
                0
            }
        }
    };
    let rate = if terms.mode == LeaseMode::Discounted {
        quoted
    } else {
        0
    };
    // Reuse the flow buffer after solving the yield. The reverse and forward
    // passes need each interval's discount factor in place of its day count.
    let mut discounted = flows;
    // Express nominal growth as (12 * den + num) / (12 * den) throughout.
    // Truncating a repeating rate here can move integral PVs or half-minor ties.
    let unit = match terms.discount {
        DiscountMethod::MonthlyNominal(r) => 12 * i128::from(r.den()),
        _ => SCALE,
    };
    let daily = daily_factors(rate);
    for (days, _) in &mut discounted {
        *days = match terms.discount {
            DiscountMethod::MonthlyNominal(r) if terms.mode == LeaseMode::Discounted => {
                unit + i128::from(r.num())
            }
            DiscountMethod::MonthlyNominal(_) => unit,
            _ => daily(*days)?,
        };
    }
    let mut pv = 0_i128;
    for &(factor, net) in discounted.iter().rev() {
        let cash = i128::from(net) * SCALE;
        pv = match terms.timing {
            PaymentTiming::Advance => cash + mul_div_i128(pv, unit, factor)?,
            PaymentTiming::Arrears => mul_div_i128(pv + cash, unit, factor)?,
        };
    }
    let initial = match (terms.mode, terms.discount) {
        (LeaseMode::ShortOrLowValue, _) => zero,
        (LeaseMode::Discounted, DiscountMethod::XirrExact(target)) => target,
        // Whole-unit rounding must not manufacture interest at a zero yield.
        _ if pv == i128::from(nominal.minor) * SCALE => nominal,
        _ => {
            let due_now = if terms.timing == PaymentTiming::Advance {
                first.net.minor
            } else {
                0
            };
            let rounded = div_rounded(pv, SCALE, terms.rounding)?;
            money(
                rounded.clamp(i128::from(due_now), i128::from(nominal.minor)),
                currency,
            )?
        }
    };
    let mut periods = Vec::with_capacity(discounted.len());
    let mut opening = LeaseBalances {
        liability: initial,
        rou: initial,
    };
    let mut remaining = nominal;
    from = terms.start;
    for (i, (&payment, (factor, _))) in terms.installments.iter().zip(discounted).enumerate() {
        remaining = remaining.checked_sub(payment.net)?;
        let (principal, interest) = if terms.mode == LeaseMode::ShortOrLowValue {
            (zero, zero)
        } else if remaining.minor == 0 {
            // Assign the entire balance on the last cash flow, including
            // any rounding residue. Trailing rent-free intervals stay at zero.
            let principal = opening.liability;
            (principal, payment.net.checked_sub(principal)?)
        } else {
            let advance = terms.timing == PaymentTiming::Advance;
            let base = if advance {
                opening.liability.checked_sub(payment.net)?
            } else {
                opening.liability
            };
            let estimated = div_rounded(
                mul_div_i128(i128::from(base.minor), factor - unit, 1)?,
                unit,
                terms.rounding,
            )?;
            // Carry minor-unit rounding until the final interest-bearing interval.
            // A payment in advance must already be fully covered at its due date.
            let minimum = if advance {
                terms.installments.get(i + 1).map_or(0, |p| p.net.minor)
            } else {
                0
            };
            let net_open = i128::from(opening.liability.minor) - i128::from(payment.net.minor);
            let closing =
                (net_open + estimated).clamp(i128::from(minimum), i128::from(remaining.minor));
            let principal = opening.liability.checked_sub(money(closing, currency)?)?;
            (principal, payment.net.checked_sub(principal)?)
        };
        let closing = LeaseBalances {
            liability: opening.liability.checked_sub(principal)?,
            rou: zero,
        };
        periods.push(LeasePeriod {
            from,
            payment,
            opening,
            interest,
            principal,
            depreciation: zero,
            closing,
        });
        opening = closing;
        from = payment.until;
    }
    depreciate(&mut periods, initial, terms.rounding)?;
    Ok(LeaseSchedule {
        annual_yield: rate,
        periods,
    })
}

pub(super) fn depreciate(
    periods: &mut [LeasePeriod],
    basis: Money,
    mode: RoundingMode,
) -> Result<(), AssetError> {
    let count = periods.len();
    let mut opening = basis;
    for (index, row) in periods.iter_mut().enumerate() {
        let remaining = count - index;
        let carrying = i128::from(opening.minor);
        let charge = if remaining == 1 {
            carrying
        } else {
            div_rounded(carrying, remaining as i128, mode)?.min(carrying)
        };
        row.opening.rou = opening;
        row.depreciation = money(charge, basis.currency)?;
        row.closing.rou = opening.checked_sub(row.depreciation)?;
        opening = row.closing.rou;
    }
    Ok(())
}
