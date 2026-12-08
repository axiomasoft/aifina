//! Independent integer oracle across currency exponents and signed rounding modes.
use aifina_core::{CurrencyCode, Money, RationalRate, RoundingMode};
use aifina_tax::domain::calculator::calculate;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]
    #[test]
    fn exact_rational_rounding(base in -1000000i64..1000000, num in -30000i64..30000, den in 1i64..30000, exponent in 0u8..=6) {
        use RoundingMode::*;
        for mode in [HalfEven, HalfUp, Floor, Ceil, WholeUnitHalfUp] {
            let unit = if mode == WholeUnitHalfUp {10_i64.pow(u32::from(exponent))} else {1};
            let n = base * num;
            let d = den * unit;
            let floor = n.div_euclid(d);
            let rem = n.rem_euclid(d);
            let up = match mode {
                Floor => false,
                Ceil => rem > 0,
                HalfEven if rem * 2 == d => floor % 2 != 0,
                _ if rem * 2 == d => n > 0,
                _ => rem * 2 > d,
            };
            let actual = calculate(Money::new(base,CurrencyCode::USD).expect("bounded base"), RationalRate {num,den},mode,exponent).expect("bounded amount");
            prop_assert_eq!(actual.minor,(floor + i64::from(up))*unit);
        }
    }
}

#[test]
fn aggregate_only_taxable_lines_before_rounding() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_core::{BusinessDate, TaxId};
    use aifina_tax::domain::quote::{Basis, Rule, quote_lines, total};
    use std::collections::BTreeMap;
    let date = BusinessDate::parse("2026-03-01")?;
    let input = CurrencyCode::parse("XXX")?;
    let output = CurrencyCode::parse("XTS")?;
    let rule = Rule {
        rule_code: "charge".into(),
        valid_from: date,
        valid_to: None,
        rate_num: 1,
        rate_den: 1,
        rounding_mode: RoundingMode::HalfUp,
        condition_cel: "eligible".into(),
        minimum: None,
        maximum: None,
        repartition: BTreeMap::from([("alpha".into(), 1), ("beta".into(), 1)]),
        gl_role: "charge".into(),
        legal_source_ref: "contract".into(),
    };
    let id = TaxId::generate();
    let mut rules = BTreeMap::from([(id.clone(), rule)]);
    let money = |minor, currency| Money { minor, currency };
    let mk_b = |a, r| Basis {
        amount: money(a, input),
        reporting_amount: money(r, output),
        exponent: 2,
        reporting_exponent: 2,
    };
    for polarity in [-1, 1] {
        let basis = mk_b(4 * polarity, 362 * polarity);
        let mut lines = [(1, true), (2, false), (1, true)].map(|(n, yes)| {
            (
                money(n * polarity, input),
                BTreeMap::from([("eligible".into(), cel::Value::Bool(yes))]),
            )
        });
        let run = |lines: &[_]| quote_lines(basis.clone(), date, &rules, lines, || || false);
        let q = run(&lines)?;
        assert_eq!(
            total(output, q.legs.iter().map(|l| l.reporting_tax))?.minor,
            181 * polarity
        );
        assert_eq!(
            total(input, q.legs.iter().map(|l| l.tax))?.minor,
            2 * polarity
        );
        lines.reverse();
        assert_eq!(run(&lines)?.legs, q.legs);
        lines[0].0.currency = output;
        assert!(run(&lines).is_err());
    }
    let basis = mk_b(10, 40);
    let line = [(
        basis.amount,
        BTreeMap::from([("eligible".into(), cel::Value::Bool(true))]),
    )];
    rules.get_mut(&id).ok_or("missing rule")?.maximum = Some(money(3, input));
    let q = quote_lines(basis.clone(), date, &rules, &line, || || false)?;
    assert_eq!(
        total(output, q.legs.iter().map(|l| l.reporting_tax))?.minor,
        12
    );
    rules.get_mut(&id).ok_or("missing rule")?.minimum = Some(money(1, output));
    assert!(quote_lines(basis, date, &rules, &line, || || false).is_err());
    Ok(())
}

#[test]
fn boundary_rounding_errors_and_single_step_whole_unit() -> Result<(), Box<dyn std::error::Error>> {
    use RoundingMode::*;
    let m = |minor| Money::new(minor, CurrencyCode::USD);
    for (base, num, den, exp) in [
        (100, 1, 0, 2),
        (100, 1, -2, 2),
        (100, 1, 2, 7),
        (aifina_core::MAX_GL_MINOR, 2, 1, 2),
    ] {
        assert!(calculate(m(base)?, RationalRate { num, den }, HalfUp, exp).is_err());
    }
    for (base, num, den, mode, exp, want) in [
        (-1, 1, 2, Floor, 2, -1),
        (-3, 1, 2, Floor, 2, -2),
        (-1, 1, 2, Ceil, 2, 0),
        (-1, 1, 2, HalfUp, 2, -1),
        (-1, 1, 2, HalfEven, 2, 0),
        (-3, 1, 2, HalfEven, 2, -2),
        (1, 1, 2, WholeUnitHalfUp, 0, 1),
        (-1, 1, 2, WholeUnitHalfUp, 0, -1),
        (100, 499, 1000, WholeUnitHalfUp, 2, 0),
        (100, 500, 1000, WholeUnitHalfUp, 2, 100),
        (-100, 500, 1000, WholeUnitHalfUp, 2, -100),
        (1000, 4999, 10000, WholeUnitHalfUp, 3, 0),
        (1000, 5000, 10000, WholeUnitHalfUp, 3, 1000),
    ] {
        assert_eq!(
            calculate(m(base)?, RationalRate { num, den }, mode, exp)?.minor,
            want
        );
    }
    Ok(())
}

#[test]
fn version_matrix_and_parent_slot_authority() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_tax::application::activation::{check_overlay, requires_install};
    use semver::{Version, VersionReq};
    use std::collections::BTreeSet;
    let v = Version::new(1, 0, 0);
    let next = Version::new(2, 0, 0);
    let current = Some((&v, "a"));
    assert!(!requires_install(current, &v, "a", &v, &v)?);
    for (cur, ver, dig, min, want) in [
        (current, &v, "b", &v, "aifina.tax.manifest_digest_conflict"),
        (
            Some((&next, "b")),
            &v,
            "a",
            &v,
            "aifina.tax.tuf_rollback_detected",
        ),
        (
            current,
            &next,
            "b",
            &next,
            "aifina.tax.min_core_abi_unsupported",
        ),
    ] {
        let code = requires_install(cur, ver, dig, min, &v)
            .err()
            .ok_or("accepted invalid version")?
            .code;
        assert_eq!(code, want);
    }
    assert!(requires_install(current, &next, "b", &v, &v)?);
    let slots = BTreeSet::from(["rate".into()]);
    check_overlay(&v, &VersionReq::parse("^1")?, &slots, &slots)?;
    assert!(check_overlay(&v, &VersionReq::parse("^2")?, &slots, &slots).is_err());
    assert!(check_overlay(&v, &VersionReq::STAR, &BTreeSet::new(), &slots).is_err());
    Ok(())
}
