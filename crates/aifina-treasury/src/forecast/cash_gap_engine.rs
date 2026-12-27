//! Combine opening liquidity and dated flows into cumulative cash scenarios.
#[path = "cash_gap_key_dates.rs"]
mod key_dates;

use super::{
    ar_bayesian_scorer::ArBayesianCollectionScorer, b2c_projector::B2cSeasonalInflowProjector,
    free_cash_b0::FreeCashB0Calculator, query::*, tax_piggy_bank::TaxPiggyBankService,
};
use crate::bdds_guard::invalid;
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, ProblemDetails, WireMoney};
pub use key_dates::{DatedAmount, PeriodWindow, ScenarioKeyDates, WindowStatus};
use std::collections::BTreeSet;

/// Pure read model. Each trajectory follows the same quantile across its inflows.
pub struct CashGapForecastEngine;

impl CashGapForecastEngine {
    /// Project daily closes for the organization authenticated by the query handler.
    pub fn project(
        org: &OrgId,
        query: &CashGapForecastQuery,
        inputs: &ForecastInputs,
    ) -> Result<CashGapForecast, ProblemDetails> {
        if org != &inputs.org_id || query.as_of_day != inputs.as_of_day {
            return Err(invalid("Forecast snapshot organization or date mismatch"));
        }
        let end = query.end()?;
        let (opening, mut trace) = FreeCashB0Calculator::calculate(query, &inputs.accounts)?;
        let (reserve, mut flows) = TaxPiggyBankService::schedule(
            query,
            &inputs.calendar,
            inputs.ens_credit,
            &inputs.outflows,
        )?;
        let first = query.as_of_day.checked_add_days(1).map_err(invalid)?;
        let mut invoices = BTreeSet::new();
        for row in &inputs.receivables {
            if !invoices.insert(&row.source_id) {
                return Err(invalid("Duplicate open invoice"));
            }
            let day = row.collection_day.max(first);
            if day <= end {
                flows.push(TraceEntry {
                    day,
                    source_id: Some(row.source_id.clone()),
                    reason: "ar_collection",
                    contribution: ArBayesianCollectionScorer::score(query, row)?,
                });
            }
        }
        flows.extend(B2cSeasonalInflowProjector::project(
            query,
            &inputs.calendar,
            &inputs.acquiring,
        )?);
        trace.extend(flows);
        trace.sort_by(|a, b| (a.day, &a.source_id, a.reason).cmp(&(b.day, &b.source_id, b.reason)));

        let mut closes = [i128::from(opening.minor); 3];
        let mut daily = Vec::with_capacity(query.horizon_days.into());
        // Opening-day evidence is already reflected in closes.
        let mut movements = trace[trace.partition_point(|entry| entry.day < first)..]
            .iter()
            .peekable();
        for offset in 1..=i32::from(query.horizon_days) {
            let day = query.as_of_day.checked_add_days(offset).map_err(invalid)?;
            while let Some(flow) = movements.next_if(|entry| entry.day == day) {
                for (balance, amount) in closes.iter_mut().zip(flow.contribution.minor()) {
                    *balance += amount;
                }
            }
            daily.push(ForecastDay {
                day,
                balance: Quantiles::from_minor(closes, query.currency)?,
            });
        }

        let (minima, min_days, gaps, median_gap) =
            select_series_extrema(&daily, query.as_of_day, query.currency)?;
        let plan = rank_cover(&inputs.cover_options, median_gap, query.currency)?;
        let narrative = format_narrative(
            query.as_of_day,
            query.horizon_days,
            query.currency,
            opening.minor,
            reserve.minor,
            median_gap,
            min_days[1],
            minima[1],
        );
        Ok(CashGapForecast {
            free_cash_b0: opening,
            ens_upcoming_reserve: reserve,
            daily_series: daily,
            min_balance: Quantiles::from_minor(minima, query.currency)?,
            first_gap_days: gaps,
            narrative_summary_ru: narrative,
            drilldown_trace: trace,
            gap_cover_plan: plan,
        })
    }

    /// Project a forecast and return its separated `p50` first-deficit and minimum key dates.
    pub fn project_with_key_dates(
        org: &OrgId,
        query: &CashGapForecastQuery,
        inputs: &ForecastInputs,
        buffer: Money,
    ) -> Result<(CashGapForecast, ScenarioKeyDates), ProblemDetails> {
        let forecast = Self::project(org, query, inputs)?;
        let window = PeriodWindow::from_query(query)?;
        let _verified = Self::verify_series_header_for_horizon(
            &forecast.daily_series,
            query.as_of_day,
            query.horizon_days,
            query.currency,
            forecast.free_cash_b0,
            forecast.min_balance.p50,
            forecast.first_gap_days[1],
        )?;
        let key_dates =
            Self::key_dates_p50(&forecast, query.as_of_day, &window, buffer, false, None)?;
        Ok((forecast, key_dates))
    }

    /// Verify that a full calendar `p50` series (30 or 90 contiguous days starting at
    /// `as_of_day + 1`) agrees with its header summary before exposing recommendations.
    pub fn verify_series_header(
        daily_series: &[ForecastDay],
        as_of_day: BusinessDate,
        currency: CurrencyCode,
        actual_opening: WireMoney,
        header_min_p50: WireMoney,
        header_first_gap_p50: Option<BusinessDate>,
    ) -> Result<ScenarioKeyDates, ProblemDetails> {
        key_dates::verify_header_inner(
            daily_series,
            as_of_day,
            None,
            currency,
            actual_opening,
            header_min_p50,
            header_first_gap_p50,
        )
    }

