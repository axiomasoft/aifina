use super::*;
use aifina_ledger::domain::month_close::precheck::PrecheckSeverity;
use aifina_ledger::domain::month_close::precheck::PrecheckSeverity::{Blocking, Warning};

const PERIOD: &str = "2026-03";
const TAX: &str = "settlement";
const FAILED: &str = "signed pack control failed";
type Evidence = (&'static str, PrecheckSeverity, &'static str, &'static str);

#[rustfmt::skip]
pub(super) const EXPECT:[Evidence;36]=[
    ("MC-01",Blocking,PERIOD,"off-balance trial balance mismatch"),
    ("MC-02",Blocking,"stock","negative balance -1"),
    ("MC-03",Blocking,PERIOD,"inverted liability balance"),
    ("MC-04",Blocking,"transfer","transit 3d > 2d"),
    ("MC-05",Blocking,PERIOD,"unsettled acquiring batch"),
    ("MC-06",Blocking,PERIOD,"unresolved suspense postings"),
    ("MC-07",Blocking,PERIOD,"cash limit exceeded"),
    ("MC-08",Blocking,"ar","unclosed AR advance 1"),
    ("MC-09",Blocking,"ap","unclosed AP advance 1"),
    ("MC-10",Blocking,PERIOD,"open items differ from control accounts"),
    ("MC-11",Blocking,PERIOD,"payroll control mismatch"),
    ("MC-12",Blocking,PERIOD,"allowance differs from aging schedule"),
    ("MC-13",Blocking,PERIOD,"stale supplier advance"),
    ("MC-14",Blocking,PERIOD,"overdue accountable advance"),
    ("MC-15",Blocking,PERIOD,"debt beyond limitation period"),
    ("MC-16",Blocking,TAX,FAILED),
    ("MC-17",Blocking,TAX,FAILED),
    ("MC-18",Blocking,TAX,FAILED),
    ("MC-19",Blocking,TAX,FAILED),
    ("MC-20",Blocking,TAX,FAILED),
    ("MC-21",Blocking,TAX,FAILED),
    ("MC-22",Blocking,TAX,FAILED),
    ("MC-23",Blocking,TAX,FAILED),
    ("MC-24",Blocking,TAX,FAILED),
    ("MC-25",Blocking,TAX,FAILED),
    ("MC-26",Blocking,TAX,FAILED),
    ("MC-27",Blocking,PERIOD,"incomplete depreciation schedule"),
    ("MC-28",Blocking,PERIOD,"incomplete lease charges"),
    ("MC-29",Blocking,PERIOD,"commissioned asset still under construction"),
    ("MC-30",Blocking,PERIOD,"invalid currency revaluation"),
    ("MC-31",Blocking,PERIOD,"incomplete releases or provisions"),
    ("MC-32",Blocking,PERIOD,"cost accounts or work in progress unresolved"),
    ("MC-33",Blocking,PERIOD,"period result not closed"),
    ("MC-34",Blocking,PERIOD,"deferred tax identity mismatch"),
    ("MC-35",Blocking,PERIOD,"unexplained reconciliation bridge"),
    ("MC-36",Warning,PERIOD,"period flux or annual statement exception"),
];

fn check(
    snapshot: &MonthCloseSnapshot,
    rules: &MonthCloseRules,
    expected: &[Evidence],
) -> TestResult {
    let report = snapshot.evaluate(PERIOD, rules)?;
    assert_eq!(report.posting_period, PERIOD);
    assert_eq!(report.checks_evaluated, 36);
    assert_eq!(
        report
            .findings
            .iter()
            .map(|f| (
                f.rule_code.as_str(),
                f.severity,
                f.object_ref.as_str(),
                f.message.as_str()
            ))
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(report.passed, expected.iter().all(|e| e.1 == Warning));
    Ok(())
}

fn set_tax(snapshot: &mut MonthCloseSnapshot, values: &[(&str, i64)]) -> TestResult {
    let inputs = snapshot.tax.get_mut(TAX).ok_or("missing tax object")?;
    for &(key, value) in values {
        *inputs.get_mut(key).ok_or(key.to_owned())? = value;
    }
    Ok(())
}

// For unsigned counts zero is the lower domain bound. Exercise 0, 1 and 2.
// For negative stock the source map only contains disallowed balances.
fn set(s: &mut MonthCloseSnapshot, number: usize, index: usize) -> TestResult {
    let l = &mut s.ledger;
    let f = &mut s.statements;
    let n = [-1, 0, 1][index];
    let count = [0, 1, 2][index];
    let mismatch = Reconciliation {
        ledger_minor: n,
        control_minor: 0,
    };
    match number {
        1 => l.off_balance_imbalance_minor = n,
        2 => {
            if index == 0 {
                s.precheck
                    .negative_disallowed_balances
                    .insert("stock".into(), -1);
            }
        }
        3 => l.inverted_liabilities = count,
        4 => s.precheck.open_transit_5701.push((
            "transfer".into(),
            BusinessDate::parse(["2026-03-30", "2026-03-27", "2026-03-26"][index])?,
        )),
        5 => l.acquiring_age_days = [4, 5, 6][index],
        6 => l.suspense_balance_minor = n,
        7 => l.cash_limit_excess_minor = u64::from(count),
        8 => {
            s.precheck.unclosed_ar_advances.insert("ar".into(), n);
        }
        9 => {
            s.precheck.unclosed_ap_advances.insert("ap".into(), n);
        }
        10 => l.open_items = mismatch,
        11 => l.payroll = mismatch,
        12 => l.doubtful_debt = mismatch,
        13 => l.supplier_advance_days = [59, 60, 61][index],
        14 => l.overdue_staff_advances = count,
        15 => l.debt_age_days = [1094, 1095, 1096][index],
        16 => set_tax(s, &[("advance_tax_due", n)])?,
        17 => set_tax(s, &[("advance_deduction_due", n)])?,
        18 => set_tax(s, &[("prohibited_input_credit", n)])?,
        19 => set_tax(s, &[("purchase_book_difference", n)])?,
        20 => set_tax(s, &[("obsolete_rate_shipments", n)])?,
        21 => set_tax(s, &[("income_minor", 2_000_000_000 + n)])?,
        22 => set_tax(s, &[("ineligible_lot_expenses", n)])?,
        23 => set_tax(s, &[("income_register_net", n)])?,
        24 => set_tax(
            s,
            &[
                ("director_subject", 1),
                ("director_base_minor", 2_709_300 + n),
            ],
        )?,
        25 => set_tax(
            s,
            &[
                ("reduced_contributions", 1),
                ("eligible_activity", 1),
                ("qualifying_share_bps", 7000 + n),
            ],
        )?,
        26 => set_tax(s, &[("agent_tax_due", n)])?,
        27 => f.missing_depreciation = count,
        28 => f.incomplete_leases = count,
        29 => f.commissioned_capex_days = [29, 30, 31][index],
        30 => f.fx_exceptions = count,
        31 => f.missing_accruals = count,
        32 => f.open_cost_accounts = count, // aggregate includes unclosed account 26
        33 => f.open_result_accounts = count,
        34 => f.identity_residual_minor = [0, 1, 2][index],
        35 => f.bridge_residual_minor = n,
        36 => f.pnl_lines.push(Reconciliation {
            ledger_minor: 130 + n,
            control_minor: 100,
        }),
        _ => return Err("unexpected control".into()),
    }
    Ok(())
}

pub(super) fn matrix(rules: &MonthCloseRules) -> TestResult {
    check(&clean_snapshot(), rules, &[])?;
    let mut combined = clean_snapshot();
    for (number, expected) in (1..=36).zip(EXPECT) {
        let failures = match number {
            2 | 24 | 25 => [true, false, false],
            3 | 7 | 14 | 27 | 28 | 30..=33 | 36 => [false, true, true],
            4 | 5 | 8 | 9 | 13 | 15 | 21 | 29 | 34 => [false, false, true],
            _ => [true, false, true],
        };
        for (index, failed) in failures.into_iter().enumerate() {
            let mut s = clean_snapshot();
            set(&mut s, number, index)?;
            check(
                &s,
                rules,
                if failed {
                    std::slice::from_ref(&expected)
                } else {
                    &[]
                },
            )?;
        }
        let first = failures
            .iter()
            .position(|v| *v)
            .ok_or("no failing sample")?;
        set(&mut combined, number, first)?;
    }
    check(&combined, rules, &EXPECT)?;
    for (band, limit) in [(1, 27_250_000_000), (2, 49_050_000_000)] {
        for (income, failed) in [(limit - 1, false), (limit, false), (limit + 1, true)] {
            let mut s = clean_snapshot();
            set_tax(&mut s, &[("income_minor", income), ("elected_band", band)])?;
            check(&s, rules, if failed { &EXPECT[20..21] } else { &[] })?;
        }
    }
    for (field, number) in [
        ("allocation_difference", 19),
        ("sales_book_difference", 19),
        ("missing_shipment_refs", 17),
    ] {
        for value in [-1, 0, 1] {
            let mut s = clean_snapshot();
            set_tax(&mut s, &[(field, value)])?;
            check(
                &s,
                rules,
                if value == 0 {
                    &[]
                } else {
                    &EXPECT[number - 1..number]
                },
            )?;
        }
    }
    let mut top_band = clean_snapshot();
    set_tax(
        &mut top_band,
        &[("income_minor", i64::MAX), ("elected_band", 3)],
    )?;
    check(&top_band, rules, &[])?;
    for (prior, current, warning) in [
        (0, 0, false),
        (0, -1, true),
        (-100, -129, false),
        (-100, -130, true),
        (i64::MIN, i64::MAX, true),
    ] {
        let mut s = clean_snapshot();
        s.statements.pnl_lines.push(Reconciliation {
            ledger_minor: current,
            control_minor: prior,
        });
        check(&s, rules, if warning { &EXPECT[35..36] } else { &[] })?;
    }
    for (value, fail) in [(i64::MIN, true), (-2, true), (-1, false), (i64::MAX, true)] {
        let mut s = clean_snapshot();
        s.statements.identity_residual_minor = value;
        check(&s, rules, if fail { &EXPECT[33..34] } else { &[] })?;
    }
    for (deducted, remaining) in [(i64::MAX, 1), (i64::MIN, -1)] {
        let mut s = clean_snapshot();
        s.precheck.unclosed_ar_advances.insert(TAX.into(), 1);
        set_tax(
            &mut s,
            &[
                ("advance_tax_deducted", deducted),
                ("unapplied_deduction_due", remaining),
            ],
        )?;
        let e = s.evaluate(PERIOD, rules).err().ok_or("overflow accepted")?;
        assert_eq!((e.status, e.code.as_str()), (422, "aifina.tax.cel_invalid"));
    }
    Ok(())
}
