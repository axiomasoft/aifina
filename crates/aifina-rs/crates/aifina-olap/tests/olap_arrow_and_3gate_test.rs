//! Vectorized Apache Arrow 54.2 rollup, Parquet ZSTD round-trip, Zero-Float Law,
//! and 3-Gate 1C migration reconciliation tests (`aifina-olap`, P1.4 §4.2).

use std::fs;
use std::sync::Arc;

use aifina_olap::{
    AIFINA_RS_ERR_OLAP_QUERY_FAILED, ArrowRollupPlan, MONETARY_DECIMAL_PRECISION,
    MONETARY_DECIMAL_SCALE, OlapError, OpenItemRow, OsvBalanceRow, execute_olap_query,
    read_parquet_file, rollup_arrow_ipc_stream, rollup_batches, run_3gate_reconciliation,
    verify_gate1_arrow_batches, write_arrow_ipc_stream, write_parquet_zstd_bytes,
};
use arrow::array::{Decimal128Array, Float64Array, Int64Array, RecordBatch, StringArray};
use arrow::datatypes::{DataType, Field, Schema};

#[test]
fn arrow_int64_rollup_1_million_posting_rows_exact_to_the_kopeck() -> Result<(), String> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new("debit_minor", DataType::Int64, false),
        Field::new("credit_minor", DataType::Int64, false),
    ]));

    // Build 1,000,000 balanced posting rows across 10 batches of 100,000 rows each.
    let batch_size = 100_000usize;
    let num_batches = 10usize;
    let mut batches = Vec::with_capacity(num_batches);
    let mut expected_total_dr: i64 = 0;
    let mut expected_total_cr: i64 = 0;

    for b in 0..num_batches {
        let mut accounts = Vec::with_capacity(batch_size);
        let mut debits = Vec::with_capacity(batch_size);
        let mut credits = Vec::with_capacity(batch_size);

        for i in 0..batch_size {
            let global_idx = b * batch_size + i;
            let amt = i64::try_from((global_idx % 997) + 1).map_err(|e| e.to_string())?;
            if global_idx.is_multiple_of(2) {
                accounts.push("60.01");
                debits.push(amt);
                credits.push(0);
                expected_total_dr += amt;
            } else {
                // Mirror the preceding even row's amount for exact double-entry balance.
                let prev_amt =
                    i64::try_from(((global_idx - 1) % 997) + 1).map_err(|e| e.to_string())?;
                accounts.push("51");
                debits.push(0);
                credits.push(prev_amt);
                expected_total_cr += prev_amt;
            }
        }

        let batch = RecordBatch::try_new(
            Arc::clone(&schema),
            vec![
                Arc::new(StringArray::from(accounts)),
                Arc::new(Int64Array::from(debits)),
                Arc::new(Int64Array::from(credits)),
            ],
        )
        .map_err(|e| e.to_string())?;
        batches.push(batch);
    }

    assert_eq!(expected_total_dr, expected_total_cr);

    // 1. Grand total rollup across 1,000,000 rows.
    let grand = rollup_batches(
        &schema,
        &batches,
        &ArrowRollupPlan {
            group_by: vec![],
            sum_columns: vec!["debit_minor".to_owned(), "credit_minor".to_owned()],
        },
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(grand.total_rows, 1_000_000);
    assert_eq!(grand.groups.len(), 1);
    assert_eq!(
        grand.groups[0].sums_i64.get("debit_minor").copied(),
        Some(expected_total_dr)
    );
    assert_eq!(
        grand.groups[0].sums_i64.get("credit_minor").copied(),
        Some(expected_total_cr)
    );

    // 2. Grouped rollup via serialized Arrow IPC stream round-trip + Parquet ZSTD round-trip.
    let ipc_bytes = write_arrow_ipc_stream(&schema, &batches[..1]).map_err(|e| e.to_string())?;
    let grouped = rollup_arrow_ipc_stream(
        &ipc_bytes,
        &ArrowRollupPlan {
            group_by: vec!["account".to_owned()],
            sum_columns: vec!["debit_minor".to_owned(), "credit_minor".to_owned()],
        },
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(grouped.total_rows, 100_000);
    assert_eq!(grouped.groups.len(), 2);
    assert!(!grouped.output_arrow_ipc.is_empty());

    // Parquet ZSTD write + read round-trip.
    let parquet_bytes =
        write_parquet_zstd_bytes(&schema, &batches[..1]).map_err(|e| e.to_string())?;
    let tmp_parquet =
        std::env::temp_dir().join(format!("aifina_olap_test_{}.parquet", std::process::id()));
    fs::write(&tmp_parquet, &parquet_bytes).map_err(|e| e.to_string())?;
    let (pq_schema, pq_batches) = read_parquet_file(&tmp_parquet).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&tmp_parquet);
    let pq_rollup = rollup_batches(
        &pq_schema,
        &pq_batches,
        &ArrowRollupPlan {
            group_by: vec!["account".to_owned()],
            sum_columns: vec!["debit_minor".to_owned(), "credit_minor".to_owned()],
        },
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(pq_rollup.groups, grouped.groups);

    // 3. Gate 1 check on all 1,000,000 rows passes with 0 discrepancy.
    let gate1 = verify_gate1_arrow_batches(&batches).map_err(|e| e.to_string())?;
    assert!(gate1.passed);
    assert_eq!(gate1.rows_scanned, 1_000_000);
    assert_eq!(gate1.debit_minus_credit_minor, "0");
    assert_eq!(gate1.account_000_net_minor, "0");
    Ok(())
}

#[test]
fn float64_columns_and_int64_overflow_are_rejected_with_status_60() -> Result<(), String> {
    let float_schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new("amount_float", DataType::Float64, false),
    ]));
    let float_batch = RecordBatch::try_new(
        Arc::clone(&float_schema),
        vec![
            Arc::new(StringArray::from(vec!["51"])),
            Arc::new(Float64Array::from(vec![100.01])),
        ],
    )
    .map_err(|e| e.to_string())?;

    let err = rollup_batches(
        &float_schema,
        &[float_batch],
        &ArrowRollupPlan {
            group_by: vec![],
            sum_columns: vec!["amount_float".to_owned()],
        },
    )
    .err()
    .ok_or_else(|| "Float64 column must be rejected".to_owned())?;
    assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_OLAP_QUERY_FAILED);
    assert!(matches!(err, OlapError::FloatColumnForbidden(_)));

    // Checked_add overflow guard on Int64.
    let overflow_schema = Arc::new(Schema::new(vec![Field::new(
        "debit_minor",
        DataType::Int64,
        false,
    )]));
    let overflow_batch = RecordBatch::try_new(
        Arc::clone(&overflow_schema),
        vec![Arc::new(Int64Array::from(vec![i64::MAX, 1]))],
    )
    .map_err(|e| e.to_string())?;
    let ov_err = rollup_batches(
        &overflow_schema,
        &[overflow_batch],
        &ArrowRollupPlan {
            group_by: vec![],
            sum_columns: vec!["debit_minor".to_owned()],
        },
    )
    .err()
    .ok_or_else(|| "i64::MAX + 1 must return NumericOverflow".to_owned())?;
    assert_eq!(ov_err.ffi_status_code(), AIFINA_RS_ERR_OLAP_QUERY_FAILED);
    assert!(matches!(ov_err, OlapError::NumericOverflow(_)));

    // Decimal128(38, 2) exact rollup.
    let dec_schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new(
            "amount_dec",
            DataType::Decimal128(MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE),
            false,
        ),
    ]));
    let dec_arr = Decimal128Array::from(vec![12_345_i128, 67_855_i128])
        .with_precision_and_scale(MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE)
        .map_err(|e| e.to_string())?;
    let dec_batch = RecordBatch::try_new(
        Arc::clone(&dec_schema),
        vec![
            Arc::new(StringArray::from(vec!["62.01", "62.01"])),
            Arc::new(dec_arr),
        ],
    )
    .map_err(|e| e.to_string())?;
    let dec_out = rollup_batches(
        &dec_schema,
        &[dec_batch],
        &ArrowRollupPlan {
            group_by: vec!["account".to_owned()],
            sum_columns: vec!["amount_dec".to_owned()],
        },
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(
        dec_out.groups[0]
            .sums_decimal
            .get("amount_dec")
            .map(String::as_str),
        Some("802.00")
    );
    Ok(())
}

