use super::*;

fn boundary(month: i8) -> Result<BusinessDate> {
    Ok(BusinessDate::new(2028, month, 1)?)
}

fn original() -> Result<Lease> {
    let terms = LeaseTerms {
        start: boundary(1)?,
        installments: (2..=5)
            .map(|m| Ok(invoice(boundary(m)?, 10_000, 2_000)))
            .collect::<Result<_>>()?,
        timing: Arrears,
        mode: Discounted,
        discount: MonthlyNominal(RationalRate::new(12, 100)?),
        rounding: HalfUp,
    };
    Ok(recognize(contract(terms)?)?
        .lease
        .accrue(accrue(boundary(2)?)?)?
        .lease)
}

fn change(effective_on: BusinessDate) -> EffectiveChange {
    EffectiveChange {
        effective_on,
        locked_through: None,
        prior_units: 0,
    }
}

fn revision() -> Result<ModifyLease> {
    let start = boundary(2)?;
    Ok(ModifyLease {
        change: change(start),
        remaining: LeaseTerms {
            start,
            installments: vec![
                invoice(boundary(3)?, 6_000, 1_200),
                invoice(boundary(4)?, 5_000, 1_100),
            ],
            timing: Arrears,
            mode: Discounted,
            discount: MonthlyNominal(RationalRate::new(24, 100)?),
            rounding: HalfUp,
        },
    })
}

#[test]
fn implicit_yield_iteration_exhaustion_on_one_day_plateau() -> Result {
    let issued = original()?;
    let mut command = revision()?;
    // First Newton step is 365731 at scale 10^18. Daily growth rounds down
    // to 1 + 1002 / 10^18 for the next 256 unit steps, with a nonzero PV gap.
    command.remaining.installments = vec![invoice(
        boundary(2)?.checked_add_days(1)?,
        998_000_007_984_000,
        0,
    )];
    command.remaining.discount = XirrExact(cash(998_000_007_983_999));
    reject(
        &issued,
        command,
        AssetError::Invalid("implicit yield did not converge"),
    )?;
    Ok(())
}

// (net, VAT, opening ROU, opening liability, interest, principal, depreciation,
// closing ROU, closing liability). Independently discounted at 1% monthly.
type Expected = (i64, i64, i64, i64, i64, i64, i64, i64, i64);
const ISSUED: [Expected; 4] = [
    (10000, 2000, 39020, 39020, 390, 9610, 9755, 29265, 29410),
    (10000, 2000, 29265, 29410, 294, 9706, 9755, 19510, 19704),
    (10000, 2000, 19510, 19704, 197, 9803, 9755, 9755, 9901),
    (10000, 2000, 9755, 9901, 99, 9901, 9755, 0, 0),
];
// PV = 6000 / 1.02 + 5000 / 1.02². The opening ROU deficit of 145 survives.
const REVISED: [Expected; 3] = [
    ISSUED[0],
    (6000, 1200, 10543, 10688, 214, 5786, 5272, 5271, 4902),
    (5000, 1100, 5271, 4902, 98, 4902, 5271, 0, 0),
];

fn check_rows(lease: &Lease, expected: &[Expected]) -> Result {
    assert_eq!(lease.periods().len(), expected.len());
    for (i, &(net, vat, rou, debt, interest, principal, charge, asset, liability)) in
        expected.iter().enumerate()
    {
        let month = i as i8 + 1;
        assert_eq!(
            lease.periods()[i],
            LeasePeriod {
                from: boundary(month)?,
                payment: invoice(boundary(month + 1)?, net, vat),
                opening: balances(rou, debt),
                interest: cash(interest),
                principal: cash(principal),
                depreciation: cash(charge),
                closing: balances(asset, liability),
            }
        );
    }
    Ok(())
}

fn unchanged(lease: &Lease) -> Result {
    assert_eq!(
        (lease.version(), lease.revision(), lease.posted_periods()),
        (2, 1, 1)
    );
    assert_eq!(lease.balances(), balances(29_265, 29_410));
    assert!(!lease.is_terminated());
    check_rows(lease, &ISSUED)
}

