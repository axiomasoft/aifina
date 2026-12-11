//! 3-Gate 1C migration reconciliation tests (`aifina-migration`, moved from `aifina-olap`).

use std::sync::Arc;

use aifina_migration::{
    OpenItemRow, OsvBalanceRow, encode_3gate_report_arrow_ipc, run_3gate_reconciliation,
};
use aifina_olap::read_arrow_ipc_stream;
use arrow::array::{BooleanArray, Int64Array, RecordBatch, StringArray};
use arrow::datatypes::{DataType, Field, Schema};

#[test]
fn mig_3gate_recon_catches_000_bal_000_unm_and_41_01_lot_and_emits_arrow_ipc() -> Result<(), String>
{
    let schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new("debit_minor", DataType::Int64, false),
        Field::new("credit_minor", DataType::Int64, false),
    ]));

    let balanced_batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(StringArray::from(vec![
                "000.BAL", "51", "000.BAL", "60.01", "41.01", "000.BAL", "000.BAL", "80.09",
            ])),
            Arc::new(Int64Array::from(vec![
                500_000, 500_000, 0, 0, 200_000, 0, 200_000, 0,
            ])),
            Arc::new(Int64Array::from(vec![
                0, 0, 500_000, 500_000, 0, 200_000, 0, 200_000,
            ])),
        ],
    )
    .map_err(|e| e.to_string())?;

    let osv_1c = vec![
        OsvBalanceRow {
            account: "60.01".to_owned(),
            subconto: "INN:7707083893".to_owned(),
            closing_credit_minor: 500_000,
            ..OsvBalanceRow::default()
        },
        OsvBalanceRow {
            account: "41.01".to_owned(),
            subconto: "LOT-FIFO-001".to_owned(),
            closing_debit_minor: 200_000,
            ..OsvBalanceRow::default()
        },
        OsvBalanceRow {
            account: "51".to_owned(),
            subconto: "SBER-MAIN".to_owned(),
            closing_debit_minor: 500_000,
            ..OsvBalanceRow::default()
        },
    ];
    let open_items = vec![
        OpenItemRow {
            account: "60.01".to_owned(),
            subconto: "INN:7707083893".to_owned(),
            open_debit_minor: 0,
            open_credit_minor: 500_000,
        },
        OpenItemRow {
            account: "41.01".to_owned(),
            subconto: "LOT-FIFO-001".to_owned(),
            open_debit_minor: 200_000,
            open_credit_minor: 0,
        },
    ];

    let ok_report = run_3gate_reconciliation(
        std::slice::from_ref(&balanced_batch),
        &osv_1c,
        &osv_1c,
        &open_items,
    )
    .map_err(|e| e.to_string())?;
    assert!(ok_report.passed);
    assert!(ok_report.gate1.passed);
    assert!(ok_report.gate2.passed);
    assert!(ok_report.gate3.passed);
    assert_eq!(ok_report.gate3.keys_checked, 2);

    // Non-zero `000.BAL` fails Gate 1.
    let nonzero_000_bal = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(StringArray::from(vec!["000.BAL", "51"])),
            Arc::new(Int64Array::from(vec![100, 0])),
            Arc::new(Int64Array::from(vec![0, 100])),
        ],
    )
    .map_err(|e| e.to_string())?;
    let rep_bal = run_3gate_reconciliation(&[nonzero_000_bal], &osv_1c, &osv_1c, &open_items)
        .map_err(|e| e.to_string())?;
    assert!(!rep_bal.passed);
    assert!(!rep_bal.gate1.passed);
    assert_eq!(rep_bal.gate1.account_000_net_minor, "100");

    // Any row on `000.UNM` fails Gate 1.
    let unmapped_000_unm = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(StringArray::from(vec!["000.UNM", "000.UNM"])),
            Arc::new(Int64Array::from(vec![500, 0])),
            Arc::new(Int64Array::from(vec![0, 500])),
        ],
    )
    .map_err(|e| e.to_string())?;
    let rep_unm = run_3gate_reconciliation(&[unmapped_000_unm], &osv_1c, &osv_1c, &open_items)
        .map_err(|e| e.to_string())?;
    assert!(!rep_unm.passed);
    assert_eq!(rep_unm.gate1.account_000_unm_rows, 2);

    // 1-kopeck mismatch on open warehouse lot `41.01` fails Gate 3.
    let mut bad_lot_items = open_items;
    bad_lot_items[1].open_debit_minor = 199_999;
    let rep_41 = run_3gate_reconciliation(
        std::slice::from_ref(&balanced_batch),
        &osv_1c,
        &osv_1c,
        &bad_lot_items,
    )
    .map_err(|e| e.to_string())?;
    assert!(!rep_41.passed);
    assert!(!rep_41.gate3.passed);
    assert_eq!(rep_41.gate3.discrepancies[0].diff_minor, -1);

    // Arrow IPC encoding parity.
    let ok_jcs = aifina_core::canonicalize_jcs_string(&ok_report).map_err(|e| e.to_string())?;
    let fail_jcs = aifina_core::canonicalize_jcs_string(&rep_41).map_err(|e| e.to_string())?;
    let ok_ipc = encode_3gate_report_arrow_ipc(&ok_report, &ok_jcs).map_err(|e| e.to_string())?;
    let fail_ipc = encode_3gate_report_arrow_ipc(&rep_41, &fail_jcs).map_err(|e| e.to_string())?;
    assert_ne!(ok_ipc, fail_ipc);
    let (_, ok_batches) = read_arrow_ipc_stream(&ok_ipc).map_err(|e| e.to_string())?;
    let passed = ok_batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .ok_or_else(|| "expected Boolean passed column".to_owned())?
        .value(0);
    assert!(passed);
    Ok(())
}
