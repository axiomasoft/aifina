//! Independent monthly amounts, prospective valuation and physical production boundaries.
#![forbid(unsafe_code)]
use DepreciationMethod::{Diminishing, Linear, UnitsOfProd};
use aifina_assets::{
    capex_and_commissioning::{CipCostItem, CommissionPolicy, commission_asset},
    commands::{EffectiveChange, ReviseAsset, TaxDestination, Valuation},
    depreciation_engine::{Production, allocate_nonlinear_pool, depreciate, nonlinear_pool_charge},
    model::*,
    temporal_revision::{dispose_asset, supersede},
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, MoneyError, OrgId, PrefixedUlid, QtyScaled11, RationalRate,
    domain::temporal::ValidInterval,
};
use std::collections::BTreeMap;

#[expect(
    clippy::expect_used,
    reason = "The valuation fixtures use bounded minor-unit literals"
)]
fn money(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("fixture amount")
}
#[expect(
    clippy::expect_used,
    reason = "All fixture dates are static ISO literals"
)]
fn day(s: &str) -> BusinessDate {
    BusinessDate::parse(s).expect("fixture date")
}
fn asset(method: DepreciationMethod) -> AssetRevision {
    let start = day("2026-01-01");
    AssetRevision {
        key: AssetKey {
            org_id: OrgId::from_parts(1, 0, 1),
            asset_id: AssetId::from_parts(1, 0, 187),
        },
        class: AssetClass::Fixed,
        valid: ValidInterval {
            valid_from: start,
            valid_to: None,
        },
        opening: money(120000),
        estimate: BookEstimate {
            salvage: money(20000),
            months: 4,
            method,
        },
        tax: TaxSchedule {
            start,
            basis: money(120000),
            months: 6,
        },
    }
}
fn change(date: &str) -> EffectiveChange {
    EffectiveChange {
        effective_on: day(date),
        locked_through: None,
        prior_units: 0,
    }
}

#[test]
fn statutory_salvage_telescopes_to_last_minor() -> Result<(), AssetError> {
    let mut r = asset(Linear);
    r.opening = money(150_000_000);
    r.tax.basis = money(150_000_000);
    r.estimate.salvage = money(30_000_000);
    r.estimate.months = 36;
    r.tax.months = 36;
    let mut totals = (0, 0);
    for i in 1..=37_i16 {
        let end = BusinessDate::new(2026 + i / 12, i8::try_from(i % 12 + 1).expect("month"), 1)?
            .checked_add_days(-1)?;
        let e = depreciate(&r, end, Production::default())?;
        let (bu, nu) = match i {
            37 => (0, 0),
            _ if i % 3 == 2 => (3_333_334, 4_166_666),
            _ => (3_333_333, 4_166_667),
        };
        assert_eq!((e.bu, e.nu), (money(bu), money(nu)));
        totals.0 += e.bu.minor;
        totals.1 += e.nu.minor;
        if i >= 36 {
            assert_eq!((e.closing_nbv, e.closing_nu), (money(30_000_000), money(0)));
        }
    }
    assert_eq!(totals, (120_000_000, 150_000_000));
    Ok(())
}

