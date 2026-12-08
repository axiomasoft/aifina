use aifina_core::{CurrencyCode, Money};

use super::sealed_reporting;
use crate::vat::row_codec::{SqlCell, SqlRow};

fn money(minor: i64, currency: CurrencyCode) -> Money {
    Money::new(minor, currency).expect("fixture amount")
}

fn prior_debit(amount: i64, base: i64) -> SqlRow {
    SqlRow(
        [
            ("deductible_vat_minor", SqlCell::Int(amount)),
            ("currency_code", SqlCell::Text("USD".into())),
            ("functional_currency", SqlCell::Text("RUB".into())),
            ("invalid_leg", SqlCell::Int(0)),
            ("reused", SqlCell::Bool(false)),
            ("debit_minor", SqlCell::Int(amount)),
            ("base_minor", SqlCell::Int(base)),
        ]
        .into_iter()
        .map(|(name, cell)| (name.to_owned(), cell))
        .collect(),
    )
}

#[test]
fn actual_balances_include_zero_reporting_tranches() {
    let rows = [
        prior_debit(14, 1437),
        prior_debit(2, 0),
        prior_debit(12, 1078),
    ];
    let usd = |minor| money(minor, CurrencyCode::USD);
    let rub = |minor| money(minor, CurrencyCode::RUB);
    assert_eq!(sealed_reporting(&[], usd(0), CurrencyCode::RUB), Ok(rub(0)));
    assert_eq!(
        sealed_reporting(&rows, usd(28), CurrencyCode::RUB),
        Ok(rub(2515))
    );
    assert_eq!(
        sealed_reporting(&rows, usd(16), CurrencyCode::RUB)
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        sealed_reporting(&[], usd(14), CurrencyCode::RUB)
            .unwrap_err()
            .status,
        409
    );
}

#[test]
fn unsealed_reused_mixed_or_mismatched_debits_cannot_price_a_new_claim() {
    for (column, bad) in [
        ("invalid_leg", SqlCell::Int(1)),
        ("reused", SqlCell::Bool(true)),
        ("currency_code", SqlCell::Text("EUR".into())),
        ("functional_currency", SqlCell::Text("USD".into())),
        ("debit_minor", SqlCell::Int(13)),
        ("deductible_vat_minor", SqlCell::Int(0)),
    ] {
        let mut row = prior_debit(14, 1260);
        row.0.insert(column.into(), bad);
        let error = sealed_reporting(&[row], money(14, CurrencyCode::USD), CurrencyCode::RUB)
            .expect_err(column);
        assert_eq!(
            (error.status, error.code.as_str()),
            (409, "aifina.tax.deduction_valuation_mismatch")
        );
    }
}
