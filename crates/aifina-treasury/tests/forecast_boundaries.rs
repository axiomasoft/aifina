//! Independent cash paths and limits through the public forecast engine.
#![forbid(unsafe_code)]
#[path = "support/forecast.rs"]
mod fixtures;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, RoundingMode, WireMoney,
};
use aifina_treasury::{
    forecast::{
        CashGapForecastEngine, CashGapForecastQuery, ForecastInputs,
        ar_bayesian_scorer::{ArBayesianCollectionScorer, Receivable},
        b2c_projector::PendingSettlement,
        free_cash_b0::CashPosition,
        query::{Quantiles, WorkCalendar},
        tax_piggy_bank::{OutflowKind, ScheduledOutflow},
    },
    payment_calendar::AccountRestriction,
};
use fixtures::{cash, inputs, query};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[expect(
    clippy::expect_used,
    reason = "fixed valid document prefix and timestamp"
)]
fn id(n: u64) -> PrefixedUlid {
    PrefixedUlid::from_parts("doc", 1, 0, n).expect("fixed source")
}
#[expect(
    clippy::expect_used,
    reason = "fixed valid account prefix and timestamp"
)]
fn position(n: u64, balance: Money) -> CashPosition {
    CashPosition {
        account_id: PrefixedUlid::from_parts("acc", 1, 0, n).expect("fixed account"),
        ledger_code: "51".into(),
        fin_cash_scope: true,
        restriction: AccountRestriction::Operating,
        balance,
        frozen: cash(0),
    }
}
fn invoice(day: BusinessDate) -> Receivable {
    Receivable {
        source_id: id(1),
        due_day: day,
        collection_day: day,
        open: cash(100),
        collected: 2,
        missed: 0,
        recovery_rate_nano: 1_000_000_000,
        rounding: RoundingMode::HalfUp,
        art76: false,
        red_zsk: false,
    }
}
fn debit(n: u64, due_day: BusinessDate, outstanding: Money, kind: OutflowKind) -> ScheduledOutflow {
    ScheduledOutflow {
        source_id: id(n),
        due_day,
        outstanding,
        kind,
    }
}
fn check(q: Quantiles, expected: [i64; 3]) {
    assert_eq!(
        [q.p10, q.p50, q.p90],
        expected.map(|n| WireMoney::new(n, CurrencyCode::RUB))
    );
    assert!(q.p10.minor <= q.p50.minor && q.p50.minor <= q.p90.minor);
}
fn invalid(e: ProblemDetails) {
    assert_eq!(
        (e.code.as_str(), e.status),
        ("aifina.validation.invalid_payload", 422),
        "{e:?}"
    );
}

#[test]
fn portfolio_closes_minima_and_first_deficits() -> Test {
    // 10 opening levels x 10 payrolls x 10 collection dates, each at both horizons.
    let mut q = query()?;
    let day = |n| q.as_of_day.checked_add_days(n);
    for horizon in [30, 90] {
        q.horizon_days = horizon;
        let end = i32::from(horizon);
        for case in 0..1000 {
            let mut f = inputs(&q);
            let level = case / 100;
            let payroll = i64::from(case / 10 % 10) * 25;
            let collection = [0, 1, 2, 3, 4, 5, 8, 15, end, end + 1][(case % 10) as usize];
            let opening = [0, 0, 0, 25, 50, 75, 100, 125, 150, 175][level as usize];
            if level != 0 {
                let mut operating = position(1, cash(i64::from(level) * 25));
                operating.frozen = cash(50);
                f.accounts.push(operating);
                for (n, restriction, code) in [
                    (2, AccountRestriction::Earmarked(id(10)), "51"),
                    (3, AccountRestriction::IrrevocableDeposit(day(100)?), "51"),
                    (4, AccountRestriction::Operating, "57.03"),
                ] {
                    let mut blocked = position(n, cash(500 + i64::from(case)));
                    blocked.restriction = restriction;
                    blocked.ledger_code = code.into();
                    f.accounts.push(blocked);
                }
            }
            let mut ar = invoice(q.as_of_day);
            ar.collection_day = day(collection)?;
            f.receivables.push(ar);
            let mut upside = invoice(q.as_of_day);
            upside.source_id = id(2);
            upside.collected = 0;
            upside.collection_day = day(6)?;
            f.receivables.push(upside);
            f.outflows
                .push(debit(3, day(2)?, cash(payroll), OutflowKind::Payroll));
            f.outflows
                .push(debit(4, day(7)?, cash(90), OutflowKind::Contract));
            f.acquiring.clearing.push(PendingSettlement {
                source_id: id(5),
                value_day: day(1)?,
                net: cash(20),
            });
            f.acquiring.clearing.push(PendingSettlement {
                source_id: id(6),
                value_day: day(end + 1)?,
                net: cash(500),
            });
            let p = CashGapForecastEngine::project(&f.org_id, &q, &f)?;
            assert_eq!(p.free_cash_b0, WireMoney::new(opening, q.currency));
            assert_eq!(p.daily_series.len(), usize::from(horizon));
            let mut paths = [const { Vec::new() }; 3];
            for offset in 1..=end {
                // Friday cutoff, Saturday batch clears Monday. AR follows collection_day verbatim.
                let base = opening - payroll * i64::from(offset >= 2) + 20 * i64::from(offset >= 3)
                    - 90 * i64::from(offset >= 7);
                let median = base + 100 * i64::from(offset >= collection);
                let expected = [base, median, median + 100 * i64::from(offset >= 6)];
                let row = &p.daily_series[(offset - 1) as usize];
                assert_eq!(row.day, day(offset)?);
                check(row.balance, expected);
                for (path, v) in paths.iter_mut().zip(expected) {
                    path.push(v);
                }
            }
            check(
                p.min_balance,
                paths
                    .each_ref()
                    .map(|path| *path.iter().min().expect("nonempty horizon")),
            );
            for (path, gap) in paths.iter().zip(p.first_gap_days) {
                let expected = path
                    .iter()
                    .position(|v| *v < 0)
                    .map(|i| day(i as i32 + 1))
                    .transpose()?;
                assert_eq!(gap, expected, "case {case}");
            }
        }
    }
    Ok(())
}

