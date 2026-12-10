use super::{average_earnings::*, invalid};
use aifina_core::{Money, RationalRate, RoundingMode};
use aifina_ledger::domain::month_close::inputs::VacationReserveInput;

/// Month-close inputs after reserve consumption, in one ledger currency.
pub struct ReserveBasis {
    /// Remaining leave entitlement in thousandths of a day.
    pub remaining_milli: i64,
    /// Contribution base before this provision.
    pub ytd: Money,
    /// Ascending cumulative tier ends and rates, including applicable SME slices.
    pub bands: Vec<(Money, RationalRate)>,
    /// Rate above the final tier and independent injury rate.
    pub rates: (RationalRate, RationalRate),
    /// Tax-method payroll including contributions, percentage, and remaining annual limit.
    pub tax: Option<(Money, RationalRate, Money)>,
    /// Current book and tax balances after use.
    pub current: (Money, Money),
}
impl ReserveBasis {
    pub(crate) fn targets(
        &self,
        daily: Money,
        mode: RoundingMode,
    ) -> Result<VacationReserveInput<Money>> {
        let c = daily.currency;
        let value = scale(daily.minor, self.remaining_milli, 1000, mode)?;
        let charge = |v, r: RationalRate| scale(v, r.num(), r.den(), mode);
        let base = minor(self.ytd, c)?;
        let mut left = value;
        let mut last = 0;
        let mut book = sum(value, charge(value, self.rates.1)?)?;
        for (end, rate) in &self.bands {
            let end = minor(*end, c)?;
            require(end > last, "unordered contribution tiers")?;
            let slice = left.min((end - last.max(base)).max(0));
            book = sum(book, charge(slice, *rate)?)?;
            left -= slice;
            last = end;
        }
        book = sum(book, charge(left, self.rates.0)?)?;
        let money = |v| Money::new(v, c).map_err(invalid);
        let current = minor(self.current.1, c)?;
        minor(self.current.0, c)?;
        let tax = match self.tax {
            Some((pay, rate, limit)) => {
                sum(current, charge(minor(pay, c)?, rate)?.min(minor(limit, c)?))?
            }
            None => 0,
        };
        Ok(VacationReserveInput {
            target_bu_minor: money(book)?,
            target_nu_minor: money(tax)?,
            current_bu_minor: self.current.0,
            current_nu_minor: self.current.1,
        })
    }
}
