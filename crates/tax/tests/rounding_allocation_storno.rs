//! Z171 rounding, deterministic key-ordered allocation, permutation invariance, and full storno tests.

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, Money, RoundingMode, TaxId};
use serde_json::json;
use aifina_tax::adapters::events::read_committed_quote;
use aifina_tax::domain::entry_kind::EntryKind;
use aifina_tax::domain::quote::{Basis, Rule, quote, quote_lines, total, trace_allocation};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn rub(minor: i64) -> Res<Money> {
    Ok(Money::new(minor, CurrencyCode::RUB)?)
}

fn usd(minor: i64) -> Res<Money> {
    Ok(Money::new(minor, CurrencyCode::USD)?)
}

fn rule_one_tenth(mode: RoundingMode) -> Res<Rule> {
    Ok(Rule {
        rule_code: "sales".into(),
        valid_from: BusinessDate::new(2026, 12, 1)?,
        valid_to: Some(BusinessDate::new(2027, 1, 1)?),
        rate_num: 1,
        rate_den: 10,
        rounding_mode: mode,
        condition_cel: "true".into(),
        minimum: None,
        maximum: None,
        repartition: BTreeMap::from([("line_a".into(), 1), ("line_b".into(), 1)]),
        gl_role: "tax_payable".into(),
        entry_kind: EntryKind::TaxOutput,
        legal_source_ref: "synthetic-z171".into(),
    })
}

#[test]
fn z171_whole_doc_vs_split_lines_permutation_and_full_storno() -> Res {
    let date = BusinessDate::new(2026, 12, 12)?;
    let rule_id = TaxId::generate();
    let rule = rule_one_tenth(RoundingMode::HalfUp)?;
    let rules = BTreeMap::from([(rule_id.clone(), rule.clone())]);
    let facts = BTreeMap::new();

    let basis_110 = Basis {
        amount: rub(110)?,
        reporting_amount: rub(110)?,
        exponent: 2,
        reporting_exponent: 2,
    };

    // 1. Whole document 110 @ 1/10 (HalfUp) -> 11 (distributed as 6 + 5 across equal keys, NOT 12).
    let whole = quote(basis_110.clone(), date, &rules, &facts, || || false)?;
    let whole_tax = total(CurrencyCode::RUB, whole.legs.iter().map(|l| l.tax))?;
    assert_eq!(whole_tax, rub(11)?);
    assert_eq!(whole.legs.len(), 2);

    // 2. Two lines 55 + 55 @ 1/10 rounded once over matched basis -> STILL 11 (not 6 + 6 = 12).
    let split = quote_lines(
        basis_110.clone(),
        date,
        &rules,
        &[(rub(55)?, facts.clone()), (rub(55)?, facts.clone())],
        || || false,
    )?;
    let split_tax = total(CurrencyCode::RUB, split.legs.iter().map(|l| l.tax))?;
    assert_eq!(split_tax, rub(11)?);
    assert_eq!(whole.legs, split.legs);

    // 3. Allocation trace exposes rate, currencies, scale, rounding mode, shares, and remainder.
    let trace_ab = trace_allocation(basis_110.clone(), &rule, &["line_a", "line_b"])?;
    let trace_ba = trace_allocation(basis_110, &rule, &["line_b", "line_a"])?;
    assert_eq!((trace_ab.rate_num, trace_ab.rate_den), (1, 10));
    assert_eq!(trace_ab.rounding_mode, RoundingMode::HalfUp);
    assert_eq!((trace_ab.exponent, trace_ab.reporting_exponent), (2, 2));
    assert_eq!(trace_ab.total_tax, rub(11)?);
    assert_eq!(trace_ab.remainder, rub(1)?);
    assert_eq!(trace_ab.shares, trace_ba.shares);
    assert_eq!(
        total(CurrencyCode::RUB, trace_ab.shares.values().copied())?,
        rub(11)?
    );

    // 4. Full storno (-110 / -55 - 55) cancels base and tax exactly to zero.
    let rev_basis = Basis {
        amount: rub(-110)?,
        reporting_amount: rub(-110)?,
        exponent: 2,
        reporting_exponent: 2,
    };
    let storno = quote_lines(
        rev_basis,
        date,
        &rules,
        &[(rub(-55)?, facts.clone()), (rub(-55)?, facts.clone())],
        || || false,
    )?;
    let net_base = total(
        CurrencyCode::RUB,
        split.legs.iter().chain(&storno.legs).map(|l| l.base),
    )?;
    let net_tax = total(
        CurrencyCode::RUB,
        split.legs.iter().chain(&storno.legs).map(|l| l.tax),
    )?;
    assert_eq!(net_base, rub(0)?);
    assert_eq!(net_tax, rub(0)?);

    // 5. Dual currency (USD document -> RUB reporting) keeps both currencies intact.
    let fx_basis = Basis {
        amount: usd(110)?,
        reporting_amount: rub(11_000)?,
        exponent: 2,
        reporting_exponent: 2,
    };
    let fx_trace = trace_allocation(fx_basis, &rule, &["line_a", "line_b"])?;
    assert_eq!(fx_trace.base, usd(110)?);
    assert_eq!(fx_trace.total_tax, usd(11)?);
    assert_eq!(fx_trace.reporting_base, rub(11_000)?);
    assert_eq!(fx_trace.total_reporting_tax, rub(1_100)?);

    // 6. Mismatched line sum fails closed (holds compilation), preserving original posting terms.
    let mismatch = quote_lines(
        Basis {
            amount: rub(110)?,
            reporting_amount: rub(110)?,
            exponent: 2,
            reporting_exponent: 2,
        },
        date,
        &rules,
        &[(rub(55)?, facts.clone()), (rub(54)?, facts)],
        || || false,
    )
    .err()
    .ok_or("line sum mismatch must fail")?;
    assert_eq!(
        (mismatch.status, mismatch.code.as_str()),
        (422, "aifina.tax.invalid_rule")
    );

    // Original committed snapshot remains readable with original rounding & rule terms.
    let committed = json!([{}, {}, {
        rule_id.as_str(): {
            "rule_code": "sales",
            "rate_num": 1,
            "rate_den": 10,
            "rounding_mode": "HALF_UP"
        }
    }, {
        "basis": {
            "amount": rub(110)?,
            "reporting_amount": rub(110)?,
            "exponent": 2,
            "reporting_exponent": 2
        },
        "legs": [{
            "rule_id": rule_id,
            "tag": "line_a",
            "base": rub(55)?,
            "tax": rub(6)?,
            "reporting_tax": rub(6)?
        }]
    }]);
    let (terms, read_back) = read_committed_quote(&committed.to_string())?;
    assert_eq!(terms[&rule_id].rounding_mode, RoundingMode::HalfUp);
    assert_eq!(read_back.legs[0].tax, rub(6)?);
    Ok(())
}
