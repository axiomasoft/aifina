use super::{
    commands::{AccrueLease, ModifyLease, RecognizeLease},
    discounting_engine::measure,
    fixed_discount_math::{SCALE, mul_div_i128},
    lifecycle_service::recognize,
    *,
};
use crate::{
    commands::{EffectiveChange, JournalEffect},
    model::AssetId,
};
use aifina_core::{CurrencyCode, MoneyError, OrgId};
use aifina_ledger::domain::month_close::inputs::BalanceNature;

fn rub(minor: i64) -> Money {
    Money {
        minor,
        currency: CurrencyCode::RUB,
    }
}

fn boundary(months: i16) -> Result<BusinessDate, AssetError> {
    Ok(BusinessDate::new(
        2026 + months / 12,
        (months % 12 + 1) as i8,
        1,
    )?)
}

fn terms() -> Result<LeaseTerms, AssetError> {
    let mut installments = Vec::new();
    for month in 1..=36 {
        installments.push(Installment {
            until: boundary(month)?,
            net: rub(10_000_000),
            vat: rub(2_000_000),
        });
    }
    Ok(LeaseTerms {
        start: boundary(0)?,
        installments,
        mode: LeaseMode::Discounted,
        timing: PaymentTiming::Arrears,
        discount: DiscountMethod::MonthlyNominal(RationalRate::new(18, 100)?),
        rounding: RoundingMode::HalfUp,
    })
}

fn recognition(terms: LeaseTerms) -> Result<RecognizeLease, AssetError> {
    Ok(RecognizeLease {
        key: LeaseKey {
            asset: AssetKey {
                org_id: OrgId::from_parts(1, 0, 1),
                asset_id: AssetId::from_parts(1, 0, 2),
            },
            contract_id: PrefixedUlid::from_parts("lse", 1, 0, 3)
                .map_err(|_| AssetError::Invalid("contract id"))?,
        },
        terms,
        locked_through: None,
    })
}

fn effect(debit: &'static str, credit: &'static str, minor: i64) -> JournalEffect {
    JournalEffect {
        debit,
        credit,
        amount: rub(minor),
    }
}

fn close(month: i16) -> Result<AccrueLease, AssetError> {
    Ok(AccrueLease {
        period_end: boundary(month)?.checked_add_days(-1)?,
        locked_through: None,
    })
}

fn change(month: i16) -> Result<EffectiveChange, AssetError> {
    Ok(EffectiveChange {
        effective_on: boundary(month)?,
        locked_through: None,
        prior_units: 0,
    })
}

#[test]
fn lease_golden_vector_36m_discount_and_zero_remainder() -> Result<(), AssetError> {
    // FSBU25-36M-DISCOUNT-001. Independent PV = 10,000,000 * (1 - 1.015^-36) / .015.
    let mut terms = terms()?;
    for (mode, timing, pv, first_interest) in [
        (
            LeaseMode::Discounted,
            PaymentTiming::Arrears,
            276_606_843,
            4_149_103,
        ),
        (
            LeaseMode::Discounted,
            PaymentTiming::Advance,
            280_755_946,
            4_061_339,
        ),
        (
            LeaseMode::UndiscountedSme,
            PaymentTiming::Arrears,
            360_000_000,
            0,
        ),
        (
            LeaseMode::UndiscountedSme,
            PaymentTiming::Advance,
            360_000_000,
            0,
        ),
        (LeaseMode::ShortOrLowValue, PaymentTiming::Arrears, 0, 0),
        (LeaseMode::ShortOrLowValue, PaymentTiming::Advance, 0, 0),
    ] {
        terms.mode = mode;
        terms.timing = timing;
        let rows = measure(&terms)?.periods;
        assert_eq!(rows.len(), 36);
        assert_eq!(
            rows[0].opening,
            LeaseBalances {
                liability: rub(pv),
                rou: rub(pv)
            }
        );
        assert_eq!(rows[0].interest, rub(first_interest));
        assert_eq!(
            rows[35].closing,
            LeaseBalances {
                liability: rub(0),
                rou: rub(0)
            }
        );
        assert_eq!(rows.iter().map(|r| r.depreciation.minor).sum::<i64>(), pv);
        assert_eq!(rows.iter().map(|r| r.principal.minor).sum::<i64>(), pv);
        assert!(rows.windows(2).all(|p| p[0].closing == p[1].opening));
        if mode == LeaseMode::Discounted {
            assert_eq!(
                rows[35].interest,
                rub(if timing == PaymentTiming::Advance {
                    0
                } else {
                    147_779
                })
            );
        }
    }

    terms.mode = LeaseMode::Discounted;
    terms.timing = PaymentTiming::Arrears;
    terms.discount = DiscountMethod::DailyAct365(RationalRate::new(18, 100)?);
    let daily = measure(&terms)?;
    assert_eq!(daily.periods[0].opening.liability, rub(281_865_115));
    assert_eq!(daily.periods[0].interest, rub(3_990_269));
    terms.discount = DiscountMethod::XirrExact(rub(281_865_115));
    let implicit = measure(&terms)?;
    assert!((implicit.annual_yield - 18 * SCALE / 100).abs() < SCALE / 100_000_000);
    assert_eq!(implicit.periods[0].interest, rub(3_990_269));
    assert_eq!(implicit.periods[35].closing.liability, rub(0));
    // A one-year balloon with PV 100 and redemption 400 forces bracket expansion.
    terms.installments = vec![Installment {
        until: boundary(12)?,
        net: rub(400),
        vat: rub(0),
    }];
    terms.discount = DiscountMethod::XirrExact(rub(100));
    let balloon = measure(&terms)?;
    assert!((balloon.annual_yield - 3 * SCALE).abs() < 100);
    assert_eq!(balloon.periods[0].interest, rub(300));
    terms.timing = PaymentTiming::Advance;
    assert_eq!(
        measure(&terms).map(|_| ()),
        Err(AssetError::Invalid("no unique nonnegative implicit yield"))
    );
    assert_eq!(mul_div_i128(i128::MAX, i128::MAX, i128::MAX)?, i128::MAX);
    assert_eq!(mul_div_i128(i128::MIN, 2, 2)?, i128::MIN);
    assert_eq!(
        mul_div_i128(i128::MAX, i128::MAX, 1),
        Err(AssetError::Money(MoneyError::Overflow))
    );
    Ok(())
}

