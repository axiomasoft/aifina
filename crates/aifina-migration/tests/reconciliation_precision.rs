//! Gross-side controls are deliberately asymmetric, including the turnover columns.
use aifina_migration::{
    OlapError, OpenItemRow, OsvBalanceRow, ReconDiscrepancy, verify_gate1_arrow_batches,
    verify_gate2_osv_parity, verify_gate3_open_items_60_62,
};
use arrow::array::{ArrayRef, Int64Array, RecordBatch, StringArray};
use std::sync::Arc;
type Error = Box<dyn std::error::Error>;
const KEY: &str = "pty_01J00000000000000000000002";
fn leaf([a, b, c, d, e, f]: [i64; 6]) -> OsvBalanceRow {
    OsvBalanceRow {
        account: "62.01".into(),
        subconto: KEY.into(),
        opening_debit_minor: a,
        opening_credit_minor: b,
        turnover_debit_minor: c,
        turnover_credit_minor: d,
        closing_debit_minor: e,
        closing_credit_minor: f,
    }
}

#[test]
fn one_minor_on_either_journal_side_breaks_balance() -> Result<(), Error> {
    for (dr, cr, delta) in [
        (99, 100, "-1"),
        (101, 100, "1"),
        (100, 99, "1"),
        (100, 101, "-1"),
    ] {
        let batch = RecordBatch::try_from_iter(vec![
            (
                "account",
                Arc::new(StringArray::from(vec!["000.BAL", "000.BAL"])) as ArrayRef,
            ),
            ("debit_minor", Arc::new(Int64Array::from(vec![dr, 0]))),
            ("credit_minor", Arc::new(Int64Array::from(vec![0, cr]))),
        ])?;
        let r = verify_gate1_arrow_batches(&[batch])?;
        assert!(!r.passed);
        assert_eq!(r.debit_minus_credit_minor, delta);
        assert_eq!(r.account_000_subaccount_nets["000.BAL"], delta);
    }
    Ok(())
}

#[test]
fn each_trial_and_open_side_reports_the_exact_signed_difference() -> Result<(), Error> {
    let control = [leaf([11, 17, 20, 30, 31, 47])];
    for (index, (field, expected)) in [
        ("opening_debit_minor", 11),
        ("opening_credit_minor", 17),
        ("turnover_debit_minor", 20),
        ("turnover_credit_minor", 30),
        ("closing_debit_minor", 31),
        ("closing_credit_minor", 47),
        ("open_debit_minor", 31),
        ("open_credit_minor", 47),
    ]
    .into_iter()
    .enumerate()
    {
        for delta in [-1, 1] {
            let mut measures = [11, 17, 20, 30, 31, 47, 31, 47];
            measures[index] += delta;
            let diffs = if index < 6 {
                let r = verify_gate2_osv_parity(&control, &[leaf(measures[..6].try_into()?)])?;
                assert!(!r.passed);
                r.discrepancies
            } else {
                let r = verify_gate3_open_items_60_62(
                    &control,
                    &[OpenItemRow {
                        account: "62.01".into(),
                        subconto: KEY.into(),
                        open_debit_minor: measures[6],
                        open_credit_minor: measures[7],
                    }],
                )?;
                assert!(!r.passed);
                r.discrepancies
            };
            assert_eq!(
                diffs,
                [ReconDiscrepancy {
                    gate: if index < 6 { 2 } else { 3 },
                    account: "62.01".into(),
                    subconto: KEY.into(),
                    field: field.into(),
                    expected_minor: expected,
                    actual_minor: expected + delta,
                    diff_minor: delta
                }]
            );
        }
    }
    Ok(())
}

#[test]
fn wide_totals_match_without_narrowing_but_unrepresentable_evidence_fails() -> Result<(), Error> {
    let control = [leaf([i64::MAX; 6]), leaf([3; 6])];
    assert!(verify_gate2_osv_parity(&control, &[leaf([5; 6]), leaf([i64::MAX - 2; 6])])?.passed);
    assert!(
        matches!(verify_gate2_osv_parity(&control,&[leaf([i64::MAX;6])]),
        Err(OlapError::NumericOverflow(msg)) if msg=="Gate 2 opening_debit_minor outside discrepancy range")
    );
    assert!(matches!(verify_gate3_open_items_60_62(&control,&[]),
        Err(OlapError::NumericOverflow(msg)) if msg=="Gate 3 open_debit_minor outside discrepancy range"));
    Ok(())
}
