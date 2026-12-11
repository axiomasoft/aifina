//! Cash measures for the owner's overview, derived from one cash gap forecast.
use super::{CashGapForecastEngine, CashGapForecastQuery, ForecastInputs, query::CashGapForecast};
use crate::bdds_guard::invalid;
use aifina_core::{BusinessDate, CurrencyCode, OrgId, ProblemDetails, WireMoney};

/// Treasury figures behind the owner's financial signals.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerLiquidity {
    /// Last actual value date of the forecast.
    pub as_of_day: BusinessDate,
    /// Reporting currency shared by every amount.
    pub currency: CurrencyCode,
    /// Cash after the net ENP and protected payroll reserves.
    pub free_cash: WireMoney,
    /// Unfunded tax payments scheduled inside the horizon.
    pub tax_reserve: WireMoney,
    /// A tax payment due within three days exceeds the cash left after payroll.
    pub tax_reserve_short: bool,
    /// Projected median minimum balance.
    pub forecast_minimum: WireMoney,
    /// Russian-language explanation of the median scenario.
    pub narrative_ru: String,
}

/// Project the forecast and derive the owner's measures. Treasury excludes earmarked IGK
/// accounts (including restricted subaccounts) before the net ENP and payroll reserves apply.
pub fn owner_liquidity(
    org: &OrgId,
    query: &CashGapForecastQuery,
    inputs: &ForecastInputs,
) -> Result<OwnerLiquidity, ProblemDetails> {
    let forecast = CashGapForecastEngine::project(org, query, inputs)?;
    let (free_cash, tax_reserve_short) = liquidity(query.as_of_day, &forecast)?;
    Ok(OwnerLiquidity {
        as_of_day: query.as_of_day,
        currency: query.currency,
        free_cash,
        tax_reserve: forecast.ens_upcoming_reserve,
        tax_reserve_short,
        forecast_minimum: forecast.min_balance.p50,
        narrative_ru: forecast.narrative_summary_ru,
    })
}

/// Cash remaining after protected commitments and the near-term tax shortfall.
pub fn liquidity(
    as_of_day: BusinessDate,
    forecast: &CashGapForecast,
) -> Result<(WireMoney, bool), ProblemDetails> {
    let cutoff = as_of_day.checked_add_days(3).map_err(invalid)?;
    let mut cash_after_payroll = i128::from(forecast.free_cash_b0.minor);
    let mut near_tax = 0_i128;
    for entry in &forecast.drilldown_trace {
        match entry.reason {
            "payroll" => cash_after_payroll += i128::from(entry.contribution.p50.minor),
            "ens_reserve" if entry.day <= cutoff => {
                near_tax -= i128::from(entry.contribution.p50.minor)
            }
            _ => {}
        }
    }
    let net = cash_after_payroll - i128::from(forecast.ens_upcoming_reserve.minor);
    let free_cash = WireMoney::new(
        i64::try_from(net).map_err(invalid)?,
        forecast.free_cash_b0.currency,
    );
    Ok((free_cash, near_tax > 0 && near_tax > cash_after_payroll))
}
