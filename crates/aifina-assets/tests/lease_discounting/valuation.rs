use super::*;

// Independent forward valuation. Find a daily multiplier by integer powers,
// then bisect directly on that multiplier for an implicit quote. At these
// rates, 10^17 leaves room for 365-day powers and every intermediate product.
const UNIT: i128 = 100_000_000_000_000_000;

fn power(mut base: i128, mut n: i64) -> i128 {
    let mut result = UNIT;
    while n > 0 {
        if n & 1 == 1 {
            result = result * base / UNIT;
        }
        n /= 2;
        base = base * base / UNIT;
    }
    result
}

fn daily_multiplier(below: impl Fn(i128) -> bool) -> i128 {
    let (mut low, mut high) = (UNIT, UNIT + UNIT / 500);
    while high - low > 1 {
        let middle = (high + low) / 2;
        if below(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    high
}

fn rounded(value: i128, divisor: i128, mode: RoundingMode) -> Result<i64> {
    Ok(i64::try_from(div_rounded(value, divisor, mode)?).map_err(|_| MoneyError::Overflow)?)
}

fn pv(terms: &LeaseTerms, step: i128, days: &[i64]) -> i128 {
    let mut weight = UNIT;
    let mut total = 0;
    for (p, &length) in terms.installments.iter().zip(days) {
        let next = weight * UNIT / power(step, length);
        let due = if terms.timing == Advance {
            weight
        } else {
            next
        };
        total += due * i128::from(p.net.minor);
        weight = next;
    }
    total
}

fn scenario(seed: usize) -> Result<(LeaseTerms, Vec<LeasePeriod>, i128)> {
    // Every 90 successive cases visit the full timing × election × method × rounding grid.
    let months = 2 + seed % 119;
    let percent = 1 + ((seed * 17 + seed / 90 * 7) % 45) as i64;
    let rate = RationalRate::new(percent, 100)?;
    let annual = i128::from(percent) * UNIT / 100;
    let method = seed / 6 % 3;
    let mut terms = LeaseTerms {
        start: BusinessDate::new(2023, 12, 17)?,
        installments: Vec::new(),
        timing: [Advance, Arrears][seed % 2],
        mode: [Discounted, UndiscountedSme, ShortOrLowValue][seed / 2 % 3],
        discount: if method == 0 {
            MonthlyNominal(rate)
        } else {
            DailyAct365(rate)
        },
        rounding: [HalfUp, HalfEven, Floor, Ceil, WholeUnitHalfUp][seed / 18 % 5],
    };
    let mut from = terms.start;
    let mut lengths = Vec::new();
    let mut nominal = 0;
    for i in 0..months {
        let day = 12 + ((seed + 7 * i) % 15) as i8;
        let until = BusinessDate::new(2024 + (i / 12) as i16, (i % 12 + 1) as i8, day)?;
        let days = (until.to_utc_midnight_ms()? - from.to_utc_midnight_ms()?) / 86_400_000;
        lengths.push(if method == 0 { 1 } else { days });
        let net = 1_000_000 + ((seed * 919 + i * 811) % 40_000) as i64;
        let vat = rounded(
            i128::from(net) * if i < months / 2 { 20 } else { 22 },
            100,
            HalfUp,
        )?;
        terms.installments.push(invoice(until, net, vat));
        nominal += net;
        from = until;
    }

    let mut step = if method == 0 {
        UNIT + annual / 12
    } else {
        daily_multiplier(|x| power(x, 365) < UNIT + annual)
    };
    let value = pv(&terms, step, &lengths);
    let mut yield_rate = annual;
    let mut basis = rounded(value, UNIT, terms.rounding)?;
    if method == 2 {
        basis = rounded(value, UNIT, if percent == 45 { Ceil } else { Floor })?;
        terms.discount = XirrExact(cash(basis));
        if terms.mode == Discounted {
            step = daily_multiplier(|x| pv(&terms, x, &lengths) > i128::from(basis) * UNIT);
            yield_rate = power(step, 365) - UNIT;
        }
    }
    if terms.mode != Discounted {
        yield_rate = 0;
        basis = if terms.mode == UndiscountedSme {
            nominal
        } else {
            0
        };
    }
    let mut expected = Vec::new();
    let mut debt = basis;
    let mut rou = basis;
    from = terms.start;
    for (i, &payment) in terms.installments.iter().enumerate() {
        let opening = balances(rou, debt);
        let rent = if terms.mode == ShortOrLowValue {
            0
        } else {
            payment.net.minor
        };
        let principal = if terms.mode != Discounted {
            rent
        } else if i + 1 == months {
            debt
        } else if terms.timing == Advance && i + 2 == months {
            // The final advance is due before its service interval begins.
            debt - terms.installments[i + 1].net.minor
        } else {
            let base = i128::from(if terms.timing == Advance {
                debt - rent
            } else {
                debt
            });
            let interest = if method == 0 {
                rounded(base * i128::from(percent), 1200, terms.rounding)?
            } else {
                rounded(
                    base * (power(step, lengths[i]) - UNIT),
                    UNIT,
                    terms.rounding,
                )?
            };
            rent - interest
        };
        let depreciation = if i + 1 == months {
            rou
        } else {
            rounded(i128::from(rou), (months - i) as i128, terms.rounding)?
        };
        debt -= principal;
        rou -= depreciation;
        expected.push(LeasePeriod {
            from,
            payment,
            opening,
            interest: cash(rent - principal),
            principal: cash(principal),
            depreciation: cash(depreciation),
            closing: balances(rou, debt),
        });
        from = payment.until;
    }
    Ok((terms, expected, yield_rate))
}

// Sum individual maturities using the anniversary of each reporting boundary.
fn current(rows: &[LeasePeriod], advance: bool, prepaid: i64) -> Result<Money> {
    let Some(first) = rows.first() else {
        return Ok(cash(0));
    };
    let day = first.from.inner();
    let limit = BusinessDate::new(day.year() + 1, day.month(), day.day())?;
    let due: i64 = rows
        .iter()
        .filter(|row| {
            if advance {
                row.from < limit
            } else {
                row.payment.until <= limit
            }
        })
        .map(|row| row.principal.minor)
        .sum();
    Ok(cash((due - prepaid).max(0)))
}

#[test]
fn dated_contracts_reconcile_every_posted_period() -> Result {
    for seed in 0..1_000 {
        let (terms, expected, yield_rate) = scenario(seed)?;
        let measured = measure(&terms)?;
        // Compare solved yields at the quoted rate's nano precision.
        assert_eq!(
            rounded(measured.annual_yield, 1_000_000_000, HalfEven)?,
            rounded(yield_rate, UNIT / 1_000_000_000, HalfEven)?,
            "seed {seed}"
        );
        assert_eq!(measured.periods.len(), expected.len());
        let advance = terms.timing == Advance;
        let expense = terms.mode == ShortOrLowValue;
        let prepaid = if advance && !expense {
            expected[0].payment.net.minor
        } else {
            0
        };
        let (mut gross, mut vat) = (0, 0);
        if !expense {
            for p in &terms.installments {
                gross += p.net.minor + p.vat.minor;
                vat += p.vat.minor;
            }
        }
        let initial = expected[0].opening.rou.minor;
        let mut unearned = gross - vat - initial;
        let mut before = balances(initial, initial - prepaid);
        let recognition = recognize(contract(terms)?)?;
        let mut lease = recognition.lease;
        assert_eq!(*lease.key(), contract_key()?);
        assert_eq!(lease.balances(), before);
        assert_eq!(
            lease.current_principal()?,
            current(&expected, advance, prepaid)?
        );
        let mut opening_entries = Vec::new();
        if !expense {
            opening_entries.push(entry("01.03", "76.07", initial));
            if advance {
                opening_entries.push(entry("76.07", "60", prepaid));
            }
        }
        assert_eq!(recognition.effects.rsbu, opening_entries);
        assert!(recognition.effects.nu.is_empty());
        for (i, e) in expected.iter().enumerate() {
            assert_eq!(measured.periods[i], *e, "seed {seed}, row {i}");
            assert_eq!(lease.periods()[i], *e, "seed {seed}, row {i}");
            let posted = lease.accrue(accrue(e.payment.until)?)?;
            let invoice_net = if i == 0 {
                e.payment.net.minor - prepaid
            } else {
                e.payment.net.minor
            };
            let effects: Vec<_> = [
                entry("91.02", "76.07", e.interest.minor),
                entry("26", "02.03", e.depreciation.minor),
                entry(if expense { "26" } else { "76.07" }, "60", invoice_net),
                entry("19", "60", e.payment.vat.minor),
            ]
            .into_iter()
            .filter(|line| line.amount.minor > 0)
            .collect();
            assert_eq!(posted.effects.rsbu, effects);
            assert_eq!(posted.effects.nu, [entry("26", "60", e.payment.net.minor)]);
            lease = posted.lease;
            if !expense {
                gross -= e.payment.net.minor + e.payment.vat.minor;
                vat -= e.payment.vat.minor;
                unearned -= e.interest.minor;
            }
            assert_eq!(lease.balances(), e.closing);
            assert_eq!(lease.balances().liability, cash(gross - unearned - vat));
            assert_eq!(
                lease.current_principal()?,
                current(&expected[i + 1..], advance, 0)?
            );
            check_pair(&lease, before, e.closing)?;
            before = e.closing;
        }
        assert_eq!((gross, unearned, vat), (0, 0, 0));
        assert_eq!(lease.balances(), balances(0, 0));
    }
    Ok(())
}

fn leap_terms() -> Result<LeaseTerms> {
    Ok(LeaseTerms {
        start: BusinessDate::new(2024, 2, 29)?,
        installments: vec![
            invoice(BusinessDate::new(2025, 2, 28)?, 300, 60),
            invoice(BusinessDate::new(2025, 3, 1)?, 301, 66),
        ],
        timing: Arrears,
        mode: Discounted,
        discount: MonthlyNominal(RationalRate::new(1, 100)?),
        rounding: HalfUp,
    })
}

#[test]
fn repeating_nominal_factor_keeps_exact_interest_ties_and_integral_pv() -> Result {
    let mut terms = leap_terms()?;
    for p in &mut terms.installments {
        p.net = cash(1_502);
    }
    // First interest is exactly 3000 / 1200 before rounding (3001 / 1200 for Ceil).
    for (mode, pv, first, last, first_depr) in [
        (HalfUp, 3000, 3, 1, 1500),
        (HalfEven, 3000, 2, 2, 1500),
        (Floor, 3000, 2, 2, 1500),
        (Ceil, 3001, 3, 0, 1501),
        (WholeUnitHalfUp, 3000, 0, 4, 1500),
    ] {
        terms.rounding = mode;
        let rows = measure(&terms)?.periods;
        assert_eq!(rows[0].opening, balances(pv, pv));
        assert_eq!(rows[0].interest, cash(first));
        assert_eq!(rows[0].depreciation, cash(first_depr));
        assert_eq!(rows[1].interest, cash(last));
        assert_eq!(rows[1].principal, cash(1502 - last));
        assert_eq!(rows[1].closing, balances(0, 0));
    }
    terms.rounding = Ceil;
    terms.installments.truncate(1);
    terms.installments[0].net = cash(960_800_000_000_000);
    // 960800 × 1200 / 1201 = 960000. A truncated monthly factor adds one minor.
    let row = &measure(&terms)?.periods[0];
    assert_eq!(row.principal, cash(960_000_000_000_000));
    assert_eq!(row.interest, cash(800_000_000_000));
    Ok(())
}

#[test]
fn leap_day_anniversary_and_zero_yield_preserve_minor_units() -> Result {
    let zero = RationalRate::new(0, 1)?;
    for method in [
        MonthlyNominal(zero),
        DailyAct365(zero),
        XirrExact(cash(603)),
    ] {
        for (timing, debt, current_due) in [(Arrears, 603, 302), (Advance, 301, 0)] {
            let mut terms = leap_terms()?;
            terms.installments[0].net = cash(302);
            terms.rounding = WholeUnitHalfUp;
            terms.discount = method;
            terms.timing = timing;
            let issued = recognize(contract(terms)?)?.lease;
            assert_eq!(issued.balances(), balances(603, debt));
            assert_eq!(issued.current_principal()?, cash(current_due));
            for (row, (principal, charge)) in issued.periods().iter().zip([(302, 300), (301, 303)])
            {
                assert_eq!(row.interest, cash(0));
                assert_eq!(row.principal, cash(principal));
                assert_eq!(row.depreciation, cash(charge));
            }
            assert_eq!(issued.periods()[1].closing, balances(0, 0));
        }
    }
    Ok(())
}
