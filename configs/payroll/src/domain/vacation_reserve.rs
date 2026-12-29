use super::{average_earnings::*, invalid};
use aifina_core::{Money, RationalRate, RoundingMode};
use aifina_sdk::aifina_sdk_accounting::domain::month_close::inputs::VacationReserveInput;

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
    /// Insurance and injury on a new amount at the current cumulative base.
    pub fn contributions(&self, gross: Money, mode: RoundingMode) -> Result<(i64, i64)> {
        let c = gross.currency;
        let value = minor(gross, c)?;
        let charge = |v, r: RationalRate| scale(v, r.num(), r.den(), mode);
        let base = minor(self.ytd, c)?;
        let mut left = value;
        let mut last = 0;
        let mut insurance = 0;
        for (end, rate) in &self.bands {
            let end = minor(*end, c)?;
            require(end > last, "unordered contribution tiers")?;
            let slice = left.min((end - last.max(base)).max(0));
            insurance = sum(insurance, charge(slice, *rate)?)?;
            left -= slice;
            last = end;
        }
        Ok((
            sum(insurance, charge(left, self.rates.0)?)?,
            charge(value, self.rates.1)?,
        ))
    }

    /// Value the remaining entitlement after this posting consumed the available reserve.
    pub fn targets(&self, daily: Money, mode: RoundingMode) -> Result<VacationReserveInput<Money>> {
        let c = daily.currency;
        let value = scale(daily.minor, self.remaining_milli, 1000, mode)?;
        let (insurance, injury) =
            self.contributions(Money::new(value, c).map_err(invalid)?, mode)?;
        let book = sum(sum(value, insurance)?, injury)?;
        let money = |v| Money::new(v, c).map_err(invalid);
        let current = minor(self.current.1, c)?;
        minor(self.current.0, c)?;
        let tax = match self.tax {
            Some((pay, rate, limit)) => sum(
                current,
                scale(minor(pay, c)?, rate.num(), rate.den(), mode)?.min(minor(limit, c)?),
            )?,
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