#[test]
fn lease_lifecycle_effects_rou_liability_and_modification_boundary() -> Result<(), AssetError> {
    let terms = terms()?;
    let result = recognize(recognition(terms.clone())?)?;
    assert_eq!(result.effects.rsbu, [effect("01.03", "76.07", 276_606_843)]);
    assert!(result.effects.nu.is_empty());
    assert_eq!(result.lease.current_principal()?, rub(76_302_788));
    let first = result.lease.accrue(close(1)?)?;
    assert_eq!(
        first.effects.rsbu,
        [
            effect("91.02", "76.07", 4_149_103),
            effect("26", "02.03", 7_683_523),
            effect("76.07", "60", 10_000_000),
            effect("19", "60", 2_000_000),
        ]
    );
    assert_eq!(first.effects.nu, [effect("26", "60", 10_000_000)]);
    assert_eq!(
        first.lease.accrue(close(1)?).map(|_| ()),
        Err(AssetError::OutsideRevision)
    );
    let tax = first
        .lease
        .deferred_tax_pair(RationalRate::new(1, 4)?, [0, 0]);
    assert_eq!(
        (
            tax[0].object_kind.as_str(),
            tax[0].balance_nature,
            tax[0].carrying_bu_minor,
            tax[0].carrying_nu_minor
        ),
        ("LEASE_ROU", BalanceNature::Asset, 268_923_320, 0)
    );
    assert_eq!(
        (
            tax[1].object_kind.as_str(),
            tax[1].balance_nature,
            tax[1].carrying_bu_minor,
            tax[1].carrying_nu_minor
        ),
        ("LEASE_LIABILITY", BalanceNature::Liability, 270_755_946, 0)
    );
    let mut lease = first.lease;
    for month in 2..=12 {
        lease = lease.accrue(close(month)?)?.lease;
    }
    let mut remaining = terms.clone();
    remaining.start = boundary(12)?;
    remaining.installments.drain(..12);
    for cash in &mut remaining.installments {
        cash.net = rub(8_000_000);
        cash.vat = rub(1_600_000);
    }
    let mut modify = ModifyLease {
        change: change(12)?,
        remaining,
    };
    modify.change.locked_through = Some(boundary(12)?);
    assert!(matches!(
        lease.modify(modify.clone()),
        Err(AssetError::PeriodLocked)
    ));
    modify.change = change(11)?;
    assert!(matches!(
        lease.modify(modify.clone()),
        Err(AssetError::OutsideRevision)
    ));
    modify.change = change(12)?;
    let revised = lease.modify(modify)?;
    assert_eq!(revised.lease.revision(), 2);
    assert_eq!(&lease.periods()[..12], &revised.lease.periods()[..12]);
    assert_eq!(revised.effects.rsbu, [effect("76.07", "01.03", 40_060_812)]);
    assert_eq!(
        revised.lease.balances(),
        LeaseBalances {
            rou: rub(144_343_752),
            liability: rub(160_243_243)
        }
    );
    let jan = revised.lease.accrue(close(13)?)?;
    assert_eq!(
        jan.lease.balances(),
        LeaseBalances {
            rou: rub(138_329_429),
            liability: rub(154_646_892)
        }
    );
    let terminated = jan.lease.terminate(change(13)?)?;
    assert_eq!(
        terminated.effects.rsbu,
        [
            effect("02.03", "01.03", 98_216_602),
            effect("76.07", "01.03", 138_329_429),
            effect("76.07", "91.01", 16_317_463),
        ]
    );
    assert!(terminated.lease.is_terminated());
    assert_eq!(
        terminated.lease.balances(),
        LeaseBalances {
            rou: rub(0),
            liability: rub(0)
        }
    );
    assert_eq!(
        terminated.lease.accrue(close(14)?).map(|_| ()),
        Err(AssetError::Invalid("terminated lease"))
    );
    assert_eq!(terminated.lease.current_principal()?, rub(0));
    Ok(())
}

