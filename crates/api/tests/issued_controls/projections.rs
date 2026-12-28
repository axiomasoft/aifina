use super::TestResult;
use aifina_api::copilots::{
    cfo_whatif::whatif_shocks_and_tax_matrix::{
        HireStaffShock, LeaseCapexShock, PriceVolumeShock, RegimeRate, TaxRegimeMatrix,
        TaxRegimeShock,
    },
    month_close::osv_before_after_simulator::{TrialBalance, TrialBalanceRow, simulate},
};
use aifina_core::{CurrencyCode, MoneyError, RationalRate, RoundingMode, WireMoney};
use std::collections::BTreeMap;

fn money(minor: i64) -> WireMoney {
    WireMoney::new(minor, CurrencyCode::EUR)
}

#[test]
fn turnover_and_closing_limits_preserve_both_legs() -> TestResult {
    let overflow = MoneyError::Overflow;
    for (opening, posting) in [(i64::MAX, -1), (i64::MIN, 1)] {
        let base = TrialBalance {
            currency: CurrencyCode::EUR,
            rows: BTreeMap::from([(
                "cash".into(),
                TrialBalanceRow {
                    opening_minor: opening,
                    ..Default::default()
                },
            )]),
        };
        let first = ("cost", "due", money(12));
        let bad = ("asset", "cash", money(posting));
        assert_eq!(
            simulate(&base, [first, bad]).err(),
            Some(MoneyError::Overflow)
        );
        let mut overlay = simulate(&base, [first])?;
        assert_eq!(
            overlay.post("asset", "cash", money(posting)),
            Err(MoneyError::Overflow)
        );
        assert_eq!(
            overlay.post("cash", "due", money(-posting)),
            Err(MoneyError::Overflow)
        );
        assert_eq!(overlay.balance("cash").closing_minor()?, opening);
        assert_eq!(
            overlay
                .changes()
                .map(|c| (
                    c.account,
                    c.after.debit_turnover_minor,
                    c.after.credit_turnover_minor
                ))
                .collect::<Vec<_>>(),
            [("cost", 12, 0), ("due", 0, 12)]
        );
        assert_eq!(base.rows.len(), 1);
        assert_eq!(base.rows["cash"].opening_minor, opening);
    }
    let base = TrialBalance {
        currency: CurrencyCode::EUR,
        rows: BTreeMap::new(),
    };
    let mut overlay = simulate(
        &base,
        [
            ("same", "same", money(i64::MAX)),
            ("reverse", "reverse", money(i64::MIN)),
        ],
    )?;
    assert_eq!(overlay.post("same", "same", money(1)), Err(overflow));
    assert_eq!(
        overlay.post("asset", "reverse", money(-1)),
        Err(MoneyError::Overflow)
    );
    assert_eq!(
        overlay
            .changes()
            .map(|c| (
                c.account,
                c.after.debit_turnover_minor,
                c.after.credit_turnover_minor,
                c.after.closing_minor()
            ))
            .collect::<Vec<_>>(),
        [
            ("reverse", i64::MIN, i64::MIN, Ok(0)),
            ("same", i64::MAX, i64::MAX, Ok(0))
        ]
    );
    Ok(())
}

#[test]
fn shock_errors_leave_only_the_original_reversal() -> TestResult {
    let base = TrialBalance {
        currency: CurrencyCode::EUR,
        rows: BTreeMap::new(),
    };
    let mut ledger = simulate(&base, [("expense", "due", money(-7))])?;
    let rate = RationalRate::new(2, 1)?;
    let matrix = TaxRegimeMatrix(BTreeMap::from([(
        "double".into(),
        RegimeRate {
            rate,
            rounding: RoundingMode::HalfEven,
        },
    )]));
    for amount in [i64::MIN, i64::MAX] {
        assert_eq!(
            HireStaffShock {
                staff: 2,
                months: 1,
                monthly_wage: money(amount),
                expense_account: "expense",
                payable_account: "due"
            }
            .apply(&mut ledger),
            Err(MoneyError::Overflow)
        );
        assert_eq!(
            PriceVolumeShock::Sales {
                receivable: "ar",
                revenue: "sales"
            }
            .apply(
                &mut ledger,
                money(amount),
                0,
                2,
                RationalRate::new(0, 1)?,
                RoundingMode::HalfUp
            ),
            Err(MoneyError::Overflow)
        );
        assert_eq!(matrix.compare(money(amount)), Err(MoneyError::Overflow));
        assert_eq!(
            TaxRegimeShock {
                booked: money(-amount.signum()),
                projected: money(amount),
                expense: "tax",
                payable: "liability"
            }
            .apply(&mut ledger),
            Err(MoneyError::Overflow)
        );
    }
    let lease = LeaseCapexShock::Lease {
        asset: "asset",
        liability: "liability",
    };
    assert_eq!(
        lease.apply(&mut ledger, money(i64::MIN)),
        Err(MoneyError::Overflow)
    );
    assert_eq!(
        lease.apply(&mut ledger, WireMoney::new(1, CurrencyCode::USD)),
        Err(MoneyError::CurrencyMismatch {
            left: CurrencyCode::USD,
            right: CurrencyCode::EUR
        })
    );
    assert_eq!(
        ledger
            .changes()
            .map(|c| (
                c.account,
                c.after.debit_turnover_minor,
                c.after.credit_turnover_minor,
                c.after.closing_minor()
            ))
            .collect::<Vec<_>>(),
        [("due", 0, -7, Ok(7)), ("expense", -7, 0, Ok(-7))]
    );
    assert!(base.rows.is_empty());
    Ok(())
}