#[test]
fn collection_thresholds_age_and_recovery() -> Test {
    let q = query()?;
    let mut r = invoice(q.as_of_day);
    let score = |r: &Receivable| ArBayesianCollectionScorer::score(&q, r);
    for (collected, missed, expect) in [
        (16, 1, [0, 100, 100]),
        (17, 1, [0, 100, 100]),
        (18, 1, [100; 3]),
        (8, 9, [0, 0, 100]),
        (9, 9, [0, 0, 100]),
        (10, 9, [0, 100, 100]),
        (1, 16, [0, 0, 100]),
        (1, 17, [0; 3]),
        (1, 18, [0; 3]),
    ] {
        r.collected = collected;
        r.missed = missed;
        check(score(&r)?, expect);
    }
    r.collected = 99;
    r.missed = 0;
    for (age, freeze, red, rate, expect) in [
        (45, false, false, 1_000_000_000, 100),
        (46, false, false, 1_000_000_000, 0),
        (180, false, false, 1_000_000_000, 0),
        (0, true, false, 1_000_000_000, 0),
        (0, false, true, 1_000_000_000, 0),
        (0, false, false, 0, 0),
        (0, false, false, 505_000_000, 51),
    ] {
        r.due_day = q.as_of_day.checked_add_days(-age)?;
        r.art76 = freeze;
        r.red_zsk = red;
        r.recovery_rate_nano = rate;
        check(score(&r)?, [expect; 3]);
    }
    r.recovery_rate_nano = 1_000_000_001;
    invalid(score(&r).expect_err("rate above one"));
    Ok(())
}

#[test]
fn card_sales_settle_after_sale_and_stop_at_horizon() -> Test {
    let q = query()?;
    let mut f = inputs(&q);
    let day = |n| q.as_of_day.checked_add_days(n);
    assert_eq!(WorkCalendar::default().payment_workday(day(1)?)?, day(3)?);
    f.calendar.overrides.insert(day(1)?, true);
    f.calendar.overrides.insert(day(3)?, false);
    for week in 1..=8 {
        f.acquiring
            .daily_sales
            .insert(day(1 - week * 7)?, cash(i64::from(week) * 10));
    }
    let p = CashGapForecastEngine::project(&f.org_id, &q, &f)?;
    // Final Saturday's proceeds settle on day 31.
    assert_eq!(p.drilldown_trace.len(), 4);
    for (row, n) in p.drilldown_trace.iter().zip([4, 10, 17, 24]) {
        assert_eq!((row.day, row.reason), (day(n)?, "weekday_card_sales"));
        check(row.contribution, [10, 40, 80]);
    }
    check(p.daily_series[29].balance, [40, 160, 320]);
    Ok(())
}

