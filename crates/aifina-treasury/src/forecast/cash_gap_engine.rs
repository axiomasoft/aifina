//! Combine opening liquidity and dated flows into cumulative cash scenarios.
use super::{
    ar_bayesian_scorer::ArBayesianCollectionScorer, b2c_projector::B2cSeasonalInflowProjector,
    free_cash_b0::FreeCashB0Calculator, query::*, tax_piggy_bank::TaxPiggyBankService,
};
use crate::bdds_guard::invalid;
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, ProblemDetails, WireMoney};
use serde::Serialize;
use std::collections::BTreeSet;

/// One signed scenario amount anchored to a specific business date.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatedAmount {
    /// Calendar date of the balance observation.
    pub day: BusinessDate,
    /// Closing balance on `day`.
    pub amount: WireMoney,
}

/// Classification of an inspected forecast period window.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowStatus {
    /// Active forward-looking projection containing at least one daily closing point.
    Active,
    /// Closed historical archive window (read-only history, never emits active deficit advice).
    HistoricalArchive,
    /// Window contains no daily closing points (no fabricated zero balance).
    Empty,
}

/// Validated period window relative to a forecast valuation date.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeriodWindow {
    /// Valuation date (`as_of_day`) separating actuals from projected days.
    pub as_of_day: BusinessDate,
    /// Inclusive window start date.
    pub period_start: BusinessDate,
    /// Inclusive window end date (`>= period_start`).
    pub period_end: BusinessDate,
}

impl PeriodWindow {
    /// Construct and validate a period window; rejects inverted bounds with `422`.
    pub fn new(
        as_of_day: BusinessDate,
        period_start: BusinessDate,
        period_end: BusinessDate,
    ) -> Result<Self, ProblemDetails> {
        if period_end < period_start {
            return Err(invalid(
                "Inverted forecast period: period_end precedes period_start",
            ));
        }
        Ok(Self {
            as_of_day,
            period_start,
            period_end,
        })
    }

    /// Return the default 30-day forward window starting after `today`.
    pub fn default_window(today: BusinessDate) -> Result<Self, ProblemDetails> {
        let start = today.checked_add_days(1).map_err(invalid)?;
        let end = today.checked_add_days(30).map_err(invalid)?;
        Self::new(today, start, end)
    }

    /// Derive the full horizon window corresponding to `query`.
    pub fn from_query(query: &CashGapForecastQuery) -> Result<Self, ProblemDetails> {
        let start = query.as_of_day.checked_add_days(1).map_err(invalid)?;
        let end = query.end()?;
        Self::new(query.as_of_day, start, end)
    }
}

