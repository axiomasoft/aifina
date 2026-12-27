//! Cash measures for the owner's overview, derived from one cash gap forecast.
use super::{
    CashGapForecastEngine, CashGapForecastQuery, ForecastInputs,
    free_cash_b0::{FreeCashB0Calculator, OpeningBreakdown},
    query::CashGapForecast,
};
use crate::bdds_guard::invalid;
use aifina_core::{BusinessDate, CurrencyCode, Money, OrgId, ProblemDetails, WireMoney};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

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

/// Reconciled components separating opening restrictions, reserves and protective buffer headroom.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReserveBufferSummary {
    /// Last actual value date of the forecast.
    pub as_of_day: BusinessDate,
    /// Reporting currency shared by every amount.
    pub currency: CurrencyCode,
    /// Book cash across accounts inside the financial cash scope.
    pub gross_opening: WireMoney,
    /// Restricted accounts and active debits freezes subtracted once from `gross_opening`.
    pub restricted_amount: WireMoney,
    /// Available starting balance (`gross_opening - restricted_amount`, i.e. `free_cash_b0`).
    pub opening_available: WireMoney,
    /// Protected payroll outflows scheduled inside the horizon (non-negative).
    pub protected_payroll: WireMoney,
    /// Unfunded tax reserve already included inside the projected outflows (non-negative).
    pub tax_reserve: WireMoney,
    /// Cash remaining after protected payroll and tax reserve (never used as series opening).
    pub free_after_reserves: WireMoney,
    /// Lowest projected median daily closing balance inside the horizon.
    pub forecast_minimum: WireMoney,
    /// First date reaching `forecast_minimum` (earliest date wins on ties).
    pub minimum_date: Option<BusinessDate>,
    /// Non-negative protective cash threshold.
    pub buffer: WireMoney,
    /// Signed deviation from `buffer` (`forecast_minimum - buffer`); zero is not surplus.
    pub headroom: WireMoney,
    /// Cash addition needed to stay at or above `buffer` (`max(0, buffer - forecast_minimum)`).
    pub required_top_up: WireMoney,
    /// True when near-term tax obligations exceed cash after protected payroll.
    pub tax_reserve_short: bool,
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

/// Project the forecast and return reconciled opening, reserve and buffer-headroom components.
///
/// Halts with `409 aifina.treasury.double_deduction_detected` if restrictions or tax reserves
/// appear to be subtracted twice.
pub fn owner_liquidity_with_buffer(
    org: &OrgId,
    query: &CashGapForecastQuery,
    inputs: &ForecastInputs,
    buffer: Money,
) -> Result<ReserveBufferSummary, ProblemDetails> {
    if buffer.currency != query.currency {
        return Err(invalid("Protective buffer currency mismatch"));
    }
    if buffer.minor < 0 {
        return Err(invalid("Protective buffer must be non-negative"));
    }
    let opening = FreeCashB0Calculator::breakdown(query, &inputs.accounts)?;
    let forecast = CashGapForecastEngine::project(org, query, inputs)?;
    evaluate_buffer(query.as_of_day, &opening, &forecast, buffer)
}

