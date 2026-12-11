//! Inclusive calendar-month allocation for deferred revenue.
use std::collections::BTreeMap;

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

/// Allocate the credit over remaining installments and return any already-recognized excess.
pub(super) fn reduce_pending(
    net: Money,
    pending: &BTreeMap<BusinessDate, Money>,
) -> Result<(BTreeMap<BusinessDate, Money>, Money), ProjectionError> {
    let mut total = Money::zero(net.currency);
    let mut weights = Vec::with_capacity(pending.len());
    for &amount in pending.values() {
        if amount.minor < 0 {
            return Err(ProjectionError::State("negative pending recognition"));
        }
        total = total.checked_add(amount)?;
        weights.push(amount.minor);
    }
    let mut reductions = BTreeMap::new();
    let reduction = Money::new(net.minor.min(total.minor), net.currency)?;
    if reduction.minor > 0 {
        let shares = MoneyAllocation::allocate_indexed(reduction, &weights)?;
        reductions.extend(
            pending
                .keys()
                .copied()
                .zip(shares)
                .filter(|(_, m)| m.minor > 0),
        );
    }
    Ok((reductions, net.checked_sub(reduction)?))
}
