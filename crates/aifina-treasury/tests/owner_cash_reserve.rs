//! One credit pool, protected payroll and the inclusive three-day warning window.
use aifina_core::{BusinessDate, CurrencyCode, OrgId, PrefixedUlid, WireMoney};
use aifina_treasury::{
    forecast::{
        CashGapForecastEngine, CashGapForecastQuery, ForecastInputs,
        free_cash_b0::CashPosition,
        owner_liquidity,
        owner_liquidity::liquidity,
        tax_piggy_bank::{OutflowKind, ScheduledOutflow},
    },
    payment_calendar::AccountRestriction,
};
#[path = "support/forecast.rs"]
mod fixtures;
use fixtures::cash;
type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn snapshot() -> Check<(CashGapForecastQuery, ForecastInputs)> {
    let q = CashGapForecastQuery {
        as_of_day: BusinessDate::new(2026, 5, 4)?,
        ..fixtures::query()?
    };
    let mut inputs = fixtures::inputs(&q);
    for (id, restriction, balance) in [
        (1, AccountRestriction::Operating, 35),
        (
            2,
            AccountRestriction::Earmarked(PrefixedUlid::from_parts("ctr", 1, 0, 1)?),
            1_000_000,
        ),
    ] {
        inputs.accounts.push(CashPosition {
            account_id: PrefixedUlid::from_parts("acc", 1, 0, id)?,
            ledger_code: "51.01".into(),
            fin_cash_scope: true,
            restriction,
            balance: cash(balance),
            frozen: cash(5),
        });
    }
    use OutflowKind::{EnsTax, Payroll};
    // Neither input order nor source identity follows the tax deadlines.
    for (id, offset, kind, amount) in [
        (1, 4, EnsTax, 15),
        (2, 3, Payroll, 10),
        (3, 3, EnsTax, 30),
        (4, 1, EnsTax, 30),
    ] {
        inputs.outflows.push(ScheduledOutflow {
            source_id: PrefixedUlid::from_parts(
                if kind == Payroll { "pay" } else { "tax" },
                1,
                0,
                id,
            )?,
            due_day: q.as_of_day.checked_add_days(offset)?,
            kind,
            outstanding: cash(amount),
        });
    }
    Ok((q, inputs))
}

#[test]
fn credit_is_spent_once_before_the_owner_warning_is_evaluated() -> Check {
    let (q, mut inputs) = snapshot()?;
    let money = |n| WireMoney::new(n, CurrencyCode::RUB);
    // Credit, signed trace by due day, total reserve, free cash, warning.
    for (credit, debits, reserve, free, short) in [
        (0, [-30, -30, -15], 75, -55, true),
        (29, [-1, -30, -15], 46, -26, true),
        (30, [0, -30, -15], 45, -25, true),
        (31, [0, -29, -15], 44, -24, true),
        (39, [0, -21, -15], 36, -16, true),
        (40, [0, -20, -15], 35, -15, false),
        (41, [0, -19, -15], 34, -14, false),
        (55, [0, -5, -15], 20, 0, false),
        (59, [0, -1, -15], 16, 4, false),
        (60, [0, 0, -15], 15, 5, false),
        (61, [0, 0, -14], 14, 6, false),
        (74, [0, 0, -1], 1, 19, false),
        (75, [0, 0, 0], 0, 20, false),
        (76, [0, 0, 0], 0, 20, false),
    ] {
        inputs.ens_credit = cash(credit);
        let forecast = CashGapForecastEngine::project(&inputs.org_id, &q, &inputs)?;
        assert_eq!(forecast.free_cash_b0, money(30));
        let trace: Vec<_> = forecast
            .drilldown_trace
            .iter()
            .filter(|e| e.reason == "ens_reserve")
            .map(|e| (e.day, e.contribution.p50))
            .collect();
        assert_eq!(
            trace,
            [
                (BusinessDate::new(2026, 5, 5)?, money(debits[0])),
                (BusinessDate::new(2026, 5, 7)?, money(debits[1])),
                (BusinessDate::new(2026, 5, 8)?, money(debits[2]))
            ],
            "credit={credit}"
        );
        assert_eq!(liquidity(q.as_of_day, &forecast)?, (money(free), short));
        let result = owner_liquidity(&inputs.org_id, &q, &inputs)?;
        assert_eq!(result.tax_reserve, money(reserve));
        assert_eq!(result.free_cash, money(free));
        assert_eq!(result.forecast_minimum, money(free));
        assert_eq!(result.tax_reserve_short, short, "credit={credit}");
    }
    Ok(())
}

#[test]
fn only_positive_near_debt_can_trigger_a_tax_warning() -> Check {
    let (q, mut inputs) = snapshot()?;
    for (balance, credit, free, short) in [
        (15, 59, -16, true),
        (15, 60, -15, false),
        (14, 75, -1, false),
        (14, 60, -16, false),
        (75, 0, -15, false),
        (74, 0, -16, true),
    ] {
        inputs.accounts[0].balance = cash(balance);
        inputs.ens_credit = cash(credit);
        let result = owner_liquidity(&inputs.org_id, &q, &inputs)?;
        assert_eq!(
            (result.free_cash.minor, result.tax_reserve_short),
            (free, short)
        );
    }
    inputs.accounts.clear();
    inputs.outflows.clear();
    let empty = owner_liquidity(&inputs.org_id, &q, &inputs)?;
    assert_eq!(
        (
            empty.free_cash.minor,
            empty.tax_reserve.minor,
            empty.tax_reserve_short
        ),
        (0, 0, false)
    );
    Ok(())
}

#[test]
fn invalid_credit_currency_scope_and_reserve_overflow_fail_closed() -> Check {
    let (q, mut inputs) = snapshot()?;
    let reject = |org: &OrgId, inputs: &ForecastInputs| -> Check {
        let e = owner_liquidity(org, &q, inputs)
            .err()
            .ok_or("accepted invalid forecast")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.validation.invalid_payload")
        );
        Ok(())
    };
    reject(&OrgId::from_parts(1, 0, 9), &inputs)?;
    inputs.ens_credit = cash(-1);
    reject(&inputs.org_id, &inputs)?;
    inputs.ens_credit.currency = CurrencyCode::EUR;
    inputs.ens_credit.minor = 1;
    reject(&inputs.org_id, &inputs)?;
    inputs.ens_credit = cash(0);
    inputs.outflows[0].outstanding = cash(i64::MAX);
    reject(&inputs.org_id, &inputs)
}
