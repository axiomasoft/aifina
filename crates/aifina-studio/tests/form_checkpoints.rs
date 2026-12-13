//! Literal revision and monetary oracles for the managed form host.
#![forbid(unsafe_code)]
#![cfg(test)]
use aifina_core::{CurrencyCode, Money, MoneyError, PrefixedUlid};
use aifina_studio::{
    adapters::{form_checkpoint, paste_spreadsheet},
    domain::form_session::{
        DirtyConeDag, FormError, FormSession, PasteTsvRange, parse_excel_money_minor,
    },
    ports::domain_calculator::{AccumulatorView, Calculation, DocState, DomainCalculator},
};
use std::collections::BTreeMap;

fn row(n: u64) -> PrefixedUlid {
    PrefixedUlid::from_parts("row", 0, 0, n).expect("row")
}
fn op(n: u64) -> PrefixedUlid {
    PrefixedUlid::from_parts("cmd", 0, 0, n).expect("op")
}
fn money(n: i64) -> Money {
    Money::new(n, CurrencyCode::EUR).expect("ledger amount")
}
struct Sum;
impl DomainCalculator for Sum {
    fn recalculate_t0(
        &self,
        _: &DocState<'_>,
        cone: &[String],
        view: &AccumulatorView<'_>,
    ) -> Result<Calculation, FormError> {
        assert!(cone.contains(&"sum".to_owned()));
        let mut result = Calculation::default();
        let sum = view.total("amount").ok_or(FormError::InvalidRange)?;
        result.accumulators.insert("sum".into(), sum);
        result.patch.insert((row(1), "sum".into()), sum);
        Ok(result)
    }
}
fn form() -> FormSession {
    let dag = DirtyConeDag::new([("amount".into(), "sum".into())]).expect("acyclic");
    FormSession::new(
        BTreeMap::from([(row(1), BTreeMap::new()), (row(2), BTreeMap::new())]),
        CurrencyCode::EUR,
        2,
        dag,
    )
    .expect("empty form")
}

#[test]
fn checkpoint_is_canonical_and_failure_preserves_the_committed_revision() {
    let mut form = form();
    let receipt = paste_spreadsheet(
        &mut form,
        op(1),
        PasteTsvRange {
            rows: &[row(1), row(2)],
            columns: &["amount"],
            tsv: "12\u{a0}500,50\r\n-0.005",
        },
        &Sum,
    )
    .expect("paste");
    assert_eq!(
        (
            receipt.sequence,
            receipt.cascade_gen,
            receipt.ack_client_op_id
        ),
        (1, 1, op(1))
    );
    assert_eq!(form.rows()[&row(1)]["sum"], money(1_250_049));
    let expected = br#"{"accumulators":{"calculated":{"sum":{"currency":"EUR","minor":"1250049"}},"totals":{"amount":{"currency":"EUR","minor":"1250049"},"sum":{"currency":"EUR","minor":"1250049"}}},"ackClientOpId":"cmd_00000000000000000000000001","cascadeGen":1,"currency":"EUR","dag":{"amount":["sum"]},"rows":{"row_00000000000000000000000001":{"amount":{"currency":"EUR","minor":"1250050"},"sum":{"currency":"EUR","minor":"1250049"}},"row_00000000000000000000000002":{"amount":{"currency":"EUR","minor":"-1"}}},"scale":2,"sequence":1}"#;
    let token = form_checkpoint(&form).expect("real compressor");
    assert_eq!(
        zstd::bulk::decompress(&token.compressed, 1024).expect("frame"),
        expected
    );
    assert_eq!(token.digest, *blake3::hash(expected).as_bytes());
    assert_eq!(
        form.state_token(
            |_, level| {
                assert_eq!(level, 3);
                Err(())
            },
            |_| [0; 32]
        ),
        Err(FormError::StateEncoding)
    );
    assert_eq!(form.sequence(), 1);
    assert_eq!(form.cascade_gen(), 1);
    assert_eq!(form.accumulators().total("amount"), Some(money(1_250_049)));
    assert_eq!(
        form.accumulators().calculated("sum"),
        Some(money(1_250_049))
    );
    assert_eq!(form.rows()[&row(2)]["amount"], money(-1));
}

#[test]
fn clipboard_shapes_rounding_cycles_and_late_cascades() {
    for (input, scale, want) in [
        ("1500", 0, 1500),
        ("1,2345", 3, 1235),
        ("-0,005", 2, -1),
        ("+1.00499", 2, 100),
        ("0", 2, 0),
    ] {
        assert_eq!(parse_excel_money_minor(input, scale), Ok(want));
    }
    for input in ["", "+", "1.2,3", "1,2,3", "1e6", "1_000", "−1"] {
        assert_eq!(
            parse_excel_money_minor(input, 2),
            Err(FormError::InvalidDecimal)
        );
    }
    for edges in [vec![("a", "a")], vec![("a", "b"), ("b", "c"), ("c", "a")]] {
        assert!(matches!(
            DirtyConeDag::new(edges.into_iter().map(|(a, b)| (a.into(), b.into()))),
            Err(FormError::CyclicFormulaDep)
        ));
    }
    let mut form = form();
    let mut apply = |rows: &[PrefixedUlid], columns: &[&str], tsv: &str, n| {
        paste_spreadsheet(&mut form, op(n), PasteTsvRange { rows, columns, tsv }, &Sum)
    };
    apply(&[row(1)], &["amount"], "1\u{202f}234\u{202f}567,80", 1).expect("triads");
    apply(&[row(1)], &["amount", "cost"], "1\u{2009}000.50\t-0.005", 2).expect("two cells");
    for (rows, cols, text) in [
        (vec![], vec!["amount"], "1"),
        (vec![row(1)], vec![], "1"),
        (vec![row(3)], vec!["amount"], "1"),
        (vec![row(1), row(1)], vec!["amount"], "1\n2"),
        (vec![row(1)], vec!["amount", "amount"], "1\t2"),
        (vec![row(1)], vec!["amount"], "1\t2"),
        (vec![row(1)], vec!["amount"], "1\n2"),
        (vec![row(1), row(2)], vec!["amount"], "1"),
        (vec![row(1)], vec!["amount", "cost"], "1"),
    ] {
        assert_eq!(apply(&rows, &cols, text, 3), Err(FormError::InvalidRange));
    }
    for bad in ["12 34", "1\u{a0}\u{a0}000", "1.2 345", "1 0000", "1 2 3"] {
        assert_eq!(
            apply(&[row(1)], &["amount"], bad, 3),
            Err(FormError::InvalidDecimal)
        );
    }
    assert_eq!(
        apply(&[row(1), row(2)], &["amount"], "9999999999999.99\n0.01", 3),
        Err(FormError::Money(MoneyError::AmountOutOfRange(
            1_000_000_000_000_000
        )))
    );
    let mut late = Calculation::default();
    late.patch.insert((row(1), "amount".into()), money(99));
    assert_eq!(form.apply_t1(1, late), Err(FormError::StaleCascade));
    assert_eq!((form.sequence(), form.cascade_gen()), (2, 2));
    assert_eq!(form.ack_client_op_id(), Some(&op(2)));
    assert_eq!(form.rows()[&row(1)]["amount"], money(100_050));
    assert_eq!(form.rows()[&row(1)]["cost"], money(-1));
    assert!(form.rows()[&row(2)].is_empty());
    assert_eq!(form.accumulators().total("amount"), Some(money(100_050)));
    assert_eq!(form.accumulators().calculated("sum"), Some(money(100_050)));
}