#[test]
fn expense_and_advance_invoices_are_recognized_once() -> Result<(), AssetError> {
    let mut terms = terms()?;
    terms.timing = PaymentTiming::Advance;
    let initial = recognize(recognition(terms.clone())?)?;
    assert_eq!(initial.lease.balances().liability, rub(270_755_946));
    assert_eq!(initial.effects.rsbu[1], effect("76.07", "60", 10_000_000));
    let first = initial.lease.accrue(close(1)?)?;
    assert_eq!(
        first
            .effects
            .rsbu
            .iter()
            .filter(|e| e.credit == "60")
            .collect::<Vec<_>>(),
        [&effect("19", "60", 2_000_000)]
    );
    terms.mode = LeaseMode::ShortOrLowValue;
    let exempt = recognize(recognition(terms.clone())?)?;
    assert!(exempt.effects.rsbu.is_empty());
    let first = exempt.lease.accrue(close(1)?)?;
    assert_eq!(
        first.effects.rsbu,
        [
            effect("26", "60", 10_000_000),
            effect("19", "60", 2_000_000)
        ]
    );
    assert_eq!(first.effects.nu, [effect("26", "60", 10_000_000)]);
    terms.installments[0].vat.currency = CurrencyCode::parse("USD")?;
    assert!(matches!(
        measure(&terms),
        Err(AssetError::Money(MoneyError::CurrencyMismatch { .. }))
    ));
    Ok(())
}

#[test]
fn dated_maturities_and_whole_unit_rounding_reconcile() -> Result<(), AssetError> {
    let mut terms = terms()?;
    terms.installments = vec![
        Installment {
            until: boundary(6)?,
            net: rub(149),
            vat: rub(0),
        },
        Installment {
            until: boundary(18)?,
            net: rub(51),
            vat: rub(0),
        },
    ];
    terms.discount = DiscountMethod::DailyAct365(RationalRate::new(0, 1)?);
    terms.mode = LeaseMode::UndiscountedSme;
    terms.rounding = RoundingMode::WholeUnitHalfUp;
    let initial = recognize(recognition(terms.clone())?)?.lease;
    assert_eq!(initial.current_principal()?, rub(149));
    let after_first = initial.accrue(close(6)?)?.lease;
    assert_eq!(after_first.current_principal()?, rub(51));
    let settled = after_first.accrue(close(18)?)?.lease;
    let ended = settled.terminate(change(18)?)?;
    assert_eq!(ended.effects.rsbu, [effect("02.03", "01.03", 200)]);
    assert_eq!(
        ended.lease.terminate(change(18)?).map(|_| ()),
        Err(AssetError::OutsideRevision)
    );
    terms.installments[0].net = rub(152);
    let revised = measure(&terms)?;
    assert_eq!(revised.periods[0].depreciation, rub(100));
    assert_eq!(revised.periods[1].depreciation, rub(103));
    assert_eq!(revised.periods[1].closing.rou, rub(0));
    terms.mode = LeaseMode::Discounted;
    terms.discount = DiscountMethod::DailyAct365(RationalRate::new(i64::MAX, 1)?);
    terms.installments[0].until = boundary(120)?;
    terms.installments.truncate(1);
    assert!(matches!(
        measure(&terms),
        Err(AssetError::Money(MoneyError::Overflow))
    ));
    Ok(())
}
