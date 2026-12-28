use super::{CashGapForecastQuery, ForecastInputs};
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId};
use std::error::Error;

pub(super) fn cash(n: i64) -> Money {
    Money {
        minor: n,
        currency: CurrencyCode::RUB,
    }
}

pub(super) fn query() -> Result<CashGapForecastQuery, Box<dyn Error>> {
    Ok(CashGapForecastQuery {
        as_of_day: BusinessDate::new(2026, 6, 5)?,
        horizon_days: 30,
        currency: CurrencyCode::RUB,
    })
}

pub(super) fn inputs(query: &CashGapForecastQuery) -> ForecastInputs {
    ForecastInputs {
        org_id: OrgId::from_parts(1, 0, 1),
        as_of_day: query.as_of_day,
        accounts: vec![],
        ens_credit: cash(0),
        outflows: vec![],
        receivables: vec![],
        acquiring: Default::default(),
        calendar: Default::default(),
        cover_options: vec![],
    }
}