/// Separated first-deficit and minimum key dates for the median (`p50`) scenario.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioKeyDates {
    /// Reporting currency shared by all amounts.
    pub currency: CurrencyCode,
    /// Negative actual opening balance on `as_of_day`, reported separately from future deficits.
    pub actual_opening_negative: Option<DatedAmount>,
    /// Classification of the inspected period window.
    pub window_status: WindowStatus,
    /// First strictly negative projected close inside the window (strictly after `as_of_day`).
    pub first_deficit: Option<DatedAmount>,
    /// Positive shortfall amount needed to reach zero on `first_deficit.day`.
    pub first_deficit_shortfall: Option<WireMoney>,
    /// Lowest closing balance inside the window (earliest date wins on ties).
    pub minimum: Option<DatedAmount>,
    /// Signed deviation `minimum - buffer` (`0` is boundary, not surplus).
    pub minimum_headroom: Option<WireMoney>,
    /// True when a supplied statement date lies outside `[period_start, period_end]`.
    pub statement_outside_window: bool,
    /// Reset target (current 30-day window) when a statement falls outside the inspected window.
    pub reset_window: Option<PeriodWindow>,
    /// False for empty windows, historical archives, or calm horizons without a deficit.
    pub recommendation_allowed: bool,
}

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
        let mut narrative = match median_gap {
            Some((day, gap)) => {
                let mut text = format!(
                    "Первый кассовый разрыв по медианному сценарию — {day}. Дефицит — {gap} мин. ед. {}. Резерв ЕНС на горизонте — {} мин. ед.",
                    query.currency, reserve.minor
                );
                if let Some(min_day) = min_days[1]
                    && min_day != day
                {
                    text.push_str(&format!(
                        " Минимум по медианному сценарию — {min_day} ({} мин. ед. {}).",
                        minima[1], query.currency
                    ));
                }
                text
            }
            None => format!(
                "На горизонте {} дней медианный остаток не опускается ниже нуля. Резерв ЕНС — {} мин. ед. {}.",
                query.horizon_days, reserve.minor, query.currency
            ),
        };
        if opening.minor < 0 {
            narrative.push_str(&format!(
                " Фактический остаток на {} отрицательный ({} мин. ед. {}).",
                query.as_of_day, opening.minor, query.currency
            ));
        }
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
        let key_dates =
            Self::key_dates_p50(&forecast, query.as_of_day, &window, buffer, false, None)?;
        Ok((forecast, key_dates))
    }

    /// Verify that a forecast's daily `p50` series agrees with its header summary before
    /// exposing recommendations or drilldown targets.
    pub fn verify_series_header(
        daily_series: &[ForecastDay],
        as_of_day: BusinessDate,
        currency: CurrencyCode,
        actual_opening: WireMoney,
        header_min_p50: WireMoney,
        header_first_gap_p50: Option<BusinessDate>,
    ) -> Result<ScenarioKeyDates, ProblemDetails> {
        if actual_opening.currency != currency || header_min_p50.currency != currency {
            return Err(invalid("Forecast series/header currency mismatch"));
        }
        let actual_opening_negative = (actual_opening.minor < 0).then_some(DatedAmount {
            day: as_of_day,
            amount: actual_opening,
        });
        if daily_series.is_empty() {
            if header_first_gap_p50.is_some() {
                return Err(series_header_mismatch(
                    "Empty daily series conflicts with non-empty first_gap_p50_day header",
                ));
            }
            return Ok(ScenarioKeyDates {
                currency,
                actual_opening_negative,
                window_status: WindowStatus::Empty,
                first_deficit: None,
                first_deficit_shortfall: None,
                minimum: None,
                minimum_headroom: None,
                statement_outside_window: false,
                reset_window: None,
                recommendation_allowed: false,
            });
        }
        let (first_deficit, minimum) =
            scan_p50_extrema(daily_series, currency, |day| day > as_of_day)?;
        let recomputed_gap_day = first_deficit.map(|d| d.day);
        if recomputed_gap_day != header_first_gap_p50 {
            return Err(series_header_mismatch(format!(
                "first_gap_p50_day mismatch: header={header_first_gap_p50:?}, series={recomputed_gap_day:?}; reload full snapshot"
            )));
        }
        let Some(min_point) = minimum else {
            if header_first_gap_p50.is_some() {
                return Err(series_header_mismatch(
                    "Series has no days after as_of_day while header reports a deficit",
                ));
            }
            return Ok(ScenarioKeyDates {
                currency,
                actual_opening_negative,
                window_status: WindowStatus::Empty,
                first_deficit: None,
                first_deficit_shortfall: None,
                minimum: None,
                minimum_headroom: None,
                statement_outside_window: false,
                reset_window: None,
                recommendation_allowed: false,
            });
        };
        if min_point.amount.minor != header_min_p50.minor {
            return Err(series_header_mismatch(format!(
                "min_balance.p50 mismatch: header={}, series={}; reload full snapshot",
                header_min_p50.minor, min_point.amount.minor
            )));
        }
        Ok(ScenarioKeyDates {
            currency,
            actual_opening_negative,
            window_status: WindowStatus::Active,
            first_deficit,
            first_deficit_shortfall: shortfall_of(first_deficit, currency)?,
            minimum: Some(min_point),
            minimum_headroom: None,
            statement_outside_window: false,
            reset_window: None,
            recommendation_allowed: first_deficit.is_some(),
        })
    }

    /// Derive separated `p50` first-deficit and minimum key dates for a validated window.
    ///
    /// - Rejects inverted windows (`period_end < period_start`) with `422`.
    /// - Verifies full-series agreement with the forecast header first (`409` on mismatch).
    /// - Reports negative actual opening separately from projected deficits (`day > as_of_day`).
    /// - Breaks minimum ties by picking the earliest date.
    /// - Marks closed archives as `HistoricalArchive` and empty windows as `Empty` without
    ///   fabricating a zero minimum.
    pub fn key_dates_p50(
        forecast: &CashGapForecast,
        as_of_day: BusinessDate,
        window: &PeriodWindow,
        buffer: Money,
        is_closed_archive: bool,
        statement_date: Option<BusinessDate>,
    ) -> Result<ScenarioKeyDates, ProblemDetails> {
        if window.period_end < window.period_start {
            return Err(invalid(
                "Inverted forecast period: period_end precedes period_start",
            ));
        }
        let currency = forecast.free_cash_b0.currency;
        if buffer.currency != currency {
            return Err(invalid("Protective buffer currency mismatch"));
        }
        if buffer.minor < 0 {
            return Err(invalid("Protective buffer must be non-negative"));
        }
        // Always guard recommendations against header/series divergence on the full snapshot.
        let _verified = Self::verify_series_header(
            &forecast.daily_series,
            as_of_day,
            currency,
            forecast.free_cash_b0,
            forecast.min_balance.p50,
            forecast.first_gap_days[1],
        )?;
        let actual_opening_negative = (forecast.free_cash_b0.minor < 0).then_some(DatedAmount {
            day: as_of_day,
            amount: forecast.free_cash_b0,
        });
        let statement_outside_window =
            statement_date.is_some_and(|d| d < window.period_start || d > window.period_end);
        let reset_window = statement_outside_window
            .then(|| PeriodWindow::default_window(as_of_day))
            .transpose()?;

        let (first_deficit, minimum) = scan_p50_extrema(&forecast.daily_series, currency, |day| {
            day >= window.period_start
                && day <= window.period_end
                && (is_closed_archive || day > as_of_day)
        })?;
        let window_status = if is_closed_archive {
            WindowStatus::HistoricalArchive
        } else if minimum.is_none() {
            WindowStatus::Empty
        } else {
            WindowStatus::Active
        };
        let minimum_headroom = minimum
            .map(|m| {
                let delta = i128::from(m.amount.minor) - i128::from(buffer.minor);
                Ok::<_, ProblemDetails>(WireMoney::new(
                    i64::try_from(delta).map_err(invalid)?,
                    currency,
                ))
            })
            .transpose()?;
        let recommendation_allowed =
            window_status == WindowStatus::Active && first_deficit.is_some();
        Ok(ScenarioKeyDates {
            currency,
            actual_opening_negative,
            window_status,
            first_deficit,
            first_deficit_shortfall: shortfall_of(first_deficit, currency)?,
            minimum,
            minimum_headroom,
            statement_outside_window,
            reset_window,
            recommendation_allowed,
        })
    }
}