/// Compute reconciled reserve and protective buffer headroom from a verified opening and forecast.
pub fn evaluate_buffer(
    as_of_day: BusinessDate,
    opening: &OpeningBreakdown,
    forecast: &CashGapForecast,
    buffer: Money,
) -> Result<ReserveBufferSummary, ProblemDetails> {
    let currency = forecast.free_cash_b0.currency;
    if buffer.currency != currency {
        return Err(invalid("Protective buffer currency mismatch"));
    }
    if buffer.minor < 0 {
        return Err(invalid("Protective buffer must be non-negative"));
    }
    opening.verify_opening(forecast.free_cash_b0)?;

    let mut seen_tax_sources = BTreeSet::new();
    let mut tax_from_trace = 0_i128;
    let mut protected_payroll = 0_i128;
    let mut daily_flows: BTreeMap<BusinessDate, i128> = BTreeMap::new();
    for entry in &forecast.drilldown_trace {
        if entry.contribution.p50.currency != currency {
            return Err(invalid("Trace currency mismatch"));
        }
        if entry.day > as_of_day {
            let slot = daily_flows.entry(entry.day).or_insert(0);
            *slot = slot
                .checked_add(i128::from(entry.contribution.p50.minor))
                .ok_or_else(|| invalid("Daily flow reconciliation overflow"))?;
        }
        match entry.reason {
            "ens_reserve" => {
                if let Some(id) = entry.source_id.as_ref()
                    && !seen_tax_sources.insert(id.as_str())
                {
                    return Err(double_deduction(format!(
                        "Duplicate ens_reserve deduction for source {id} (opening={}, tax_reserve={})",
                        opening.free_cash_b0.minor, forecast.ens_upcoming_reserve.minor
                    )));
                }
                tax_from_trace -= i128::from(entry.contribution.p50.minor);
            }
            "payroll" => {
                protected_payroll -= i128::from(entry.contribution.p50.minor);
            }
            _ => {}
        }
    }
    if tax_from_trace != i128::from(forecast.ens_upcoming_reserve.minor) {
        return Err(double_deduction(format!(
            "Tax reserve trace mismatch: trace={tax_from_trace}, reserve={}",
            forecast.ens_upcoming_reserve.minor
        )));
    }

    let mut running = i128::from(opening.free_cash_b0.minor);
    let mut prev_day = as_of_day;
    let mut flow_iter = daily_flows.into_iter().peekable();
    let (minimum_date, series_min) = forecast.daily_series.iter().try_fold(
        (None, None::<i128>),
        |(min_day, min_val), point| {
            if point.balance.p50.currency != currency {
                return Err(invalid("Daily series currency mismatch"));
            }
            if point.day <= prev_day {
                return Err(invalid(
                    "Daily series dates must strictly increase after as_of_day",
                ));
            }
            while let Some((_flow_day, delta)) = flow_iter.next_if(|(d, _)| *d <= point.day) {
                running = running
                    .checked_add(delta)
                    .ok_or_else(|| invalid("Daily closing reconciliation overflow"))?;
            }
            let reported = i128::from(point.balance.p50.minor);
            if reported != running {
                return Err(double_deduction(format!(
                    "Daily closing mismatch on {}: expected_close={running}, reported_close={reported}, opening={}, tax_reserve={}",
                    point.day, opening.free_cash_b0.minor, forecast.ens_upcoming_reserve.minor
                )));
            }
            prev_day = point.day;
            Ok::<_, ProblemDetails>(match min_val {
                Some(best) if reported >= best => (min_day, Some(best)),
                _ => (Some(point.day), Some(reported)),
            })
        },
    )?;
    if forecast.daily_series.is_empty() && flow_iter.peek().is_some() {
        return Err(double_deduction(
            "Daily series is empty while trace contains projected flows".to_owned(),
        ));
    }
    if let Some(actual_min) = series_min
        && actual_min != i128::from(forecast.min_balance.p50.minor)
    {
        return Err(double_deduction(format!(
            "Forecast minimum mismatch: series_min={actual_min}, reported_min={}",
            forecast.min_balance.p50.minor
        )));
    }

    let (free_after_reserves, tax_reserve_short) = liquidity(as_of_day, forecast)?;
    let headroom_minor = i128::from(forecast.min_balance.p50.minor) - i128::from(buffer.minor);
    let required_top_up_minor = (-headroom_minor).max(0);
    let wire = |n: i128| {
        Ok::<_, ProblemDetails>(WireMoney::new(i64::try_from(n).map_err(invalid)?, currency))
    };

    Ok(ReserveBufferSummary {
        as_of_day,
        currency,
        gross_opening: opening.gross_in_scope,
        restricted_amount: opening.restricted_total,
        opening_available: opening.free_cash_b0,
        protected_payroll: wire(protected_payroll)?,
        tax_reserve: forecast.ens_upcoming_reserve,
        free_after_reserves,
        forecast_minimum: forecast.min_balance.p50,
        minimum_date,
        buffer: WireMoney::new(buffer.minor, currency),
        headroom: wire(headroom_minor)?,
        required_top_up: wire(required_top_up_minor)?,
        tax_reserve_short,
    })
}