#[test]
fn credit_allocation_and_conflicting_sources() -> Test {
    let q = query()?;
    let day = |n| q.as_of_day.checked_add_days(n);
    let mut f = inputs(&q);
    f.ens_credit = cash(75);
    for (n, d, amount) in [(1, 4, 20), (3, 3, 60), (2, 3, 50)] {
        f.outflows
            .push(debit(n, day(d)?, cash(amount), OutflowKind::EnsTax));
    }
    let project = |f: &ForecastInputs| CashGapForecastEngine::project(&f.org_id, &q, f);
    let p = project(&f)?;
    assert_eq!(p.ens_upcoming_reserve, WireMoney::new(55, q.currency));
    assert_eq!(p.drilldown_trace.len(), 3);
    for (row, (n, d, amount)) in p
        .drilldown_trace
        .iter()
        .zip([(2, 3, 0), (3, 3, -35), (1, 4, -20)])
    {
        assert_eq!(
            (&row.source_id, row.day, row.reason),
            (&Some(id(n)), day(d)?, "ens_reserve")
        );
        check(row.contribution, [amount; 3]);
    }
    f.outflows
        .push(debit(2, day(7)?, cash(300), OutflowKind::Contract));
    invalid(project(&f).expect_err("conflicting source"));
    f.outflows.pop();
    f.outflows[0].outstanding.currency = CurrencyCode::EUR;
    invalid(project(&f).expect_err("mixed obligation"));
    f.outflows.clear();
    f.ens_credit.currency = CurrencyCode::EUR;
    invalid(project(&f).expect_err("mixed credit"));
    Ok(())
}

#[test]
fn restricted_cash_and_blocked_invoices_never_improve_the_path() -> Test {
    let q = query()?;
    for amount in [0, 1, 100_000, 999_999_999_999_999] {
        let mut f = inputs(&q);
        let mut restricted = position(1, cash(amount));
        restricted.restriction = AccountRestriction::Earmarked(id(3));
        f.accounts.push(restricted);
        for (n, art76, red_zsk) in [(1, true, false), (2, false, true)] {
            let mut r = invoice(q.as_of_day);
            r.source_id = id(n);
            r.art76 = art76;
            r.red_zsk = red_zsk;
            r.open = cash(amount);
            r.collected = 99;
            f.receivables.push(r);
        }
        let p = CashGapForecastEngine::project(&f.org_id, &q, &f)?;
        for row in p.daily_series {
            check(row.balance, [0; 3]);
        }
        f.accounts[0].balance.currency = CurrencyCode::EUR;
        invalid(
            CashGapForecastEngine::project(&f.org_id, &q, &f).expect_err("mixed restricted cash"),
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Aggregate {
    Opening,
    Reserve,
    Closing,
}

#[test]
fn aggregate_limits_from_valid_postings() -> Test {
    use Aggregate::*;
    let q = query()?;
    let day = q.as_of_day.checked_add_days(3)?;
    for (kind, limit) in [
        (Opening, i64::MAX),
        (Opening, i64::MIN),
        (Reserve, i64::MAX),
        (Closing, i64::MAX),
        (Closing, i64::MIN),
    ] {
        let mut f = inputs(&q);
        let mut remaining = i128::from(limit);
        let mut n = 0;
        for beyond in [false, true] {
            if beyond {
                remaining = i128::from(limit.signum());
            }
            while remaining != 0 {
                let part = remaining.clamp(-999_999_999_999_999, 999_999_999_999_999);
                remaining -= part;
                let amount = Money::new(i64::try_from(part)?, q.currency)?;
                n += 1;
                match kind {
                    Opening => f.accounts.push(position(n, amount)),
                    Reserve => f.outflows.push(debit(n, day, amount, OutflowKind::EnsTax)),
                    Closing if part < 0 => f.outflows.push(debit(
                        n,
                        day,
                        Money::new(-amount.minor, q.currency)?,
                        OutflowKind::Payroll,
                    )),
                    Closing => f.acquiring.clearing.push(PendingSettlement {
                        source_id: id(n),
                        value_day: day,
                        net: amount,
                    }),
                }
            }
            let result = CashGapForecastEngine::project(&f.org_id, &q, &f);
            if beyond {
                invalid(result.expect_err("one beyond i64"));
                continue;
            }
            let p = result?;
            let (opening, reserve, close) = match kind {
                Opening => (limit, 0, limit),
                Reserve => (0, i64::MAX, -i64::MAX),
                Closing => (0, 0, limit),
            };
            assert_eq!(p.free_cash_b0, WireMoney::new(opening, q.currency));
            assert_eq!(p.ens_upcoming_reserve, WireMoney::new(reserve, q.currency));
            check(p.daily_series[1].balance, [opening; 3]);
            check(p.daily_series[2].balance, [close; 3]);
            check(p.min_balance, [opening.min(close); 3]);
            if matches!(kind, Opening) && limit == i64::MAX {
                // Only P90 overflows. Median and P10 remain representable.
                let mut ar = invoice(day);
                ar.collected = 0;
                ar.open = cash(1);
                f.receivables.push(ar);
                invalid(
                    CashGapForecastEngine::project(&f.org_id, &q, &f).expect_err("upper decile"),
                );
                f.receivables.clear();
            }
        }
    }
    Ok(())
}
