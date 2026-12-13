//! Deterministic sequences of prospective changes and independent book totals.
#![forbid(unsafe_code)]
use aifina_assets::{
    capex_and_commissioning::{CipCostItem, CommissionPolicy, commission_asset},
    commands::{EffectiveChange, ReviseAsset, TaxDestination, Valuation},
    depreciation_engine::{Production, allocate_nonlinear_pool, depreciate},
    model::*,
    temporal_revision::{RevisionSplit, dispose_asset, modernize, supersede},
};
use aifina_core::{
    BusinessDate, CurrencyCode, MAX_GL_MINOR, Money, MoneyError, OrgId, PrefixedUlid, QtyScaled11,
    RationalRate, domain::temporal::ValidInterval,
};
use std::collections::BTreeMap;

#[expect(
    clippy::expect_used,
    reason = "The fixture uses bounded amounts, dates and a fixed line ID"
)]
fn rub(n: i64) -> Money {
    Money::new(n, CurrencyCode::RUB).expect("bounded fixture")
}

#[expect(
    clippy::expect_used,
    reason = "The fixture uses bounded amounts, dates and a fixed line ID"
)]
fn change(month: i8) -> EffectiveChange {
    EffectiveChange {
        effective_on: BusinessDate::new(2026, month, 1).expect("month"),
        locked_through: None,
        prior_units: 0,
    }
}

fn estimate(months: u32, salvage: i64) -> BookEstimate {
    BookEstimate {
        months,
        salvage: rub(salvage),
        method: DepreciationMethod::Linear,
    }
}

fn original() -> AssetRevision {
    let start = change(1).effective_on;
    AssetRevision {
        key: AssetKey {
            org_id: OrgId::from_parts(1, 0, 1),
            asset_id: AssetId::from_parts(1, 0, 185),
        },
        class: AssetClass::Fixed,
        valid: ValidInterval {
            valid_from: start,
            valid_to: None,
        },
        opening: rub(120000),
        estimate: estimate(6, 0),
        tax: TaxSchedule {
            start,
            basis: rub(120000),
            months: 6,
        },
    }
}

#[expect(
    clippy::expect_used,
    reason = "The fixture uses bounded amounts, dates and a fixed line ID"
)]
fn cost(r: &AssetRevision, minor: i64) -> CipCostItem {
    CipCostItem {
        key: r.key.clone(),
        id: PrefixedUlid::parse("lin_01J00000000000000000000185").expect("line"),
        cost: rub(minor),
    }
}

fn effects(s: &RevisionSplit) -> Vec<(&str, &str, Money)> {
    s.effects
        .iter()
        .map(|p| (p.debit, p.credit, p.amount))
        .collect()
}

#[test]
fn seeded_prospective_schedules() -> Result<(), AssetError> {
    // A coprime stride permutes every combination of recovery, salvage, life and output.
    const UNIT: i128 = 100_000_000_000;
    for seed in 0..500 {
        let n = (seed * 187 + 185) % 500;
        let (recoverable, gain, opening) = [
            (45000, 0, 48000),
            (60000, 12000, 60000),
            (80000, 32000, 80000),
            (150000, 32000, 80000),
        ][n % 4];
        let (life, first) = [(1, 12000), (2, 6000), (3, 4000), (4, 3000), (6, 2000)][n / 4 % 5];
        let (offset, apr) = [
            (-12000, first),
            (-1, i64::from(life <= 2)),
            (0, 0),
            (1, 0),
            (10000, 0),
        ][n / 20 % 5];
        let (units, may) = [(0, 0), (1, 1000), (2, 2000), (3, 3000), (4, 3000)][n / 100];
        let r = original();
        let upgraded = modernize(&r, change(2), estimate(6, 0), &cost(&r, 20000))?;
        assert_eq!(effects(&upgraded), [("01", "08.04", rub(20000))]);
        let loss = supersede(
            &upgraded.successor,
            ReviseAsset {
                change: change(3),
                estimate: estimate(5, 0),
                valuation: Valuation::Impair {
                    recoverable: rub(60000),
                },
            },
        )?;
        assert_eq!(effects(&loss), [("91.02", "02.04", rub(40000))]);
        let restored = loss.reverse_impairment(
            change(4),
            estimate(life, opening + offset),
            rub(recoverable),
            0,
        )?;
        if gain == 0 {
            assert!(restored.effects.is_empty());
        } else {
            assert_eq!(effects(&restored), [("02.04", "91.01", rub(gain))]);
        }
        let physical = supersede(
            &restored.successor,
            ReviseAsset {
                change: change(5),
                valuation: Valuation::Unchanged,
                estimate: BookEstimate {
                    method: DepreciationMethod::UnitsOfProd(QtyScaled11(3 * UNIT)),
                    ..estimate(3, opening - apr - 3000)
                },
            },
        )?;
        let (last, exit) = dispose_asset(
            &physical.successor,
            EffectiveChange {
                prior_units: units * UNIT,
                ..change(6)
            },
        )?;
        let mut totals = (rub(0), rub(0));
        for (history, month, book, charge, tax_left) in [
            (&upgraded.history, 1, 120000, 20000, 100000),
            (&loss.history, 2, 120000, 20000, 80000),
            (&restored.history, 3, 60000, 12000, 60000),
            (&physical.history, 4, opening, apr, 40000),
            (&last, 5, opening - apr, may, 20000),
        ] {
            let end = change(month + 1).effective_on;
            assert_eq!(history.valid.valid_to, Some(end));
            assert_eq!(history.opening, rub(book));
            let out = Production {
                before: 0,
                after: if month == 5 { units * UNIT } else { 0 },
            };
            let e = depreciate(history, end.checked_add_days(-1)?, out)?;
            assert_eq!(
                (e.bu, e.nu, e.closing_nbv, e.closing_nu),
                (rub(charge), rub(20000), rub(book - charge), rub(tax_left)),
                "seed {seed}"
            );
            totals.0 = totals.0.checked_add(e.bu)?;
            totals.1 = totals.1.checked_add(e.nu)?;
        }
        pool_at_exit(seed, &r, exit.tax_basis)?;
        assert_eq!(totals, (rub(52000 + apr + may), rub(100000)));
        assert_eq!(
            (exit.carrying_amount, exit.tax_basis),
            (rub(opening - apr - may), rub(20000))
        );
    }
    Ok(())
}