fn double_deduction(detail: String) -> ProblemDetails {
    ProblemDetails::from_code("aifina.treasury.double_deduction_detected", detail).with_status(409)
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

    fn money(minor: i64) -> Money {
        Money::new(minor, CurrencyCode::RUB).expect("valid money")
    }

    fn id(prefix: &str, n: u64) -> PrefixedUlid {
        PrefixedUlid::from_parts(prefix, 1, 0, n).expect("valid ulid")
    }

    fn e6_inputs(outflow_supplier_minor: i64) -> (OrgId, CashGapForecastQuery, ForecastInputs) {
        let org = OrgId::from_parts(1, 0, 1);
        let as_of_day = BusinessDate::new(2026, 12, 21).expect("valid date");
        let due = BusinessDate::new(2026, 12, 28).expect("valid date");
        let q = CashGapForecastQuery {
            as_of_day,
            horizon_days: 30,
            currency: CurrencyCode::RUB,
        };
        let inputs = ForecastInputs {
            org_id: org.clone(),
            as_of_day,
            accounts: vec![CashPosition {
                account_id: id("acc", 1),
                ledger_code: "51".into(),
                fin_cash_scope: true,
                restriction: AccountRestriction::Operating,
                balance: money(47_000_000),
                frozen: money(5_000_000),
            }],
            ens_credit: money(0),
            outflows: vec![
                ScheduledOutflow {
                    source_id: id("tax", 1),
                    due_day: due,
                    outstanding: money(18_000_000),
                    kind: OutflowKind::EnsTax,
                },
                ScheduledOutflow {
                    source_id: id("pay", 1),
                    due_day: due,
                    outstanding: money(outflow_supplier_minor),
                    kind: OutflowKind::Request(PaymentRequestState::ApprovedInCalendar),
                },
            ],
            receivables: Vec::new(),
            acquiring: Default::default(),
            calendar: Default::default(),
            cover_options: Vec::new(),
        };
        (org, q, inputs)
    }

    #[test]
    fn e6_opening_reserves_minimum_and_buffer_headroom_without_double_tax_deduction() {
        let (org, q, inputs) = e6_inputs(36_000_000);
        let summary = owner_liquidity_with_buffer(&org, &q, &inputs, money(10_000_000))
            .expect("buffer summary");
        assert_eq!(summary.gross_opening.minor, 47_000_000);
        assert_eq!(summary.restricted_amount.minor, 5_000_000);
        assert_eq!(summary.opening_available.minor, 42_000_000);
        assert_eq!(summary.protected_payroll.minor, 0);
        assert_eq!(summary.tax_reserve.minor, 18_000_000);
        assert_eq!(summary.free_after_reserves.minor, 24_000_000);
        assert_eq!(summary.forecast_minimum.minor, -12_000_000);
        assert_eq!(summary.minimum_date, BusinessDate::new(2026, 12, 28).ok());
        assert_eq!(summary.buffer.minor, 10_000_000);
        assert_eq!(summary.headroom.minor, -22_000_000);
        assert_eq!(summary.required_top_up.minor, 22_000_000);

        // Existing owner_liquidity() contract stays identical.
        let legacy = owner_liquidity(&org, &q, &inputs).expect("legacy liquidity");
        assert_eq!(legacy.free_cash.minor, 24_000_000);
        assert_eq!(legacy.tax_reserve.minor, 18_000_000);
        assert_eq!(legacy.forecast_minimum.minor, -12_000_000);

        // E8 calm boundary: total outflows 320 000 = 180 000 tax + 140 000 supplier -> min 100 000, headroom 0.
        let (org2, q2, calm_inputs) = e6_inputs(14_000_000);
        let calm = owner_liquidity_with_buffer(&org2, &q2, &calm_inputs, money(10_000_000))
            .expect("calm summary");
        assert_eq!(calm.forecast_minimum.minor, 10_000_000);
        assert_eq!(calm.headroom.minor, 0);
        assert_eq!(calm.required_top_up.minor, 0);
    }

    #[test]
    fn rejects_double_deduction_negative_buffer_and_wrong_org() {
        let (org, q, inputs) = e6_inputs(36_000_000);
        let opening = FreeCashB0Calculator::breakdown(&q, &inputs.accounts).expect("opening");
        let mut forecast = CashGapForecastEngine::project(&org, &q, &inputs).expect("forecast");

        // Inject a double-deducted minimum (-300 000 = -120 000 - 180 000 tax again).
        let orig_min = forecast.min_balance.p50;
        forecast.min_balance.p50 = WireMoney::new(-30_000_000, CurrencyCode::RUB);
        let err = evaluate_buffer(q.as_of_day, &opening, &forecast, money(10_000_000))
            .expect_err("double-deducted min rejected");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.treasury.double_deduction_detected");
        forecast.min_balance.p50 = orig_min;

        // Consistently subtract 180 000 from BOTH daily_series (on/after Dec 28) AND min_balance.p50
        // while keeping drilldown_trace intact: independent daily-close reconciliation MUST reject.
        let dec28 = BusinessDate::new(2026, 12, 28).expect("valid date");
        for point in &mut forecast.daily_series {
            if point.day >= dec28 {
                point.balance.p50 =
                    WireMoney::new(point.balance.p50.minor - 18_000_000, CurrencyCode::RUB);
            }
        }
        forecast.min_balance.p50 = WireMoney::new(-30_000_000, CurrencyCode::RUB);
        let err_consistent = evaluate_buffer(q.as_of_day, &opening, &forecast, money(10_000_000))
            .expect_err("consistently double-deducted series and min rejected");
        assert_eq!(err_consistent.status, 409);
        assert_eq!(
            err_consistent.code,
            "aifina.treasury.double_deduction_detected"
        );
        assert!(err_consistent.detail.contains("-12000000"));
        assert!(err_consistent.detail.contains("-30000000"));
        for point in &mut forecast.daily_series {
            if point.day >= dec28 {
                point.balance.p50 =
                    WireMoney::new(point.balance.p50.minor + 18_000_000, CurrencyCode::RUB);
            }
        }
        forecast.min_balance.p50 = orig_min;

        // Inject a double-deducted opening (370 000 instead of 420 000).
        forecast.free_cash_b0 = WireMoney::new(37_000_000, CurrencyCode::RUB);
        let err_open = evaluate_buffer(q.as_of_day, &opening, &forecast, money(10_000_000))
            .expect_err("double-deducted opening rejected");
        assert_eq!(err_open.status, 409);
        assert_eq!(err_open.code, "aifina.treasury.double_deduction_detected");

        // Retry with reconciled forecast succeeds.
        forecast.free_cash_b0 = WireMoney::new(42_000_000, CurrencyCode::RUB);
        let ok = evaluate_buffer(q.as_of_day, &opening, &forecast, money(10_000_000))
            .expect("reconciled retry");
        assert_eq!(ok.headroom.minor, -22_000_000);

        // Negative buffer and foreign org fail closed (422).
        let neg =
            owner_liquidity_with_buffer(&org, &q, &inputs, money(-1)).expect_err("negative buffer");
        assert_eq!(neg.status, 422);
        let foreign = owner_liquidity_with_buffer(
            &OrgId::from_parts(1, 0, 99),
            &q,
            &inputs,
            money(10_000_000),
        )
        .expect_err("foreign org");
        assert_eq!(foreign.status, 422);
    }
}
