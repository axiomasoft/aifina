//! Economic-period payroll history for the twelve completed calendar months.
use super::accrual::{Result, invalid};
use aifina_config_payroll::application::earnings::{EarningsMonth, EarningsPart};
use aifina_core::{BusinessDate, CurrencyCode, DateRange, Money, RationalRate};
use aifina_ports::ports::payroll::{HrEmploymentRecord, adjustment::CatalogAttributes};
use aifina_tax::ports::TaxStorePort;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Order evidence for an indexed component or an apportioned premium.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Allocation {
    index: RationalRate,
    earned: RationalRate,
    bonus_period: Option<DateRange>,
}

pub(super) async fn months(
    db: &mut impl TaxStorePort,
    org: &str,
    emp: &HrEmploymentRecord,
    date: BusinessDate,
    currency: CurrencyCode,
    catalog: &CatalogAttributes,
    allocations: &BTreeMap<String, Allocation>,
) -> Result<Vec<EarningsMonth>> {
    let first = date.inner().first_of_month();
    let start = first
        .checked_sub(jiff::Span::new().years(1))
        .map_err(invalid)?;
    let rows = db.rows("SELECT r.id,r.for_period_month,r.component_code,r.component_class,r.for_start_date,r.for_end_date,
        CAST(r.amount_minor AS TEXT) AS amount,CAST(r.worked_days_milli AS TEXT) AS worked,
        j.functional_currency FROM pay_calc_register r LEFT JOIN fin_journal_entry j ON j.org_id=r.org_id AND j.id=r.posted_entry_id
        WHERE r.org_id=$1 AND r.employment_id=$2 AND r.person_id=$3 AND (r.direction_id=$4 OR r.direction_id IS NULL)
        AND NOT r.is_superseded AND r.for_period_month >= $5 AND r.for_period_month < $6 ORDER BY r.for_period_month,r.id",
        vec![org.into(),emp.id.as_str().into(),emp.person_id.as_str().into(),emp.direction_id.as_str().into(),
        start.to_string()[..7].into(),first.to_string()[..7].into()]).await?;
    let components = catalog
        .get("payroll_components")
        .ok_or_else(|| invalid("missing component catalog"))?;
    let unit = RationalRate::new(1, 1).map_err(invalid)?;
    let mut months = Vec::new();
    for offset in 0..12 {
        let day = start
            .checked_add(jiff::Span::new().months(offset))
            .map_err(invalid)?;
        let month = day.to_string();
        let mut eligible = BTreeSet::new();
        let mut excluded = BTreeSet::new();
        let mut worked = 0_i64;
        let mut parts = Vec::new();
        // Deltas may be negative. Net them within the same component and weighting.
        let mut sums = BTreeMap::<_, i64>::new();
        for r in rows.iter().filter(|r| r["for_period_month"] == month[..7]) {
            if r.get("functional_currency")
                .is_some_and(|v| v != currency.as_str())
            {
                return Err(invalid("mixed payroll currencies"));
            }
            let code = &r["component_code"];
            let component = components.get(code);
            if r["component_class"] == "TIME_BASED" {
                let from = r["for_start_date"]
                    .parse::<BusinessDate>()
                    .map_err(invalid)?
                    .inner();
                let to = r["for_end_date"]
                    .parse::<BusinessDate>()
                    .map_err(invalid)?
                    .inner();
                let days = if component.is_some() {
                    &mut eligible
                } else {
                    &mut excluded
                };
                for d in 1..=day.days_in_month() {
                    let dt = BusinessDate::new(day.year(), day.month(), d).map_err(invalid)?;
                    if dt >= emp.hired_on && (from..=to).contains(&dt.inner()) {
                        days.insert(d);
                    }
                }
            }
            let Some(component) = component else { continue };
            let amount: i64 = r["amount"].parse().map_err(invalid)?;
            let units: i64 = r["worked"].parse().map_err(invalid)?;
            worked = worked
                .checked_add(units)
                .ok_or_else(|| invalid("worked units overflow"))?;
            let climate = component.contains_key("district_cap");
            let allocation = allocations.get_key_value(&r["id"]).map(|(id, _)| id);
            let sum = sums.entry((climate, allocation)).or_default();
            *sum = sum
                .checked_add(amount)
                .ok_or_else(|| invalid("earnings overflow"))?;
        }
        let required = (1..=day.days_in_month())
            .filter(|&d| {
                day.with()
                    .day(d)
                    .build()
                    .is_ok_and(|v| v >= emp.hired_on.inner())
            })
            .count();
        if eligible.union(&excluded).count() != required {
            return Err(invalid("incomplete register calendar"));
        }
        for ((climate, allocation), value) in sums {
            let allocation = allocation.map(|id| &allocations[id]);
            let money = |v| Money::new(v, currency).map_err(invalid);
            parts.push(EarningsPart {
                amounts: (money(value)?, money(if climate { value } else { 0 })?),
                earned: allocation.map_or(unit, |a| a.earned),
                index: allocation.map_or(unit, |a| a.index),
                bonus_period: allocation.and_then(|a| a.bonus_period),
            });
        }
        if worked % 1000 != 0 {
            return Err(invalid("incomplete working units"));
        }
        months.push(EarningsMonth {
            start: month.parse().map_err(invalid)?,
            calendar_days: eligible
                .difference(&excluded)
                .count()
                .try_into()
                .map_err(invalid)?,
            working_units: (worked / 1000).try_into().map_err(invalid)?,
            parts,
        });
    }
    Ok(months)
}