// A second purchase enters the same organization's pool with the remaining
// tax basis of the first asset. The 10% group charge is allocated only once.
fn pool_at_exit(seed: usize, r: &AssetRevision, remaining: Money) -> Result<(), AssetError> {
    let peer = AssetKey {
        asset_id: AssetId::from_parts(1, 0, 186),
        ..r.key.clone()
    };
    let item = CipCostItem {
        key: peer.clone(),
        id: PrefixedUlid::from_parts("lin", 1, 0, 186)
            .map_err(|_| AssetError::Invalid("fixture id"))?,
        cost: rub(15000000),
    };
    let (bonus, limit, book, expense, basis, share, total) = [
        (0, 20000000, 0, 0, 15000000, 1500000, 1502000),
        (
            1000, 15000000, 15000000, 1500000, 13500000, 1350000, 1352000,
        ),
        (
            3000, 14999999, 15000000, 4500000, 10500000, 1050000, 1052000,
        ),
    ][seed % 3];
    let c = commission_asset(
        &peer,
        r.class,
        &[item],
        CommissionPolicy {
            low_value_limit: rub(limit),
            nu_amort_bonus_bps: bonus,
        },
    )?;
    assert_eq!(
        (c.book_basis, c.nu_expense, c.nu_basis),
        (rub(book), rub(expense), rub(basis))
    );
    if book == 0 {
        let legs: Vec<_> = c
            .effects
            .iter()
            .map(|e| (e.debit, e.credit, e.amount))
            .collect();
        assert_eq!(
            legs,
            [
                ("26", "08.04", rub(15000000)),
                ("012", "000.OB", rub(15000000))
            ]
        );
    }

    let members = BTreeMap::from([(peer.clone(), c.nu_basis), (r.key.clone(), remaining)]);
    let parts = allocate_nonlinear_pool(&members, 1000)?;
    assert_eq!(parts[peer.asset_id.as_str()], rub(share));
    assert_eq!(parts[r.key.asset_id.as_str()], rub(2000));
    assert_eq!(
        parts.into_values().try_fold(rub(0), Money::checked_add)?,
        rub(total)
    );
    Ok(())
}

#[test]
fn checked_group_charges() -> Result<(), AssetError> {
    let r = original();
    let peer = AssetKey {
        asset_id: AssetId::from_parts(1, 0, 186),
        ..r.key.clone()
    };
    let pool = |a, b, bps| {
        allocate_nonlinear_pool(
            &BTreeMap::from([(peer.clone(), rub(b)), (r.key.clone(), rub(a))]),
            bps,
        )
    };
    for (a, b, bps, one, two, total) in [
        (0, 0, 100, 0, 0, 0),
        (5, 5, 1000, 1, 0, 1),
        (3, 7, 2500, 1, 2, 3),
        (7, 0, 10000, 7, 0, 7),
    ] {
        let parts = pool(a, b, bps)?;
        assert_eq!(parts[r.key.asset_id.as_str()], rub(one));
        assert_eq!(parts[peer.asset_id.as_str()], rub(two));
        assert_eq!(
            parts.into_values().try_fold(rub(0), Money::checked_add)?,
            rub(total)
        );
    }
    assert_eq!(
        pool(MAX_GL_MINOR, 1, 1),
        Err(AssetError::Money(MoneyError::AmountOutOfRange(
            1_000_000_000_000_000
        )))
    );
    assert_eq!(
        pool(0, 0, 0),
        Err(AssetError::Invalid(
            "invalid nonlinear pool balance or rate"
        ))
    );
    Ok(())
}

