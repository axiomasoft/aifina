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
    for polarity in [-1, 1] {
        let basis = Basis {
            amount: money(4 * polarity, input),
            reporting_amount: money(362 * polarity, output),
            exponent: 2,
            reporting_exponent: 2,
        };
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
    let basis = Basis {
        amount: money(10, input),
        reporting_amount: money(40, output),
        exponent: 2,
        reporting_exponent: 2,
    };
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
fn version_matrix_and_parent_slot_authority() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_tax::application::activation::{check_overlay, requires_install};
    use semver::{Version, VersionReq};
    use std::collections::BTreeSet;
    let v = Version::new(1, 0, 0);
    let next = Version::new(2, 0, 0);
    let current = Some((&v, "a"));
    assert!(!requires_install(current, &v, "a", &v, &v)?);
    assert_eq!(
        requires_install(current, &v, "b", &v, &v)
            .err()
            .ok_or("accepted invalid version")?
            .code,
        "aifina.tax.manifest_digest_conflict"
    );
    assert_eq!(
        requires_install(Some((&next, "b")), &v, "a", &v, &v)
            .err()
            .ok_or("accepted invalid version")?
            .code,
        "aifina.tax.tuf_rollback_detected"
    );
    assert_eq!(
        requires_install(current, &next, "b", &next, &v)
            .err()
            .ok_or("accepted invalid version")?
            .code,
        "aifina.tax.min_core_abi_unsupported"
    );
    assert!(requires_install(current, &next, "b", &v, &v)?);
    let slots = BTreeSet::from(["rate".into()]);
    check_overlay(&v, &VersionReq::parse("^1")?, &slots, &slots)?;
    assert!(check_overlay(&v, &VersionReq::parse("^2")?, &slots, &slots).is_err());
    assert!(check_overlay(&v, &VersionReq::STAR, &BTreeSet::new(), &slots).is_err());
    Ok(())
}
