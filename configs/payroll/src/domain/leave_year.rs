use super::displacement::{Attributes, attr};
use super::{average_earnings::*, invalid};
use aifina_core::{BusinessDate, Money, RoundingMode};

/// Current working year from the verified employment ledger.
pub struct WorkingYear {
    /// Hire anniversary adjusted for exclusions in prior years.
    pub start: BusinessDate,
    /// Unpaid leave and other excluded days in this year through settlement.
    pub exclusions: (u16, u16),
    /// Basic plus applicable additional annual leave, in days.
    pub annual_days: u16,
    /// Prior unused carry and leave already taken, thousandths of a day.
    pub balances: (i64, i64),
    /// Entitlement already credited to this working year.
    pub credited_milli: i64,
    /// Dismissal ground and net pay before deductions, with deductions already used.
    pub settlement: Option<(String, Money, Money)>,
}
/// Entitlement and usage for one half-open working year.
pub struct LeaveMovement {
    /// Inclusive start and adjusted exclusive end.
    pub year: (BusinessDate, BusinessDate),
    /// Increment from the verified ledger balance to the accrued entitlement.
    pub earned_milli: i64,
    /// Days debited by this event.
    pub used_milli: i64,
    /// Advance leave recovered and unrecoverable remainder, in settlement currency.
    pub recovery: Option<(Money, Money)>,
}
impl WorkingYear {
    pub(crate) fn movement(
        &self,
        date: BusinessDate,
        r: &Attributes,
        mode: RoundingMode,
    ) -> Result<(LeaveMovement, i64)> {
        let start = self.start.inner();
        let (unpaid, other) = self.exclusions;
        let unpaid = (i64::from(unpaid) - number(r, "free_unpaid_days")?).max(0);
        let shift = i32::try_from(unpaid + i64::from(other)).map_err(invalid)?;
        let extension = jiff::Span::new().years(1).days(shift);
        let end = start.checked_add(extension).map_err(invalid)?;
        let as_of = date.checked_add_days(1 - shift).map_err(invalid)?.inner();
        let valid_days = self.credited_milli >= 0 && self.balances.1 >= 0;
        require(
            valid_days && date.inner() < end && as_of >= start,
            "invalid working year",
        )?;
        let service = start.until((jiff::Unit::Month, as_of)).map_err(invalid)?;
        let round_up = i64::from(service.get_days()) >= number(r, "round_month_days")?;
        let credit = i64::from(service.get_months()) + i64::from(round_up);
        let months = if credit >= number(r, "full_year_months")? {
            12
        } else {
            credit
        };
        let earned = scale(i64::from(self.annual_days) * 1000, months, 12, mode)?;
        let balance = sum(sum(earned, self.balances.0)?, -self.balances.1)?;
        let end = BusinessDate::parse(&end.to_string()).map_err(invalid)?;
        let movement = LeaveMovement {
            year: (self.start, end),
            earned_milli: earned - self.credited_milli,
            used_milli: 0,
            recovery: None,
        };
        Ok((movement, balance))
    }
    pub(crate) fn recover(
        &self,
        advance: i64,
        daily: Money,
        r: &Attributes,
        mode: RoundingMode,
    ) -> Result<(Money, Money)> {
        let (ground, net, used) = self
            .settlement
            .as_ref()
            .ok_or_else(|| invalid("missing dismissal settlement"))?;
        let net = minor(*net, daily.currency)?;
        let used = minor(*used, daily.currency)?;
        require(used <= net, "negative net pay")?;
        let cap = scale(net, number(r, "withhold_bps")?, 10000, RoundingMode::Floor)?;
        let owed = scale(daily.minor, advance, 1000, mode)?;
        let exempt = attr(r, "exempt_grounds")?.split(',').any(|g| g == ground);
        let kept = if exempt {
            0
        } else {
            owed.min((cap - used).max(0))
        };
        Ok((
            Money::new(kept, daily.currency).map_err(invalid)?,
            Money::new(owed - kept, daily.currency).map_err(invalid)?,
        ))
    }
}