fn scan_p50_extrema(
    daily_series: &[ForecastDay],
    currency: CurrencyCode,
    include: impl Fn(BusinessDate) -> bool,
) -> Result<(Option<DatedAmount>, Option<DatedAmount>), ProblemDetails> {
    let mut first_deficit: Option<DatedAmount> = None;
    let mut minimum: Option<DatedAmount> = None;
    for point in daily_series {
        if point.balance.p50.currency != currency {
            return Err(invalid("Daily series currency mismatch"));
        }
        if !include(point.day) {
            continue;
        }
        let amount = point.balance.p50;
        if amount.minor < 0 && first_deficit.is_none() {
            first_deficit = Some(DatedAmount {
                day: point.day,
                amount,
            });
        }
        // Strict `<` preserves the earliest date when two days share the minimum.
        match minimum {
            Some(best) if amount.minor >= best.amount.minor => {}
            _ => {
                minimum = Some(DatedAmount {
                    day: point.day,
                    amount,
                });
            }
        }
    }
    Ok((first_deficit, minimum))
}

fn shortfall_of(
    first_deficit: Option<DatedAmount>,
    currency: CurrencyCode,
) -> Result<Option<WireMoney>, ProblemDetails> {
    first_deficit
        .map(|d| {
            let shortfall = i128::from(d.amount.minor)
                .checked_neg()
                .ok_or_else(|| invalid("First deficit shortfall overflows i64 representation"))?;
            Ok::<_, ProblemDetails>(WireMoney::new(
                i64::try_from(shortfall).map_err(invalid)?,
                currency,
            ))
        })
        .transpose()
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
    let mut minima = [i128::MAX; 3];
    let mut min_days = [None; 3];
    let mut gaps = [None; 3];
    let mut median_gap = None;
    for point in daily {
        if point.day <= as_of_day {
            continue;
        }
        let values = point.balance.minor();
        for i in 0..values.len() {
            if point.balance.p10.currency != currency
                || point.balance.p50.currency != currency
                || point.balance.p90.currency != currency
            {
                return Err(invalid("Forecast series currency mismatch"));
            }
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
    if min_days.iter().any(Option::is_none) {
        return Err(invalid("Forecast series has no dates after as_of_day"));
    }
    Ok((minima, min_days, gaps, median_gap))
}

fn series_header_mismatch(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.treasury.series_header_mismatch", detail.to_string())
        .with_status(409)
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
mod tests {
    use super::*;
    use crate::{
        forecast::{
            free_cash_b0::CashPosition,
            tax_piggy_bank::{OutflowKind, ScheduledOutflow},
        },
        payment_calendar::AccountRestriction,
        payment_request::PaymentRequestState,
    };
    use aifina_core::PrefixedUlid;

    type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn money(minor: i64) -> Check<Money> {
        Ok(Money::new(minor, CurrencyCode::RUB)?)
    }

    fn day(y: i16, m: i8, d: i8) -> Check<BusinessDate> {
        Ok(BusinessDate::new(y, m, d)?)
    }

    fn id(prefix: &str, n: u64) -> Check<PrefixedUlid> {
        Ok(PrefixedUlid::from_parts(prefix, 1, 0, n)?)
    }

    fn base_inputs(
        as_of: BusinessDate,
        opening_minor: i64,
        outflows: Vec<(u64, BusinessDate, i64)>,
        inflow_29: Option<i64>,
    ) -> Check<(OrgId, CashGapForecastQuery, ForecastInputs)> {
        let org = OrgId::from_parts(1, 0, 1);
        let q = CashGapForecastQuery {
            as_of_day: as_of,
            horizon_days: 30,
            currency: CurrencyCode::RUB,
        };
        let mut scheduled = Vec::with_capacity(outflows.len());
        for (n, due_day, minor) in outflows {
            scheduled.push(ScheduledOutflow {
                source_id: id("pay", n)?,
                due_day,
                outstanding: money(minor)?,
                kind: OutflowKind::Request(PaymentRequestState::ApprovedInCalendar),
            });
        }
        let mut receivables = Vec::new();
        if let Some(amount) = inflow_29 {
            receivables.push(super::super::ar_bayesian_scorer::Receivable {
                source_id: id("doc", 99)?,
                due_day: as_of,
                collection_day: day(2026, 12, 29)?,
                open: money(amount)?,
                collected: 20,
                missed: 0,
                recovery_rate_nano: 1_000_000_000,
                rounding: aifina_core::RoundingMode::HalfUp,
                art76: false,
                red_zsk: false,
            });
        }
        let inputs = ForecastInputs {
            org_id: org.clone(),
            as_of_day: as_of,
            accounts: vec![CashPosition {
                account_id: id("acc", 1)?,
                ledger_code: "51".into(),
                fin_cash_scope: true,
                restriction: AccountRestriction::Operating,
                balance: money(opening_minor)?,
                frozen: money(0)?,
            }],
            ens_credit: money(0)?,
            outflows: scheduled,
            receivables,
            acquiring: Default::default(),
            calendar: Default::default(),
            cover_options: Vec::new(),
        };
        Ok((org, q, inputs))
    }

    #[test]
    fn e7_separates_first_deficit_and_minimum_and_isolates_day_28_flow() -> Check {
        let as_of = day(2026, 12, 21)?;
        let d26 = day(2026, 12, 26)?;
        let d28 = day(2026, 12, 28)?;
        let d29 = day(2026, 12, 29)?;
        let (org, q, inputs) = base_inputs(
            as_of,
            42_000_000,
            vec![(1, d26, 44_000_000), (2, d28, 10_000_000)],
            Some(23_000_000),
        )?;

        let (forecast, keys) =
            CashGapForecastEngine::project_with_key_dates(&org, &q, &inputs, money(10_000_000)?)?;

        assert_eq!(forecast.first_gap_days[1], Some(d26));
        assert_eq!(
            keys.first_deficit,
            Some(DatedAmount {
                day: d26,
                amount: WireMoney::new(-2_000_000, CurrencyCode::RUB),
            })
        );
        assert_eq!(
            keys.first_deficit_shortfall,
            Some(WireMoney::new(2_000_000, CurrencyCode::RUB))
        );
        assert_eq!(
            keys.minimum,
            Some(DatedAmount {
                day: d28,
                amount: WireMoney::new(-12_000_000, CurrencyCode::RUB),
            })
        );
        assert_eq!(
            keys.minimum_headroom,
            Some(WireMoney::new(-22_000_000, CurrencyCode::RUB))
        );
        assert!(keys.recommendation_allowed);
        assert_eq!(keys.actual_opening_negative, None);
        assert_eq!(keys.window_status, WindowStatus::Active);

        // Day 29 recovers to +110 000 RUB.
        let close_29 = forecast
            .daily_series
            .iter()
            .find(|p| p.day == d29)
            .ok_or("missing day 29")?;
        assert_eq!(close_29.balance.p50.minor, 11_000_000);

        // Day 28 drilldown contains ONLY -100 000 RUB, never the full week's -540 000 RUB.
        let day_28_flows: i64 = forecast
            .drilldown_trace
            .iter()
            .filter(|t| t.day == d28)
            .map(|t| t.contribution.p50.minor)
            .sum();
        assert_eq!(day_28_flows, -10_000_000);

        assert!(forecast.narrative_summary_ru.contains("2026-12-26"));
        assert!(forecast.narrative_summary_ru.contains("2026-12-28"));
        assert!(forecast.narrative_summary_ru.contains("2000000"));
        assert!(forecast.narrative_summary_ru.contains("-12000000"));
        Ok(())
    }

    #[test]
    fn e8_calm_ties_negative_opening_archive_empty_and_window_guards() -> Check {
        let as_of = day(2026, 12, 21)?;
        let d28 = day(2026, 12, 28)?;
        let (org, q, calm_inputs) =
            base_inputs(as_of, 42_000_000, vec![(1, d28, 32_000_000)], None)?;
        let (calm_forecast, calm_keys) = CashGapForecastEngine::project_with_key_dates(
            &org,
            &q,
            &calm_inputs,
            money(10_000_000)?,
        )?;
        assert_eq!(calm_keys.first_deficit, None);
        assert_eq!(calm_keys.first_deficit_shortfall, None);
        assert_eq!(
            calm_keys.minimum,
            Some(DatedAmount {
                day: d28,
                amount: WireMoney::new(10_000_000, CurrencyCode::RUB),
            })
        );
        // Zero headroom is boundary, not surplus, and no deficit recommendation is allowed.
        assert_eq!(
            calm_keys.minimum_headroom,
            Some(WireMoney::new(0, CurrencyCode::RUB))
        );
        assert!(!calm_keys.recommendation_allowed);

        // Equal minima on two days: pick the earliest date (d28, not d29 or later).
        let (org_t, q_t, tie_inputs) =
            base_inputs(as_of, 42_000_000, vec![(1, d28, 32_000_000)], None)?;
        let (_, tie_keys) =
            CashGapForecastEngine::project_with_key_dates(&org_t, &q_t, &tie_inputs, money(0)?)?;
        assert_eq!(tie_keys.minimum.map(|m| m.day), Some(d28));

        // Negative actual opening on as_of_day is shown separately from future first_deficit.
        let (org_n, q_n, neg_inputs) = base_inputs(as_of, -5_000_000, vec![], Some(10_000_000))?;
        let (neg_forecast, neg_keys) =
            CashGapForecastEngine::project_with_key_dates(&org_n, &q_n, &neg_inputs, money(0)?)?;
        assert_eq!(
            neg_keys.actual_opening_negative,
            Some(DatedAmount {
                day: as_of,
                amount: WireMoney::new(-5_000_000, CurrencyCode::RUB),
            })
        );
        // First future projected deficit is the first day strictly after as_of_day (Dec 22).
        assert_eq!(
            neg_keys.first_deficit,
            Some(DatedAmount {
                day: day(2026, 12, 22)?,
                amount: WireMoney::new(-5_000_000, CurrencyCode::RUB),
            })
        );
        assert!(neg_forecast.narrative_summary_ru.contains("отрицательный"));

        // Inverted period dates fail validation (422) for correction.
        let inverted = PeriodWindow::new(as_of, day(2026, 12, 30)?, day(2026, 12, 25)?);
        let err = inverted.err().ok_or("expected inverted period rejection")?;
        assert_eq!(err.status, 422);

        // Closed archive year is marked HistoricalArchive with recommendations disabled.
        let active_window = PeriodWindow::from_query(&q)?;
        let archive = CashGapForecastEngine::key_dates_p50(
            &calm_forecast,
            as_of,
            &active_window,
            money(10_000_000)?,
            true,
            None,
        )?;
        assert_eq!(archive.window_status, WindowStatus::HistoricalArchive);
        assert!(!archive.recommendation_allowed);

        // Empty future window produces Empty with None minimum (never fabricated zero).
        let empty_future = PeriodWindow::new(as_of, day(2027, 6, 1)?, day(2027, 6, 30)?)?;
        let empty = CashGapForecastEngine::key_dates_p50(
            &calm_forecast,
            as_of,
            &empty_future,
            money(10_000_000)?,
            false,
            Some(day(2026, 12, 15)?),
        )?;
        assert_eq!(empty.window_status, WindowStatus::Empty);
        assert_eq!(empty.minimum, None);
        assert_eq!(empty.minimum_headroom, None);
        assert!(!empty.recommendation_allowed);
        assert!(empty.statement_outside_window);
        assert_eq!(
            empty.reset_window,
            Some(PeriodWindow::default_window(as_of)?)
        );
        Ok(())
    }

    #[test]
    fn series_header_mismatch_halts_and_reconciled_retry_succeeds() -> Check {
        let as_of = day(2026, 12, 21)?;
        let d26 = day(2026, 12, 26)?;
        let d28 = day(2026, 12, 28)?;
        let (org, q, inputs) = base_inputs(
            as_of,
            42_000_000,
            vec![(1, d26, 44_000_000), (2, d28, 10_000_000)],
            Some(23_000_000),
        )?;
        let mut forecast = CashGapForecastEngine::project(&org, &q, &inputs)?;
        let window = PeriodWindow::from_query(&q)?;

        // Corrupt header minimum: must refuse with 409 and block recommendations.
        let orig_min = forecast.min_balance.p50;
        forecast.min_balance.p50 = WireMoney::new(-99_000_000, CurrencyCode::RUB);
        let err_min =
            CashGapForecastEngine::key_dates_p50(&forecast, as_of, &window, money(0)?, false, None)
                .err()
                .ok_or("expected min mismatch error")?;
        assert_eq!(err_min.status, 409);
        assert_eq!(err_min.code, "aifina.treasury.series_header_mismatch");
        forecast.min_balance.p50 = orig_min;

        // Corrupt header first_gap_days[1]: must also refuse with 409.
        let orig_gap = forecast.first_gap_days[1];
        forecast.first_gap_days[1] = Some(d28);
        let err_gap =
            CashGapForecastEngine::key_dates_p50(&forecast, as_of, &window, money(0)?, false, None)
                .err()
                .ok_or("expected first gap mismatch error")?;
        assert_eq!(err_gap.status, 409);
        assert_eq!(err_gap.code, "aifina.treasury.series_header_mismatch");

        // Retry after reloading the consistent snapshot succeeds.
        forecast.first_gap_days[1] = orig_gap;
        let ok = CashGapForecastEngine::key_dates_p50(
            &forecast,
            as_of,
            &window,
            money(10_000_000)?,
            false,
            None,
        )?;
        assert_eq!(ok.first_deficit.map(|d| d.day), Some(d26));
        assert_eq!(ok.minimum.map(|d| d.day), Some(d28));
        assert!(ok.recommendation_allowed);
        Ok(())
    }
}
