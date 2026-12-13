//! Historical earnings, leave, employer benefits and reserve boundary checks.
#![cfg(test)]
#![forbid(unsafe_code)]
use aifina_config_payroll::application::earnings::*;
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, Money, PrefixedUlid, RationalRate, RoundingMode,
};
use aifina_ports::ports::payroll::adjustment::CatalogAttributes;
#[path = "../../../crates/aifina-testkit/fixtures/payroll/earnings.rs"]
mod fixture;

fn rub(n: i64) -> Money {
    Money::new(n, CurrencyCode::RUB).unwrap()
}
fn rate(n: i64, d: i64) -> RationalRate {
    RationalRate::new(n, d).unwrap()
}
fn catalog() -> CatalogAttributes {
    serde_json::from_str(include_str!(
        "../../../packs/ru/release/payroll_components.json"
    ))
    .unwrap()
}
fn date(s: &str) -> BusinessDate {
    BusinessDate::parse(s).unwrap()
}
fn run(start: &str, test: impl FnOnce(&Snapshot<'_>, &mut [EarningsMonth])) {
    let d = date(start);
    let source = PrefixedUlid::generate("doc").unwrap();
    fixture::with_snapshot(
        &source,
        DateRange::new(d, d.checked_add_days(13).unwrap()).unwrap(),
        Event::Travel(1),
        |s| {
            let mut history = s.months.to_vec();
            for (i, m) in (0..12).zip(&mut history) {
                let first = d
                    .inner()
                    .first_of_month()
                    .checked_add(jiff::Span::new().months(i - 12))
                    .unwrap();
                m.start = date(&first.to_string());
                m.calendar_days = first.days_in_month().try_into().unwrap();
            }
            test(s, &mut history)
        },
    );
}
fn sick(cause: &str, years: [i64; 2], tenure_months: u32, prior_days: u32) -> Event {
    Event::Sickness(SickCase {
        cause: cause.into(),
        years: years.map(rub),
        tenure_months,
        prior_days,
    })
}
#[test]
fn minimum_without_earnings_has_no_climate_share() {
    run("2026-02-28", |s, h| {
        for m in &mut *h {
            m.parts.clear();
        }
        let plan = calculate(
            &Snapshot {
                months: h,
                event: sick("01", [0, 0], 59, 0),
                reserve: None,
                ..*s
            },
            &catalog(),
            [7; 32],
        )
        .unwrap();
        assert_eq!(plan.amounts, (rub(96761), rub(271555)));
        assert_eq!(plan.rows.len(), 1);
    });
}
fn year(start: &str, annual_days: u16) -> WorkingYear {
    WorkingYear {
        start: date(start),
        annual_days,
        exclusions: (0, 0),
        balances: (0, 0),
        credited_milli: 0,
        settlement: None,
    }
}
#[test]
fn dated_severance_and_northern_split() {
    for (start, gross) in [("2025-08-31", 10500000), ("2025-09-01", 10291667)] {
        run(start, |s, h| {
            let p = calculate(
                &Snapshot {
                    months: h,
                    event: Event::Severance(21, 247),
                    reserve: None,
                    ..*s
                },
                &catalog(),
                [7; 32],
            )
            .unwrap();
            assert_eq!(p.amounts, (rub(500000), rub(gross)));
        });
    }
    run("2026-01-01", |s, h| {
        for m in &mut *h {
            m.parts[0].amounts = (rub(64460000), rub(35160000));
        }
        let p = calculate(
            &Snapshot {
                months: h,
                event: Event::Vacation(14, year("2026-01-01", 52)),
                reserve: None,
                ..*s
            },
            &catalog(),
            [7; 32],
        )
        .unwrap();
        assert_eq!(p.amounts, (rub(2200000), rub(30800000)));
        assert_eq!(
            p.rows
                .iter()
                .map(|r| (r.pit_income_code.as_str(), r.amount_minor))
                .collect::<Vec<_>>(),
            [("2012", 14000000), ("2006", 16800000)]
        );
    });
}
#[test]
fn indexed_partial_month_and_bonus_conserve_minor_units() {
    let attrs = catalog();
    let mut seed = 0x05ed_0540_u32;
    run("2026-01-01", |s, h| {
        for m in &mut *h {
            m.parts.clear();
            m.calendar_days = 0;
            m.working_units = 0;
        }
        let period = |a, b| DateRange::new(date(a), date(b)).unwrap();
        let periods = [
            period("2025-01-01", "2025-01-31"),
            period("2025-01-01", "2025-03-31"),
            period("2025-01-01", "2025-12-31"),
            period("2024-01-01", "2024-12-31"),
            period("2025-04-01", "2025-06-30"),
        ];
        for i in 0..1000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let salary = 100000 + i64::from(seed % 5000000);
            let climate = i64::from(seed % 100000);
            let days = u8::try_from(seed % 31 + 1).unwrap();
            let hours = seed % 168 + 1;
            let m = &mut h[0];
            m.calendar_days = days;
            m.working_units = hours;
            let part = |a, b, index, earned, bonus_period| EarningsPart {
                amounts: (rub(a), rub(b)),
                index,
                earned,
                bonus_period,
            };
            m.parts = vec![
                part(salary, climate, rate(11, 10), rate(1, 1), None),
                part(10001, 3001, rate(1, 1), rate(1, 2), Some(periods[i % 5])),
            ];
            let eligible = i % 5 < 3;
            let gross = (salary * 11 + 5) / 10 + if eligible { 5001 } else { 0 };
            let north = (climate * 11 + 5) / 10 + if eligible { 1501 } else { 0 };
            let denom = (293000 * i64::from(days) + 15) / 31;
            for (event, daily, units) in [
                (
                    Event::Travel(8),
                    (gross + i64::from(hours) / 2) / i64::from(hours),
                    8,
                ),
                (
                    Event::Vacation(14, year("2026-01-01", 44)),
                    (gross * 10000 + denom / 2) / denom,
                    14,
                ),
            ] {
                let p = calculate(
                    &Snapshot {
                        months: h,
                        event,
                        reserve: None,
                        ..*s
                    },
                    &attrs,
                    [7; 32],
                )
                .unwrap();
                let total = daily * units;
                let share = (total * north + gross / 2) / gross;
                assert_eq!(p.amounts, (rub(daily), rub(total)), "{i} {seed}");
                assert_eq!(
                    p.rows.iter().map(|r| r.amount_minor).sum::<i64>(),
                    total,
                    "{i} {seed}"
                );
                assert_eq!(p.rows[0].amount_minor, total - share, "{i} {seed}");
            }
        }
        h[0].working_units = 0;
        h[0].calendar_days = 0;
        for event in [Event::Travel(8), Event::Vacation(1, year("2026-01-01", 28))] {
            let e = calculate(
                &Snapshot {
                    months: h,
                    event,
                    reserve: None,
                    ..*s
                },
                &attrs,
                [7; 32],
            )
            .err()
            .unwrap();
            assert_eq!(
                (e.status, e.code.as_str()),
                (422, "aifina.payroll.invalid_adjustment")
            );
        }
    });
}
#[test]
fn anniversary_exclusions_carry_and_dismissal() {
    let attrs = catalog();
    for (start, annual, excluded, earned, end) in [
        ("2026-01-14", 28, 14, 0, "2027-01-01"),
        ("2026-01-15", 28, 14, 2333, "2027-01-01"),
        ("2026-01-15", 44, 15, 0, "2027-01-02"),
        ("2026-01-16", 44, 15, 3667, "2027-01-02"),
        ("2026-10-31", 52, 0, 43333, "2027-01-01"),
        ("2026-11-30", 52, 0, 52000, "2027-01-01"),
        ("2026-12-31", 44, 0, 44000, "2027-01-01"),
    ] {
        run(start, |s, h| {
            let y = WorkingYear {
                balances: (3000, 1000),
                credited_milli: 1000,
                exclusions: (excluded, 0),
                ..year("2026-01-01", annual)
            };
            let p = calculate(
                &Snapshot {
                    months: h,
                    event: Event::Compensation(y),
                    reserve: None,
                    ..*s
                },
                &attrs,
                [7; 32],
            )
            .unwrap();
            let l = p.leave.unwrap();
            assert_eq!(
                (l.year.1, l.earned_milli, l.used_milli),
                (date(end), earned - 1000, earned + 2000)
            );
        });
    }
    run("2026-01-01", |s, h| {
        for (ground, used, kept) in [
            ("TK81_1_2", 0, 0),
            ("TK83_1_7", 0, 0),
            ("ordinary", 100, 19900),
            ("ordinary", 20001, 0),
        ] {
            let y = WorkingYear {
                balances: (0, 1000),
                settlement: Some((ground.into(), rub(100004), rub(used))),
                ..year("2026-01-01", 28)
            };
            let p = calculate(
                &Snapshot {
                    months: h,
                    event: Event::Compensation(y),
                    reserve: None,
                    ..*s
                },
                &attrs,
                [7; 32],
            )
            .unwrap();
            assert_eq!(
                p.leave.unwrap().recovery,
                Some((rub(kept), rub(511945 - kept)))
            );
            assert!(p.rows.is_empty());
        }
    });
}
#[test]
fn independent_caps_continuations_minima_and_tenure() {
    let mut attrs = catalog();
    for (tenure, pay) in [
        (59, 409644),
        (60, 546192),
        (61, 546192),
        (95, 546192),
        (96, 682740),
        (97, 682740),
    ] {
        run("2026-12-31", |s, h| {
            for (cause, prior, days) in [
                ("01", 0, 3),
                ("02", 1, 2),
                ("01", 2, 1),
                ("01", 3, 0),
                ("09", 0, 0),
                ("15", 0, 0),
            ] {
                let event = sick(cause, [222500001, 275900001], tenure, prior);
                let p = calculate(
                    &Snapshot {
                        months: h,
                        event,
                        reserve: None,
                        ..*s
                    },
                    &attrs,
                    [7; 32],
                )
                .unwrap();
                assert_eq!(p.amounts, (rub(pay), rub(pay * days)));
                assert_eq!(p.contribution_bases, (rub(0), rub(0)));
                assert_eq!(
                    p.rows.iter().map(|r| r.worked_days_milli).sum::<i64>(),
                    days * 1000
                );
            }
        });
    }
    run("2026-02-28", |s, h| {
        let mut emp = s.employment.clone();
        emp.rk_statutory_bps = 14000;
        emp.fte_fraction_bps = 5000;
        for (years, first, total) in [
            ([500000000, 0], 304795, 914385),
            ([0, 500000000], 377945, 1133835),
            ([0, 0], 67733, 190089),
            ([46720000, 0], 67733, 195733),
        ] {
            let p = calculate(
                &Snapshot {
                    employment: &emp,
                    months: h,
                    event: sick("02", years, 96, 0),
                    reserve: None,
                    ..*s
                },
                &attrs,
                [7; 32],
            )
            .unwrap();
            assert_eq!(p.amounts, (rub(first), rub(total)));
        }
    });
    run("2027-02-28", |s, h| {
        let snap = Snapshot {
            months: h,
            event: sick("01", [0, 0], 60, 0),
            reserve: None,
            ..*s
        };
        let e = calculate(&snap, &attrs, [7; 32]).err().unwrap();
        assert_eq!((e.status, e.detail.as_str()), (422, "missing annual caps"));
        // Test a new edition without assuming publication of a particular statutory minimum.
        let mut next = attrs["employer_benefits"]["2026"].clone();
        next.insert(
            "minimum".into(),
            serde_json::to_string(&rub(3100000)).unwrap(),
        );
        attrs
            .get_mut("employer_benefits")
            .unwrap()
            .insert("2027".into(), next);
        assert_eq!(
            calculate(&snap, &attrs, [7; 32]).unwrap().amounts,
            (rub(110714), rub(310714))
        );
    });
}
#[test]
fn post_use_reserve_and_annual_limit() {
    for (base, insurance) in [
        (4063949, 1500),
        (4063950, 1500),
        (4063951, 1500),
        (297899999, 1510),
        (297900000, 1510),
        (297900001, 1510),
    ] {
        let basis = ReserveBasis {
            ytd: rub(base),
            remaining_milli: 1000,
            bands: vec![
                (rub(4063950), rate(30, 100)),
                (rub(297900000), rate(15, 100)),
            ],
            rates: (rate(151, 1000), rate(1, 1000)),
            tax: Some((rub(50000), rate(1, 10), rub(4999))),
            current: (rub(0), rub(1)),
        };
        let mode = RoundingMode::HalfUp;
        let err = basis
            .contributions(Money::new(1, CurrencyCode::USD).unwrap(), mode)
            .unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.payroll.invalid_adjustment")
        );
        assert_eq!(
            basis.contributions(rub(10000), mode).unwrap(),
            (insurance, 10)
        );
        // A single minor before either boundary splits four into 1 + 3.
        // Each tier rounds to zero, while a single slice of four rounds to one.
        let small = if matches!(base, 4063949 | 297899999) {
            0
        } else {
            1
        };
        assert_eq!(basis.contributions(rub(4), mode).unwrap(), (small, 0));
        let p = basis.targets(rub(10000), mode).unwrap();
        assert_eq!(
            (p.target_bu_minor, p.target_nu_minor),
            (rub(10010 + insurance), rub(5000))
        );
        assert_eq!((p.current_bu_minor, p.current_nu_minor), (rub(0), rub(1)));
    }
}
