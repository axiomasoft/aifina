//! Separated first-deficit and minimum key dates and strict daily series verification.
use super::super::query::{CashGapForecast, CashGapForecastQuery, ForecastDay};
use crate::bdds_guard::invalid;
use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, WireMoney};
use serde::Serialize;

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

pub(super) fn compute_key_dates_p50(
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
    if buffer.currency != currency || buffer.minor < 0 {
        return Err(invalid(
            "Protective buffer must be non-negative and match forecast currency",
        ));
    }
    let _verified = verify_header_inner(
        &forecast.daily_series,
        as_of_day,
        None,
        currency,
        forecast.free_cash_b0,
        forecast.min_balance.p50,
        forecast.first_gap_days[1],
    )?;
    let actual_opening_negative = negative_opening(as_of_day, forecast.free_cash_b0);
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
    let recommendation_allowed = window_status == WindowStatus::Active && first_deficit.is_some();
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

pub(super) fn verify_header_inner(
    daily_series: &[ForecastDay],
    as_of_day: BusinessDate,
    expected_horizon: Option<u8>,
    currency: CurrencyCode,
    actual_opening: WireMoney,
    header_min_p50: WireMoney,
    header_first_gap_p50: Option<BusinessDate>,
) -> Result<ScenarioKeyDates, ProblemDetails> {
    if actual_opening.currency != currency || header_min_p50.currency != currency {
        return Err(invalid("Forecast series/header currency mismatch"));
    }
    let opening_neg = negative_opening(as_of_day, actual_opening);
    if daily_series.is_empty() {
        if header_first_gap_p50.is_some() || header_min_p50.minor != 0 {
            return Err(series_header_mismatch(
                "Empty daily series conflicts with forecast header; reload full snapshot",
            ));
        }
        return Ok(empty_key_dates(currency, opening_neg));
    }
    validate_daily_sequence(daily_series, as_of_day, expected_horizon, currency)
        .map_err(series_header_mismatch)?;
    let (first_deficit, minimum) = scan_p50_extrema(daily_series, currency, |day| day > as_of_day)?;
    let recomputed_gap_day = first_deficit.map(|d| d.day);
    if recomputed_gap_day != header_first_gap_p50 {
        return Err(series_header_mismatch(format!(
            "first_gap_p50_day mismatch: header={header_first_gap_p50:?}, series={recomputed_gap_day:?}; reload full snapshot"
        )));
    }
    let min_point = minimum.ok_or_else(|| {
        series_header_mismatch("Series has no days after as_of_day; reload full snapshot")
    })?;
    if min_point.amount.minor != header_min_p50.minor {
        return Err(series_header_mismatch(format!(
            "min_balance.p50 mismatch: header={}, series={}; reload full snapshot",
            header_min_p50.minor, min_point.amount.minor
        )));
    }
    Ok(ScenarioKeyDates {
        first_deficit,
        first_deficit_shortfall: shortfall_of(first_deficit, currency)?,
        minimum: Some(min_point),
        window_status: WindowStatus::Active,
        recommendation_allowed: first_deficit.is_some(),
        ..empty_key_dates(currency, opening_neg)
    })
}

pub(super) fn validate_daily_sequence(
    daily_series: &[ForecastDay],
    as_of_day: BusinessDate,
    expected_horizon: Option<u8>,
    currency: CurrencyCode,
) -> Result<(), String> {
    match expected_horizon {
        Some(h) if !matches!(h, 30 | 90) || daily_series.len() != usize::from(h) => {
            return Err(format!(
                "Daily series length {} does not cover horizon {h}",
                daily_series.len()
            ));
        }
        None if !matches!(daily_series.len(), 30 | 90) => {
            return Err(format!(
                "Daily series length {} does not match a full 30 or 90 day horizon",
                daily_series.len()
            ));
        }
        _ => {}
    }
    let mut expected = as_of_day
        .checked_add_days(1)
        .map_err(|e| format!("Invalid forecast start date: {e}"))?;
    for (idx, point) in daily_series.iter().enumerate() {
        if point.balance.p50.currency != currency {
            return Err(format!("Daily series currency mismatch at index {idx}"));
        }
        if point.day != expected {
            return Err(format!(
                "Non-contiguous or out-of-order daily series at index {idx}: expected {expected}, got {}",
                point.day
            ));
        }
        expected = expected
            .checked_add_days(1)
            .map_err(|e| format!("Date overflow in daily series at index {idx}: {e}"))?;
    }
    Ok(())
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
        if minimum.is_none_or(|best| amount.minor < best.amount.minor) {
            minimum = Some(DatedAmount {
                day: point.day,
                amount,
            });
        }
    }
    Ok((first_deficit, minimum))
}

fn negative_opening(as_of_day: BusinessDate, opening: WireMoney) -> Option<DatedAmount> {
    (opening.minor < 0).then_some(DatedAmount {
        day: as_of_day,
        amount: opening,
    })
}

fn empty_key_dates(
    currency: CurrencyCode,
    actual_opening_negative: Option<DatedAmount>,
) -> ScenarioKeyDates {
    ScenarioKeyDates {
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
    }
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

fn series_header_mismatch(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.treasury.series_header_mismatch", detail.to_string())
        .with_status(409)
}