#[test]
fn prospective_estimates_preserve_charges_and_disposal() -> Result<(), AssetError> {
    // 2 consumption patterns x 5 valuation paths x 5 salvage elections x 10 lives.
    // The outgoing January charge is 25,000 straight line or 40,000 diminishing.
    let mut cases = 0;
    for (method, jan, carrying) in [(Linear, 25000, 95000), (Diminishing, 40000, 80000)] {
        let r = asset(method);
        for (valuation, opening) in [
            (Valuation::Unchanged, carrying),
            (
                Valuation::Impair {
                    recoverable: money(60000),
                },
                60000,
            ),
            (
                Valuation::Impair {
                    recoverable: money(150000),
                },
                carrying,
            ),
            (
                Valuation::Revalue {
                    fair_value: money(140000),
                    destination: TaxDestination::Oci83,
                    tax_rate: RationalRate::new(1, 4)?,
                },
                140000,
            ),
            (
                Valuation::Revalue {
                    fair_value: money(40000),
                    destination: TaxDestination::Pnl99,
                    tax_rate: RationalRate::new(1, 4)?,
                },
                40000,
            ),
        ] {
            for (salvage, base) in [
                (0, opening),
                (opening - 1, 1),
                (opening, 0),
                (opening + 1, 0),
                (opening - 10000, 10000),
            ] {
                for months in 1..=10 {
                    let split = supersede(
                        &r,
                        ReviseAsset {
                            change: change("2026-02-01"),
                            estimate: BookEstimate {
                                salvage: money(salvage),
                                months,
                                method: Linear,
                            },
                            valuation,
                        },
                    )?;
                    let old = depreciate(&split.history, day("2026-01-31"), Production::default())?;
                    assert_eq!(
                        (old.bu, old.nu, old.closing_nbv, old.closing_nu),
                        (money(jan), money(20000), money(carrying), money(100000))
                    );
                    assert_eq!(
                        depreciate(&split.history, day("2026-02-28"), Production::default()),
                        Err(AssetError::OutsideRevision)
                    );
                    assert_eq!(split.successor.opening, money(opening));
                    let e = depreciate(&split.successor, day("2026-02-28"), Production::default())?;
                    let first = match base {
                        0 => 0,
                        1 => i64::from(months <= 2),
                        10000 => [10000, 5000, 3333, 2500, 2000, 1667, 1429, 1250, 1111, 1000]
                            [usize::try_from(months - 1).expect("life")],
                        _ => (base + i64::from(months) / 2) / i64::from(months),
                    };
                    assert_eq!((e.bu, e.nu), (money(first), money(20000)));
                    let (_, fact) = dispose_asset(&split.successor, change("2026-03-01"))?;
                    assert_eq!(
                        (fact.carrying_amount, fact.tax_basis),
                        (money(opening - first), money(80000))
                    );
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 500);
    Ok(())
}

#[test]
fn revaluation_crosses_tax_basis_without_charging_profit() -> Result<(), AssetError> {
    let r = asset(Linear);
    let revalue = |amount, destination| {
        supersede(
            &r,
            ReviseAsset {
                change: change("2026-02-01"),
                estimate: r.estimate,
                valuation: Valuation::Revalue {
                    fair_value: money(amount),
                    destination,
                    tax_rate: RationalRate::new(1, 4)?,
                },
            },
        )
    };
    for (amount, destination, expected) in [
        (
            140000,
            TaxDestination::Oci83,
            vec![
                ("01", "83", 45000),
                ("83.09", "77", 10000),
                ("83.09", "09", 1250),
            ],
        ),
        (
            40000,
            TaxDestination::Pnl99,
            vec![("91.02", "01", 55000), ("09", "99", 13750)],
        ),
        (95000, TaxDestination::Oci83, vec![]),
    ] {
        let s = revalue(amount, destination)?;
        let actual = s
            .effects
            .iter()
            .map(|e| (e.debit, e.credit, e.amount))
            .collect::<Vec<_>>();
        assert_eq!(
            actual,
            expected
                .into_iter()
                .map(|(d, c, n)| (d, c, money(n)))
                .collect::<Vec<_>>()
        );
    }
    assert_eq!(
        RationalRate::new(1, 0),
        Err(MoneyError::NonPositiveDenominator(0))
    );
    let mut locked = change("2026-01-01");
    locked.locked_through = Some(day("2026-01-01"));
    assert_eq!(dispose_asset(&r, locked), Err(AssetError::PeriodLocked));
    Ok(())
}

#[test]
fn physical_output_stops_at_capacity_and_rejects_bad_totals() -> Result<(), AssetError> {
    let unit = 100_000_000_000_i128;
    let r = asset(UnitsOfProd(QtyScaled11(3 * unit)));
    for (before, after, charge, book) in [
        (0, 0, 0, 120000),
        (0, 1, 33333, 86667),
        (1, 2, 33334, 53333),
        (2, 3, 33333, 20000),
        (2, 8, 33333, 20000),
        (3, 4, 0, 20000),
    ] {
        let e = depreciate(
            &r,
            day("2026-02-28"),
            Production {
                before: before * unit,
                after: after * unit,
            },
        )?;
        assert_eq!(
            (e.bu, e.nu, e.closing_nbv, e.closing_nu),
            (money(charge), money(20000), money(book), money(80000))
        );
    }
    for total in [-1, 0] {
        assert_eq!(
            asset(UnitsOfProd(QtyScaled11(total))).validate(),
            Err(AssetError::Invalid("expected production must be positive"))
        );
    }
    for (before, after) in [(-1, 0), (2, 1)] {
        assert_eq!(
            depreciate(&r, day("2026-02-28"), Production { before, after }),
            Err(AssetError::Invalid(
                "expected month end and nondecreasing production"
            ))
        );
    }
    let huge = asset(UnitsOfProd(QtyScaled11(i128::MAX)));
    assert_eq!(
        depreciate(
            &huge,
            day("2026-01-31"),
            Production {
                before: 0,
                after: i128::MAX
            }
        ),
        Err(AssetError::Money(MoneyError::Overflow))
    );
    let mut cut = change("2026-02-01");
    cut.prior_units = unit;
    let split = supersede(
        &r,
        ReviseAsset {
            change: cut,
            estimate: asset(Linear).estimate,
            valuation: Valuation::Unchanged,
        },
    )?;
    assert_eq!(split.successor.opening, money(86667));
    Ok(())
}

#[test]
fn commissioning_threshold_bonus_and_pool_ownership() -> Result<(), Box<dyn std::error::Error>> {
    let r = asset(Linear);
    let mut row = CipCostItem {
        key: r.key.clone(),
        id: PrefixedUlid::parse("lin_01J00000000000000000000187")?,
        cost: money(12000000),
    };
    for (cost, bonus, book, expense, tax) in [
        (10000000, 3000, 0, 10000000, 0),
        (10000001, 0, 0, 0, 10000001),
        (12000000, 1000, 12000000, 1200000, 10800000),
        (12000000, 3000, 12000000, 3600000, 8400000),
    ] {
        row.cost = money(cost);
        let policy = CommissionPolicy {
            low_value_limit: money(12000000),
            nu_amort_bonus_bps: bonus,
        };
        let result = commission_asset(&r.key, r.class, std::slice::from_ref(&row), policy)
            .expect("valid policy");
        assert_eq!(
            (result.book_basis, result.nu_expense, result.nu_basis),
            (money(book), money(expense), money(tax))
        );
        assert!(result.no_partial_split);
        if book == 0 {
            let off = &result.effects[1];
            assert_eq!(
                (off.debit, off.credit, off.amount),
                ("012", "000.OB", money(cost))
            );
        }
    }
    let mut other = asset(Linear).key;
    other.asset_id = AssetId::from_parts(1, 0, 188);
    let pool = |key, amount| {
        allocate_nonlinear_pool(
            &BTreeMap::from([(r.key.clone(), money(5)), (key, amount)]),
            1000,
        )
    };
    assert_eq!(
        pool(other.clone(), money(5))
            .expect("tie")
            .into_values()
            .collect::<Vec<_>>(),
        [money(1), money(0)]
    );
    assert!(matches!(
        pool(other.clone(), Money::new(5, CurrencyCode::USD)?),
        Err(AssetError::Money(MoneyError::CurrencyMismatch { .. }))
    ));
    other.org_id = OrgId::from_parts(1, 0, 99);
    assert_eq!(
        pool(other, money(5)),
        Err(AssetError::Invalid(
            "unowned member or negative pool balance"
        ))
    );
    assert_eq!(nonlinear_pool_charge(money(0), 10000), Ok(money(0)));
    assert_eq!(
        nonlinear_pool_charge(money(10), 0),
        Err(AssetError::Invalid(
            "invalid nonlinear pool balance or rate"
        ))
    );
    Ok(())
}