fn reject(issued: &Lease, command: ModifyLease, error: AssetError) -> Result {
    assert_eq!(issued.modify(command).map(|_| ()), Err(error));
    unchanged(issued)
}

#[test]
fn rejected_terms_preserve_every_issued_row() -> Result {
    let issued = original()?;
    let invalid = AssetError::Invalid;
    for (index, date) in [(0, 1), (0, 2), (1, 2), (1, 3)] {
        let mut cmd = revision()?;
        cmd.remaining.installments[index].until = boundary(date)?;
        reject(&issued, cmd, invalid("invalid payment or interval"))?;
    }
    let mut empty = revision()?;
    empty.remaining.installments.clear();
    reject(&issued, empty, invalid("empty payment stream"))?;
    let mut free = revision()?;
    for p in &mut free.remaining.installments {
        p.net = cash(0);
    }
    reject(&issued, free, invalid("zero rent stream"))?;
    for (net, vat, error) in [
        (-1, 0, invalid("invalid payment or interval")),
        (1, -1, invalid("invalid payment or interval")),
        (
            999_999_999_999_999,
            1,
            AssetError::Money(MoneyError::AmountOutOfRange(1_000_000_000_000_000)),
        ),
        (
            999_999_999_999_999,
            0,
            AssetError::Money(MoneyError::AmountOutOfRange(1_000_000_000_005_999)),
        ),
    ] {
        let mut cmd = revision()?;
        cmd.remaining.installments[1] = invoice(boundary(4)?, net, vat);
        reject(&issued, cmd, error)?;
    }
    let other = CurrencyCode::parse("USD")?;
    let mut mixed = revision()?;
    mixed.remaining.installments[1].vat.currency = other;
    reject(
        &issued,
        mixed,
        MoneyError::CurrencyMismatch {
            left: CurrencyCode::RUB,
            right: other,
        }
        .into(),
    )?;
    let no_root = "no unique nonnegative implicit yield";
    for (timing, target, error) in [
        (
            Arrears,
            0,
            invalid("positive implicit present value required"),
        ),
        (Arrears, 11_001, invalid(no_root)),
        (Advance, 6_000, invalid(no_root)),
        (Advance, 5_999, invalid(no_root)),
    ] {
        let mut cmd = revision()?;
        cmd.remaining.timing = timing;
        cmd.remaining.discount = XirrExact(cash(target));
        reject(&issued, cmd, error)?;
    }
    let mut negative = revision()?;
    negative.remaining.discount = MonthlyNominal(RationalRate::new(-1, 100)?);
    reject(&issued, negative, invalid("negative annual yield"))?;
    let mut huge = revision()?;
    huge.remaining.discount = DailyAct365(RationalRate::new(i64::MAX, 1)?);
    huge.remaining.installments[1].until = BusinessDate::new(2038, 2, 1)?;
    reject(&issued, huge, AssetError::Money(MoneyError::Overflow))?;
    Ok(())
}

#[test]
fn only_the_first_open_boundary_accepts_a_change() -> Result {
    let issued = original()?;
    for (month, lock, expected) in [
        (1, None, AssetError::OutsideRevision),
        (3, None, AssetError::OutsideRevision),
        (1, Some(boundary(2)?), AssetError::PeriodLocked),
        (2, Some(boundary(2)?), AssetError::PeriodLocked),
    ] {
        let mut cmd = revision()?;
        cmd.change.effective_on = boundary(month)?;
        cmd.change.locked_through = lock;
        cmd.remaining.installments.clear();
        assert_eq!(issued.terminate(cmd.change).as_ref().err(), Some(&expected));
        reject(&issued, cmd, expected)?;
    }
    let mut locked = accrue(boundary(3)?)?;
    locked.locked_through = Some(locked.period_end);
    assert_eq!(
        issued.accrue(locked).map(|_| ()),
        Err(AssetError::PeriodLocked)
    );
    let mut mismatched = revision()?;
    mismatched.remaining.start = boundary(1)?;
    reject(
        &issued,
        mismatched,
        AssetError::Invalid("incompatible remaining lease terms"),
    )?;
    let mut election = revision()?;
    election.remaining.mode = UndiscountedSme;
    reject(
        &issued,
        election,
        AssetError::Invalid("incompatible remaining lease terms"),
    )?;
    Ok(())
}

