use super::displacement::{Attributes, attr, rounding};
use super::{average_earnings::*, invalid};
use aifina_core::{CurrencyCode, DateRange, Money, WireMoney};
use aifina_ports::ports::payroll::HrEmploymentRecord;

/// Closed medical certificate, including prior days of the same insured event.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SickCase {
    /// Cause from the certificate.
    pub cause: String,
    /// Earnings in Y-2 and Y-1, in that order.
    pub years: [Money; 2],
    /// Insurance tenure in full months.
    pub tenure_months: u32,
    /// Days previously covered by this insured event, including continuations.
    pub prior_days: u32,
}
impl SickCase {
    pub(crate) fn benefit(
        &self,
        period: DateRange,
        contract: &HrEmploymentRecord,
        c: CurrencyCode,
        r: &Attributes,
    ) -> Result<(i64, i64, i64)> {
        let date = period.start();
        let amount = |key| -> Result<i64> {
            let m: WireMoney = serde_json::from_str(attr(r, key)?).map_err(invalid)?;
            minor(m.try_into().map_err(invalid)?, c)
        };
        let mode = rounding(r, "rounding")?;
        let rule = |key| number(r, key);
        let bps = |amount, rate| scale(amount, rate, 10000, mode);
        let mut base = 0;
        for (v, key) in self.years.iter().zip(["cap_y2", "cap_y1"]) {
            base = sum(base, minor(*v, c)?.min(amount(key)?))?;
        }
        let months = i64::from(self.tenure_months);
        let tier = if months >= rule("full_months")? {
            "full_bps"
        } else if months >= rule("middle_months")? {
            "middle_bps"
        } else {
            "initial_bps"
        };
        let average = scale(base, 1, rule("divisor")?, mode)?;
        let daily = bps(average, rule(tier)?)?;
        let rk = contract.rk_statutory_bps;
        let fte = contract.fte_fraction_bps;
        let valid = rk >= 10000 && (1..=10000).contains(&fte);
        require(valid, "invalid benefit factors")?;
        let min = bps(bps(amount("minimum")?, rk)?, fte)?;
        let covered =
            |key| -> Result<bool> { Ok(attr(r, key)?.split(',').any(|s| s == self.cause)) };
        let eligible = covered("employer_causes")?;
        require(eligible || covered("fund_causes")?, "unknown benefit cause")?;
        let interval = date.inner().until(period.end().inner()).map_err(invalid)?;
        let duration = i64::from(interval.get_days()) + 1;
        let days = if eligible {
            (number(r, "employer_days")? - i64::from(self.prior_days))
                .max(0)
                .min(duration)
        } else {
            0
        };
        let mut total = 0;
        let mut first = daily;
        for i in 0..days {
            let day = date
                .checked_add_days(i32::try_from(i).map_err(invalid)?)
                .map_err(invalid)?;
            let pay = daily.max(scale(min, 1, i64::from(day.inner().days_in_month()), mode)?);
            if i == 0 {
                first = pay;
            }
            total = sum(total, pay)?;
        }
        Ok((first, total, days))
    }
}
