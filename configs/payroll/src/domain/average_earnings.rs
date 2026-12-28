use super::displacement::{Attributes, attr};
use super::invalid;
use aifina_core::{
    BusinessDate, CurrencyCode, Money, ProblemDetails, RationalRate, RoundingMode, div_rounded,
};

pub(crate) type Result<T> = std::result::Result<T, ProblemDetails>;
pub(crate) fn require(ok: bool, detail: &str) -> Result<()> {
    ok.then_some(()).ok_or_else(|| invalid(detail))
}
pub(crate) fn number(row: &Attributes, key: &str) -> Result<i64> {
    let n: u32 = attr(row, key)?.parse().map_err(invalid)?;
    Ok(n.into())
}
pub(crate) fn scale(value: i64, num: i64, den: i64, mode: RoundingMode) -> Result<i64> {
    require(value >= 0 && num >= 0, "negative earnings factor")?;
    let product = i128::from(value) * i128::from(num);
    let rounded = div_rounded(product, i128::from(den), mode).map_err(invalid)?;
    i64::try_from(rounded).map_err(invalid)
}
pub(crate) fn sum(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b).ok_or_else(|| invalid("earnings overflow"))
}
pub(crate) fn minor(value: Money, c: CurrencyCode) -> Result<i64> {
    require(value.currency == c && value.minor >= 0, "invalid money")?;
    Money::new(value.minor, c).map(|v| v.minor).map_err(invalid)
}

/// Eligible payroll component allocated to its economic month.
#[derive(Clone)]
pub struct EarningsPart {
    /// Gross eligible amount and its statutory climate portion before indexation.
    pub amounts: (Money, Money),
    /// Mass salary increase for this component (one for unindexed payments).
    pub index: RationalRate,
    /// Bonus service period; annual awards apply only to the year preceding the event.
    pub bonus_period: Option<aifina_core::DateRange>,
    /// Eligible fraction of bonus period worked (one for fully earned payments).
    pub earned: RationalRate,
}
/// Calendar and register projection after excluding sickness and prior average pay.
#[derive(Clone)]
pub struct EarningsMonth {
    /// First day of the economic month.
    pub start: BusinessDate,
    /// Included calendar days and paid working units (days or hours).
    pub calendar_days: u8,
    /// Actual working days or hours underlying eligible earnings.
    pub working_units: u32,
    /// Includes only attributable monthly, quarterly and annual bonus shares.
    pub parts: Vec<EarningsPart>,
}
#[derive(Default)]
pub(crate) struct History {
    pub gross: i64,
    pub climate: i64,
    pub days_scaled: i64,
    pub work: i64,
}
pub(crate) fn history(
    months: &[EarningsMonth],
    date: BusinessDate,
    c: CurrencyCode,
    days: i64,
    mode: RoundingMode,
) -> Result<History> {
    require(months.len() == 12 && days > 0, "invalid history window")?;
    let month_no =
        |d: BusinessDate| i32::from(d.inner().year()) * 12 + i32::from(d.inner().month());
    let mut h = History::default();
    for (offset, m) in (0..12).zip(months) {
        let dim = i64::from(m.start.inner().days_in_month());
        require(
            m.start.inner().day() == 1
                && month_no(m.start) == month_no(date) - 12 + offset
                && i64::from(m.calendar_days) <= dim,
            "incomplete earnings calendar",
        )?;
        let counted = scale(days, i64::from(m.calendar_days), dim, mode)?;
        h.days_scaled = sum(h.days_scaled, counted)?;
        h.work = sum(h.work, i64::from(m.working_units))?;
        for p in &m.parts {
            require(
                p.earned.num() <= p.earned.den()
                    && p.index.num() > 0
                    && p.amounts.1.minor <= p.amounts.0.minor,
                "invalid component share",
            )?;
            if let Some(period) = p.bonus_period {
                let from = month_no(period.start());
                let to = month_no(period.end());
                let prior_january = 12 * (i32::from(date.inner().year()) - 1) + 1;
                let eligible = match to - from + 1 {
                    12 => from == prior_january,
                    1 | 3 => (from..=to).contains(&month_no(m.start)),
                    _ => return Err(invalid("unsupported bonus period")),
                };
                if !eligible {
                    continue;
                }
            }
            let apply = |v, rate: RationalRate| scale(v, rate.num(), rate.den(), mode);
            let indexed = |v| apply(apply(minor(v, c)?, p.index)?, p.earned);
            h.gross = sum(h.gross, indexed(p.amounts.0)?)?;
            h.climate = sum(h.climate, indexed(p.amounts.1)?)?;
        }
    }
    Ok(h)
}