#[test]
fn rejected_changes_preserve_the_prior_charge() -> Result<(), AssetError> {
    let r = original();
    let mut bad = cost(&r, 1);
    bad.key.org_id = OrgId::from_parts(1, 0, 2);
    assert_eq!(
        modernize(&r, change(2), r.estimate, &bad).err(),
        Some(AssetError::Invalid("unowned or ineligible investment"))
    );
    assert_eq!(
        modernize(&r, change(2), r.estimate, &cost(&r, MAX_GL_MINOR)).err(),
        Some(AssetError::Money(MoneyError::AmountOutOfRange(
            1_000_000_000_099_999
        )))
    );
    let invalid = |month, amount| {
        supersede(
            &r,
            ReviseAsset {
                change: EffectiveChange {
                    locked_through: Some(change(1).effective_on),
                    ..change(month)
                },
                estimate: BookEstimate {
                    method: DepreciationMethod::UnitsOfProd(QtyScaled11(amount)),
                    ..r.estimate
                },
                valuation: Valuation::Unchanged,
            },
        )
    };
    assert_eq!(invalid(1, 0).err(), Some(AssetError::PeriodLocked));
    assert_eq!(
        invalid(2, 0).err(),
        Some(AssetError::Invalid("expected production must be positive"))
    );
    let huge = invalid(2, i128::MAX)?.successor;
    assert_eq!(
        dispose_asset(
            &huge,
            EffectiveChange {
                prior_units: i128::MAX,
                ..change(3)
            }
        ),
        Err(AssetError::Money(MoneyError::Overflow))
    );
    assert_eq!(
        RationalRate::new(1, 0),
        Err(MoneyError::NonPositiveDenominator(0))
    );
    let prior = depreciate(
        &r,
        BusinessDate::parse("2026-01-31")?,
        Production::default(),
    )?;
    assert_eq!(
        (prior.bu, prior.nu, prior.closing_nbv),
        (rub(20000), rub(20000), rub(100000))
    );
    Ok(())
}

#[test]
fn impairment_evidence_matches_the_outgoing_asset() -> Result<(), AssetError> {
    let mut r = original();
    r.class = AssetClass::Intangible;
    let mut loss = supersede(
        &r,
        ReviseAsset {
            change: change(2),
            estimate: estimate(5, 0),
            valuation: Valuation::Impair {
                recoverable: rub(60000),
            },
        },
    )?;
    assert_eq!(effects(&loss), [("91.02", "05.04", rub(40000))]);
    let restored = loss.reverse_impairment(change(3), estimate(4, 0), rub(90000), 0)?;
    assert_eq!(effects(&restored), [("05.04", "91.01", rub(32000))]);
    assert_eq!(restored.successor.opening, rub(80000));
    let wrong = Money::new(90000, CurrencyCode::USD)?;
    assert_eq!(
        loss.reverse_impairment(change(3), estimate(4, 0), wrong, 0)
            .err(),
        Some(AssetError::Money(MoneyError::CurrencyMismatch {
            left: CurrencyCode::USD,
            right: CurrencyCode::RUB
        }))
    );
    loss.effects[0].amount = rub(41000);
    assert_eq!(
        loss.reverse_impairment(change(3), estimate(4, 0), rub(90000), 0)
            .err(),
        Some(AssetError::Invalid("loss differs from impairment history"))
    );
    Ok(())
}

#[test]
fn reserve_tax_reverses_without_crossing_into_profit() -> Result<(), AssetError> {
    let r = original();
    let revalue = |r: &AssetRevision, month, fair| {
        supersede(
            r,
            ReviseAsset {
                change: change(month),
                estimate: estimate(5, 0),
                valuation: Valuation::Revalue {
                    fair_value: rub(fair),
                    destination: TaxDestination::Oci83,
                    tax_rate: RationalRate::new(1, 4)?,
                },
            },
        )
    };
    let gain = revalue(&r, 2, 140000)?;
    assert_eq!(
        effects(&gain),
        [("01", "83", rub(40000)), ("83.09", "77", rub(10000))]
    );
    let release = revalue(&gain.successor, 3, 80000)?;
    assert_eq!(
        effects(&release),
        [("83", "01", rub(32000)), ("77", "83.09", rub(8000))]
    );
    Ok(())
}
