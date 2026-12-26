//! Unit tests for separated first-deficit and minimum dates and strict series checks.
use super::*;
use crate::{
    forecast::{
        free_cash_b0::CashPosition,
        tax_piggy_bank::{OutflowKind, ScheduledOutflow},
    },
    payment_calendar::AccountRestriction,
    payment_request::PaymentRequestState,
};
use aifina_core::{PrefixedUlid, canonicalize_jcs_string};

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
    inflows: Vec<(u64, BusinessDate, i64)>,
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
    let mut receivables = Vec::with_capacity(inflows.len());
    for (n, collection_day, amount) in inflows {
        receivables.push(super::super::ar_bayesian_scorer::Receivable {
            source_id: id("doc", n)?,
            due_day: as_of,
            collection_day,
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

fn close_on(fc: &CashGapForecast, target: BusinessDate) -> Option<i64> {
    fc.daily_series
        .iter()
        .find(|p| p.day == target)
        .map(|p| p.balance.p50.minor)
}

fn e7_fixture() -> Check<(OrgId, CashGapForecastQuery, ForecastInputs)> {
    let as_of = day(2026, 12, 21)?;
    base_inputs(
        as_of,
        42_000_000,
        vec![
            (1, day(2026, 12, 26)?, 44_000_000),
            (2, day(2026, 12, 28)?, 10_000_000),
        ],
        vec![(99, day(2026, 12, 29)?, 23_000_000)],
    )
}

#[test]
fn e7_separates_first_deficit_and_minimum_and_isolates_day_28_flow() -> Check {
    let d26 = day(2026, 12, 26)?;
    let d28 = day(2026, 12, 28)?;
    let d29 = day(2026, 12, 29)?;
    let (org, q, inputs) = e7_fixture()?;

    let (forecast, keys) =
        CashGapForecastEngine::project_with_key_dates(&org, &q, &inputs, money(10_000_000)?)?;

    assert_eq!(forecast.daily_series.len(), 30);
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
    let d24 = day(2026, 12, 24)?;
    let d25 = day(2026, 12, 25)?;
    let d28 = day(2026, 12, 28)?;

    let (org, q, calm_inputs) = base_inputs(as_of, 42_000_000, vec![(1, d28, 32_000_000)], vec![])?;
    let (calm_forecast, calm_keys) =
        CashGapForecastEngine::project_with_key_dates(&org, &q, &calm_inputs, money(10_000_000)?)?;
    assert_eq!(calm_keys.first_deficit, None);
    assert_eq!(calm_keys.first_deficit_shortfall, None);
    assert_eq!(
        calm_keys.minimum,
        Some(DatedAmount {
            day: d28,
            amount: WireMoney::new(10_000_000, CurrencyCode::RUB),
        })
    );
    assert_eq!(
        calm_keys.minimum_headroom,
        Some(WireMoney::new(0, CurrencyCode::RUB))
    );
    assert!(!calm_keys.recommendation_allowed);

    // Two distinct equal minima dips (Dec 24 and Dec 28, separated by Dec 25 recovery): pick Dec 24.
    let (org_t, q_t, tie_inputs) = base_inputs(
        as_of,
        42_000_000,
        vec![(1, d24, 32_000_000), (2, d28, 15_000_000)],
        vec![(10, d25, 15_000_000)],
    )?;
    let (tie_fc, tie_keys) =
        CashGapForecastEngine::project_with_key_dates(&org_t, &q_t, &tie_inputs, money(0)?)?;
    assert_eq!(close_on(&tie_fc, d24), Some(10_000_000));
    assert_eq!(close_on(&tie_fc, d25), Some(25_000_000));
    assert_eq!(close_on(&tie_fc, d28), Some(10_000_000));
    assert_eq!(tie_keys.minimum.map(|m| m.day), Some(d24));

    // Negative actual opening on as_of_day is shown separately from future first_deficit.
    let (org_n, q_n, neg_inputs) = base_inputs(
        as_of,
        -5_000_000,
        vec![],
        vec![(99, day(2026, 12, 29)?, 10_000_000)],
    )?;
    let (neg_forecast, neg_keys) =
        CashGapForecastEngine::project_with_key_dates(&org_n, &q_n, &neg_inputs, money(0)?)?;
    assert_eq!(
        neg_keys.actual_opening_negative,
        Some(DatedAmount {
            day: as_of,
            amount: WireMoney::new(-5_000_000, CurrencyCode::RUB),
        })
    );
    assert_eq!(
        neg_keys.first_deficit,
        Some(DatedAmount {
            day: day(2026, 12, 22)?,
            amount: WireMoney::new(-5_000_000, CurrencyCode::RUB),
        })
    );
    assert!(neg_forecast.narrative_summary_ru.contains("отрицательный"));

    // Inverted period dates fail validation (422) for correction.
    let err = PeriodWindow::new(as_of, day(2026, 12, 30)?, day(2026, 12, 25)?)
        .err()
        .ok_or("expected inverted period rejection")?;
    assert_eq!(err.status, 422);

    // Closed historical archive period (real 2025 dates, strictly before current date).
    let archive_as_of = day(2025, 12, 1)?;
    let (org_a, q_a, archive_inputs) = base_inputs(
        archive_as_of,
        42_000_000,
        vec![(1, day(2025, 12, 10)?, 50_000_000)],
        vec![],
    )?;
    let archive_fc = CashGapForecastEngine::project(&org_a, &q_a, &archive_inputs)?;
    let archive_win = PeriodWindow::from_query(&q_a)?;
    let archive = CashGapForecastEngine::key_dates_p50(
        &archive_fc,
        archive_as_of,
        &archive_win,
        money(10_000_000)?,
        true,
        None,
    )?;
    assert_eq!(archive.window_status, WindowStatus::HistoricalArchive);
    assert_eq!(
        archive.first_deficit.map(|d| d.day),
        Some(day(2025, 12, 10)?)
    );
    assert!(!archive.recommendation_allowed);

    // Valid empty future user window over a full 30-day series: no fabricated zero.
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
fn series_integrity_rejects_gaps_duplicates_permutations_and_contradicting_empty() -> Check {
    let as_of = day(2026, 12, 21)?;
    let d26 = day(2026, 12, 26)?;
    let d28 = day(2026, 12, 28)?;
    let (org, q, inputs) = e7_fixture()?;
    let full = CashGapForecastEngine::project(&org, &q, &inputs)?;
    let window = PeriodWindow::from_query(&q)?;
    let zero_rub = WireMoney::new(0, CurrencyCode::RUB);

    let assert_409 = |res: Result<ScenarioKeyDates, ProblemDetails>, label: &str| -> Check {
        let err = res
            .err()
            .ok_or_else(|| format!("expected 409 for {label}"))?;
        assert_eq!(err.status, 409, "{label}: {err:?}");
        assert_eq!(
            err.code, "aifina.treasury.series_header_mismatch",
            "{label}: {err:?}"
        );
        Ok(())
    };

    let clone_series = |src: &[ForecastDay]| -> Vec<ForecastDay> {
        src.iter()
            .map(|p| ForecastDay {
                day: p.day,
                balance: Quantiles {
                    p10: p.balance.p10,
                    p50: p.balance.p50,
                    p90: p.balance.p90,
                },
            })
            .collect()
    };

    // 1. Gap (missing calendar day).
    let mut gapped = clone_series(&full.daily_series);
    gapped.remove(5);
    assert_409(
        CashGapForecastEngine::verify_series_header(
            &gapped,
            as_of,
            CurrencyCode::RUB,
            full.free_cash_b0,
            full.min_balance.p50,
            full.first_gap_days[1],
        ),
        "missing day gap",
    )?;

    // 2. Duplicate date (same length 30, one day duplicated and one dropped).
    let mut dup = clone_series(&full.daily_series);
    dup[6].day = dup[5].day;
    assert_409(
        CashGapForecastEngine::verify_series_header(
            &dup,
            as_of,
            CurrencyCode::RUB,
            full.free_cash_b0,
            full.min_balance.p50,
            full.first_gap_days[1],
        ),
        "duplicate day",
    )?;

    // 3. Permutation / out-of-order dates (including swapped equal minima).
    let mut swapped = clone_series(&full.daily_series);
    swapped.swap(6, 7);
    assert_409(
        CashGapForecastEngine::verify_series_header(
            &swapped,
            as_of,
            CurrencyCode::RUB,
            full.free_cash_b0,
            full.min_balance.p50,
            full.first_gap_days[1],
        ),
        "permuted dates",
    )?;

    // 4. Leading gap (starts after as_of_day + 1).
    let mut leading = clone_series(&full.daily_series);
    leading.remove(0);
    assert_409(
        CashGapForecastEngine::verify_series_header(
            &leading,
            as_of,
            CurrencyCode::RUB,
            full.free_cash_b0,
            full.min_balance.p50,
            full.first_gap_days[1],
        ),
        "leading gap",
    )?;

    // 5. Truncated horizon (4 days instead of 30) and 30-day series checked as 90-day horizon.
    assert_409(
        CashGapForecastEngine::verify_series_header(
            &full.daily_series[..4],
            as_of,
            CurrencyCode::RUB,
            full.free_cash_b0,
            full.min_balance.p50,
            full.first_gap_days[1],
        ),
        "truncated 4-day series",
    )?;
    assert_409(
        CashGapForecastEngine::verify_series_header_for_horizon(
            &full.daily_series,
            as_of,
            90,
            CurrencyCode::RUB,
            full.free_cash_b0,
            full.min_balance.p50,
            full.first_gap_days[1],
        ),
        "horizon 30 vs 90 mismatch",
    )?;

    // 6. Empty series with contradicting headers (negative min, positive min, or non-empty first gap).
    for (label, hdr_min, hdr_gap) in [
        (
            "empty with negative min",
            WireMoney::new(-12_000_000, CurrencyCode::RUB),
            None,
        ),
        (
            "empty with positive min",
            WireMoney::new(10_000_000, CurrencyCode::RUB),
            None,
        ),
        ("empty with first gap", zero_rub, Some(d26)),
    ] {
        assert_409(
            CashGapForecastEngine::verify_series_header(
                &[],
                as_of,
                CurrencyCode::RUB,
                full.free_cash_b0,
                hdr_min,
                hdr_gap,
            ),
            label,
        )?;
    }

    // Empty series with neutral header (0, None) stays Empty without fake zero minimum.
    let empty_ok = CashGapForecastEngine::verify_series_header(
        &[],
        as_of,
        CurrencyCode::RUB,
        full.free_cash_b0,
        zero_rub,
        None,
    )?;
    assert_eq!(empty_ok.window_status, WindowStatus::Empty);
    assert_eq!(empty_ok.minimum, None);
    assert!(!empty_ok.recommendation_allowed);

    // 7. Corrupted header min and first_gap_days[1].
    let mut full = full;
    let orig_min = full.min_balance.p50;
    full.min_balance.p50 = WireMoney::new(-99_000_000, CurrencyCode::RUB);
    assert_409(
        CashGapForecastEngine::key_dates_p50(&full, as_of, &window, money(0)?, false, None),
        "corrupted header min",
    )?;
    full.min_balance.p50 = orig_min;
    let orig_gap = full.first_gap_days[1];
    full.first_gap_days[1] = Some(d28);
    assert_409(
        CashGapForecastEngine::key_dates_p50(&full, as_of, &window, money(0)?, false, None),
        "corrupted header first gap",
    )?;
    full.first_gap_days[1] = orig_gap;

    // 8. Retry on complete consistent snapshot succeeds.
    let ok = CashGapForecastEngine::key_dates_p50(
        &full,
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

#[test]
fn rollback_parity_legacy_project_matches_project_with_key_dates() -> Check {
    let (org, q, inputs) = e7_fixture()?;
    let legacy = CashGapForecastEngine::project(&org, &q, &inputs)?;
    let (new_fc, keys) =
        CashGapForecastEngine::project_with_key_dates(&org, &q, &inputs, money(10_000_000)?)?;
    assert_eq!(
        canonicalize_jcs_string(&legacy)?,
        canonicalize_jcs_string(&new_fc)?
    );
    assert_eq!(legacy.first_gap_days[1], keys.first_deficit.map(|d| d.day));
    assert_eq!(Some(legacy.min_balance.p50), keys.minimum.map(|d| d.amount));
    Ok(())
}