#[test]
fn simultaneous_accrual_and_revision_branch_from_the_same_posted_boundary() -> Result {
    let issued = original()?;
    let mut cmd = revision()?;
    cmd.change.locked_through = Some(boundary(2)?.checked_add_days(-1)?);
    let next = accrue(boundary(3)?)?;
    let mut alternative = revision()?;
    alternative.remaining.installments = vec![invoice(boundary(3)?, 100, 20)];
    alternative.remaining.discount = DailyAct365(RationalRate::new(0, 1)?);
    let barrier = std::sync::Barrier::new(3);
    let (posted, revised, reduced) = std::thread::scope(|scope| {
        let accrual = scope.spawn(|| {
            barrier.wait();
            issued.accrue(next)
        });
        let reduction = scope.spawn(|| {
            barrier.wait();
            issued.modify(alternative)
        });
        barrier.wait();
        let revised = issued.modify(cmd);
        (accrual.join(), revised, reduction.join())
    });
    let posted = posted
        .map_err(|_| AssetError::Invalid("accrual thread"))??
        .lease;
    let reduced = reduced.map_err(|_| AssetError::Invalid("revision thread"))??;
    assert_eq!(
        reduced.effects.rsbu,
        [entry("76.07", "01.03", 29_265), entry("76.07", "91.01", 45),]
    );
    assert_eq!((reduced.lease.version(), reduced.lease.revision()), (3, 2));
    assert_eq!(reduced.lease.balances(), balances(0, 100));
    check_rows(
        &reduced.lease,
        &[ISSUED[0], (100, 20, 0, 100, 0, 100, 0, 0, 0)],
    )?;
    let revised = revised?;
    assert_eq!(posted.balances(), balances(19_510, 19_704));
    assert_eq!((posted.version(), posted.revision()), (3, 1));
    assert_eq!(
        posted.modify(revision()?).map(|_| ()),
        Err(AssetError::OutsideRevision)
    );
    check_rows(&posted, &ISSUED)?;
    assert_eq!(revised.effects.rsbu, [entry("76.07", "01.03", 18_722)]);
    assert!(revised.effects.nu.is_empty());
    let branch = revised.lease;
    assert_eq!(
        (branch.version(), branch.revision(), branch.posted_periods()),
        (3, 2, 1)
    );
    assert_eq!(branch.balances(), balances(10_543, 10_688));
    assert_eq!(branch.current_principal()?, cash(10_688));
    check_rows(&branch, &REVISED)?;
    let first = branch.accrue(next)?.lease;
    assert_eq!(first.balances(), balances(5_271, 4_902));
    assert_eq!(first.current_principal()?, cash(4_902));
    check_pair(&first, balances(10_543, 10_688), balances(5_271, 4_902))?;
    let second = first.accrue(accrue(boundary(4)?)?)?;
    assert_eq!(
        second.effects.rsbu,
        [
            entry("91.02", "76.07", 98),
            entry("26", "02.03", 5_271),
            entry("76.07", "60", 5_000),
            entry("19", "60", 1_100),
        ]
    );
    assert_eq!(second.lease.balances(), balances(0, 0));
    check_rows(&second.lease, &REVISED)?;
    let end = first.terminate(change(boundary(3)?))?;
    assert_eq!(
        end.effects.rsbu,
        [
            entry("02.03", "01.03", 15_027),
            entry("76.07", "01.03", 4_902),
            entry("91.02", "01.03", 369),
        ]
    );
    assert!(end.effects.nu.is_empty());
    assert!(end.lease.is_terminated());
    assert_eq!(end.lease.balances(), balances(0, 0));
    assert_eq!(end.lease.current_principal()?, cash(0));
    check_pair(&end.lease, balances(5_271, 4_902), balances(0, 0))?;
    check_rows(&end.lease, &REVISED[..2])?;
    check_rows(&first, &REVISED)?;
    unchanged(&issued)
}