#[test]
fn mig_3gate_recon_detects_1_kopeck_shift_on_60_01_and_nonzero_account_000() -> Result<(), String> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new("debit_minor", DataType::Int64, false),
        Field::new("credit_minor", DataType::Int64, false),
    ]));

    let balanced_batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(StringArray::from(vec!["000", "51", "000", "60.01"])),
            Arc::new(Int64Array::from(vec![500_000, 500_000, 0, 0])),
            Arc::new(Int64Array::from(vec![0, 0, 500_000, 500_000])),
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
            account: "51".to_owned(),
            subconto: "SBER-MAIN".to_owned(),
            closing_debit_minor: 500_000,
            ..OsvBalanceRow::default()
        },
    ];
    let open_items = vec![OpenItemRow {
        account: "60.01".to_owned(),
        subconto: "INN:7707083893".to_owned(),
        open_debit_minor: 0,
        open_credit_minor: 500_000,
    }];

    // 1. Exact parity passes all 3 gates.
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

    // 2. Shift of 1 kopeck on subconto of account 60.01 MUST immediately fail Gate 2 and Gate 3!
    let mut shifted_gl = osv_1c.clone();
    shifted_gl[0].closing_credit_minor = 500_001;
    let shifted_report =
        run_3gate_reconciliation(&[balanced_batch], &osv_1c, &shifted_gl, &open_items)
            .map_err(|e| e.to_string())?;
    assert!(!shifted_report.passed);
    assert!(!shifted_report.gate2.passed);
    assert_eq!(shifted_report.gate2.discrepancies.len(), 1);
    assert_eq!(shifted_report.gate2.discrepancies[0].account, "60.01");
    assert_eq!(
        shifted_report.gate2.discrepancies[0].subconto,
        "INN:7707083893"
    );
    assert_eq!(shifted_report.gate2.discrepancies[0].diff_minor, 1);
    assert!(!shifted_report.gate3.passed);
    assert_eq!(shifted_report.gate3.discrepancies[0].diff_minor, -1);

    // 3. Non-zero balance on auxiliary account 000 (even when total ΣDr == ΣCr!) MUST fail Gate 1!
    let nonzero_000_batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(StringArray::from(vec!["000", "51"])),
            Arc::new(Int64Array::from(vec![100, 0])),
            Arc::new(Int64Array::from(vec![0, 100])),
        ],
    )
    .map_err(|e| e.to_string())?;
    let report_000 = run_3gate_reconciliation(&[nonzero_000_batch], &osv_1c, &osv_1c, &open_items)
        .map_err(|e| e.to_string())?;
    assert!(!report_000.passed);
    assert!(!report_000.gate1.passed);
    assert_eq!(report_000.gate1.debit_minus_credit_minor, "0");
    assert_eq!(report_000.gate1.account_000_net_minor, "100");

    // 4. Unified `execute_olap_query` entrypoint over Arrow IPC stream.
    let ipc = write_arrow_ipc_stream(
        &schema,
        &[RecordBatch::try_new(
            Arc::clone(&schema),
            vec![
                Arc::new(StringArray::from(vec!["51", "60.01"])),
                Arc::new(Int64Array::from(vec![250_000, 0])),
                Arc::new(Int64Array::from(vec![0, 250_000])),
            ],
        )
        .map_err(|e| e.to_string())?],
    )
    .map_err(|e| e.to_string())?;
    let exec = execute_olap_query(
        br#"{"kind":"arrow_rollup","group_by":["account"],"sum_columns":["debit_minor","credit_minor"]}"#,
        &ipc,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(exec.row_count, 2);
    assert!(!exec.output_arrow_ipc.is_empty());
    Ok(())
}
