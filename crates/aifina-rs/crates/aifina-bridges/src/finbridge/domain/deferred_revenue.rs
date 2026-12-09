//! Inclusive calendar-month allocation for deferred revenue.
use aifina_core::{BusinessDate, Money, MoneyAllocation};

use super::{
    ServicePeriod,
    posting::{Movement, ProjectionError, Recognition},
};

pub(super) fn schedule(
    net: Money,
    period: &ServicePeriod,
) -> Result<Vec<Recognition>, ProjectionError> {
    let mut start = period.start_date;
    let mut ends = Vec::new();
    let mut weights = Vec::new();
    loop {
        let day = start.inner();
        let month_end = BusinessDate::new(day.year(), day.month(), day.days_in_month())?;
        let end = month_end.min(period.end_date);
        weights.push(i64::from(end.inner().day() - day.day() + 1));
        ends.push(end);
        if end == period.end_date {
            break;
        }
        start = end.checked_add_days(1)?;
    }
    Ok(ends
        .into_iter()
        .zip(MoneyAllocation::allocate_indexed(net, &weights)?)
        .map(|(date, amount)| {
            let rsbu = Movement::new("98.01", "90.01.1", amount);
            Recognition {
                date,
                nu: rsbu.clone(),
                mgmt: rsbu.clone(),
                rsbu,
            }
        })
        .collect())
}