    /// Same as [`Self::verify_series_header`], also enforcing exact `horizon_days` coverage.
    pub fn verify_series_header_for_horizon(
        daily_series: &[ForecastDay],
        as_of_day: BusinessDate,
        horizon_days: u8,
        currency: CurrencyCode,
        actual_opening: WireMoney,
        header_min_p50: WireMoney,
        header_first_gap_p50: Option<BusinessDate>,
    ) -> Result<ScenarioKeyDates, ProblemDetails> {
        key_dates::verify_header_inner(
            daily_series,
            as_of_day,
            Some(horizon_days),
            currency,
            actual_opening,
            header_min_p50,
            header_first_gap_p50,
        )
    }

    /// Derive separated `p50` first-deficit and minimum key dates for a validated window.
    ///
    /// Preserves valid empty user windows (`WindowStatus::Empty` without a fake zero) over a
    /// verified complete forecast series, marks closed archives as `HistoricalArchive`, and
    /// refuses inverted bounds (`422`) or header/series mismatches (`409`).
    pub fn key_dates_p50(
        forecast: &CashGapForecast,
        as_of_day: BusinessDate,
        window: &PeriodWindow,
        buffer: Money,
        is_closed_archive: bool,
        statement_date: Option<BusinessDate>,
    ) -> Result<ScenarioKeyDates, ProblemDetails> {
        key_dates::compute_key_dates_p50(
            forecast,
            as_of_day,
            window,
            buffer,
            is_closed_archive,
            statement_date,
        )
    }
}

type SeriesExtrema = (
    [i128; 3],
    [Option<BusinessDate>; 3],
    [Option<BusinessDate>; 3],
    Option<(BusinessDate, i128)>,
);

fn select_series_extrema(
    daily: &[ForecastDay],
    as_of_day: BusinessDate,
    currency: CurrencyCode,
) -> Result<SeriesExtrema, ProblemDetails> {
    if daily.is_empty() {
        return Err(invalid("Forecast daily series must not be empty"));
    }
    key_dates::validate_daily_sequence(daily, as_of_day, None, currency).map_err(invalid)?;
    let mut minima = [i128::MAX; 3];
    let mut min_days = [None; 3];
    let mut gaps = [None; 3];
    let mut median_gap = None;
    for point in daily {
        let values = point.balance.minor();
        if point.balance.p10.currency != currency
            || point.balance.p50.currency != currency
            || point.balance.p90.currency != currency
        {
            return Err(invalid("Forecast series currency mismatch"));
        }
        for i in 0..values.len() {
            if min_days[i].is_none() || values[i] < minima[i] {
                minima[i] = values[i];
                min_days[i] = Some(point.day);
            }
            if values[i] < 0 {
                gaps[i].get_or_insert(point.day);
            }
        }
        if values[1] < 0 {
            median_gap.get_or_insert((point.day, -values[1]));
        }
    }
    Ok((minima, min_days, gaps, median_gap))
}

#[expect(
    clippy::too_many_arguments,
    reason = "single-use narrative formatter keeps project() readable"
)]
fn format_narrative(
    as_of_day: BusinessDate,
    horizon_days: u8,
    currency: CurrencyCode,
    opening_minor: i64,
    reserve_minor: i64,
    median_gap: Option<(BusinessDate, i128)>,
    min_day: Option<BusinessDate>,
    min_minor: i128,
) -> String {
    let mut text = match median_gap {
        Some((day, gap)) => {
            let mut s = format!(
                "Первый кассовый разрыв по медианному сценарию — {day}. Дефицит — {gap} мин. ед. {currency}. Резерв ЕНС на горизонте — {reserve_minor} мин. ед."
            );
            if let Some(m_day) = min_day
                && m_day != day
            {
                s.push_str(&format!(
                    " Минимум по медианному сценарию — {m_day} ({min_minor} мин. ед. {currency})."
                ));
            }
            s
        }
        None => format!(
            "На горизонте {horizon_days} дней медианный остаток не опускается ниже нуля. Резерв ЕНС — {reserve_minor} мин. ед. {currency}."
        ),
    };
    if opening_minor < 0 {
        text.push_str(&format!(
            " Фактический остаток на {as_of_day} отрицательный ({opening_minor} мин. ед. {currency})."
        ));
    }
    text
}

fn rank_cover(
    options: &[CoverOption],
    gap: Option<(BusinessDate, i128)>,
    currency: CurrencyCode,
) -> Result<Vec<CoverRecommendation>, ProblemDetails> {
    let Some((day, mut remaining)) = gap else {
        return Ok(Vec::new());
    };
    let mut ranked: Vec<_> = options.iter().filter(|o| o.available_day <= day).collect();
    ranked.sort_by_key(|o| (o.action, o.available_day, &o.source_id));
    let mut seen = BTreeSet::new();
    let mut plan = Vec::new();
    for option in ranked {
        if !seen.insert(&option.source_id) {
            return Err(invalid("Duplicate gap cover source"));
        }
        let n = remaining.min(unsigned(option.capacity, currency)?);
        if n > 0 {
            plan.push(CoverRecommendation {
                source_id: option.source_id.clone(),
                action: option.action,
                amount: WireMoney::new(i64::try_from(n).map_err(invalid)?, currency),
            });
            remaining -= n;
        }
    }
    Ok(plan)
}

#[cfg(test)]
#[path = "cash_gap_engine_tests.rs"]
mod tests;
