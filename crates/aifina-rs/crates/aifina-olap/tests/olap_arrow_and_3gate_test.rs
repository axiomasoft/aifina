//! Vectorized Apache Arrow 54.2 rollup, Parquet ZSTD round-trip, Zero-Float Law,
//! strict Decimal128(38, 2) precision bounds, NULL vs "" GROUP BY separation, DuckDB contract,
//! and 3-Gate 1C migration reconciliation tests (`aifina-olap`, P1.4 §4.2, B4, M4, M5, M6, M7).

use std::fs;
use std::sync::Arc;

use aifina_olap::{
    AIFINA_RS_ERR_INVALID_JCS_INPUT, AIFINA_RS_ERR_OLAP_QUERY_FAILED, ArrowRollupPlan,
    MAX_DECIMAL128_38, MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE, OlapError, OpenItemRow,
    OsvBalanceRow, execute_olap_query, read_arrow_ipc_stream, read_parquet_file,
    rollup_arrow_ipc_stream, rollup_batches, run_3gate_reconciliation, verify_gate1_arrow_batches,
    write_arrow_ipc_stream, write_parquet_zstd_bytes,
};
use arrow::array::{
    Array, BooleanArray, Decimal128Array, Float64Array, Int64Array, RecordBatch, StringArray,
};
use arrow::datatypes::{DataType, Field, Schema};

#[test]
fn arrow_int64_rollup_1_million_posting_rows_exact_to_the_kopeck() -> Result<(), String> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new("debit_minor", DataType::Int64, false),
        Field::new("credit_minor", DataType::Int64, false),
    ]));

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

    // 2. Grouped rollup via serialized Arrow IPC stream round-trip + Parquet ZSTD round-trip (M7).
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

    // Parquet ZSTD bytes directly through `execute_olap_query` (M7 contract path!)
    let parquet_bytes =
        write_parquet_zstd_bytes(&schema, &batches[..1]).map_err(|e| e.to_string())?;
    let pq_exec = execute_olap_query(
        br#"{"kind":"arrow_rollup","group_by":["account"],"sum_columns":["debit_minor","credit_minor"]}"#,
        &parquet_bytes,
    )
    .map_err(|e| e.to_string())?;
    let ipc_exec = execute_olap_query(
        br#"{"kind":"arrow_rollup","group_by":["account"],"sum_columns":["debit_minor","credit_minor"]}"#,
        &ipc_bytes,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(pq_exec.result_jcs, ipc_exec.result_jcs);
    assert_eq!(pq_exec.output_arrow_ipc, ipc_exec.output_arrow_ipc);
    assert_eq!(pq_exec.row_count, 2);

    // Parquet file read round-trip.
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
    assert_eq!(gate1.account_000_unm_rows, 0);
    Ok(())
}

#[test]
fn float64_non_canonical_decimal_and_39_digit_precision_overflow_rejected() -> Result<(), String> {
    // 1. Float64 column forbidden.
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

    // 2. Checked_add overflow guard on Int64.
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

    // 3. M5: Non-canonical Decimal128(38, 3) (3 fractional digits) MUST be rejected!
    let dec3_schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new("amount_dec3", DataType::Decimal128(38, 3), false),
    ]));
    let dec3_arr = Decimal128Array::from(vec![1000_i128])
        .with_precision_and_scale(38, 3)
        .map_err(|e| e.to_string())?;
    let dec3_batch = RecordBatch::try_new(
        Arc::clone(&dec3_schema),
        vec![Arc::new(StringArray::from(vec!["51"])), Arc::new(dec3_arr)],
    )
    .map_err(|e| e.to_string())?;
    let dec3_err = rollup_batches(
        &dec3_schema,
        &[dec3_batch],
        &ArrowRollupPlan {
            group_by: vec![],
            sum_columns: vec!["amount_dec3".to_owned()],
        },
    )
    .err()
    .ok_or_else(|| "Decimal128(38, 3) must be rejected".to_owned())?;
    assert_eq!(dec3_err.ffi_status_code(), AIFINA_RS_ERR_OLAP_QUERY_FAILED);

    // 4. M5: Sum of two 38-digit Decimal128(38, 2) values that fits in `i128` (1.2 * 10^38,
    //    39 decimal digits!) MUST be rejected with NumericOverflow!
    let dec_schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new(
            "amount_dec",
            DataType::Decimal128(MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE),
            false,
        ),
    ]));
    let sixty_pct_max = (MAX_DECIMAL128_38 / 10) * 6; // 6 * 10^37; 2x = 1.2 * 10^38 (< i128::MAX, > 10^38 - 1!)
    let dec_ov_arr = Decimal128Array::from(vec![sixty_pct_max, sixty_pct_max])
        .with_precision_and_scale(MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE)
        .map_err(|e| e.to_string())?;
    let dec_ov_batch = RecordBatch::try_new(
        Arc::clone(&dec_schema),
        vec![
            Arc::new(StringArray::from(vec!["62.01", "62.01"])),
            Arc::new(dec_ov_arr),
        ],
    )
    .map_err(|e| e.to_string())?;
    let dec_ov_err = rollup_batches(
        &dec_schema,
        &[dec_ov_batch],
        &ArrowRollupPlan {
            group_by: vec!["account".to_owned()],
            sum_columns: vec!["amount_dec".to_owned()],
        },
    )
    .err()
    .ok_or_else(|| "39-digit Decimal128(38, 2) sum must fail precision check".to_owned())?;
    assert_eq!(
        dec_ov_err.ffi_status_code(),
        AIFINA_RS_ERR_OLAP_QUERY_FAILED
    );
    assert!(matches!(dec_ov_err, OlapError::NumericOverflow(_)));

    // 5. Positive: Valid Decimal128(38, 2) exact rollup.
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
fn group_by_distinguishes_null_from_empty_string_in_jcs_and_arrow_ipc() -> Result<(), String> {
    // M6: NULL subconto vs "" empty-string subconto vs "DOG-1" MUST remain 3 distinct groups!
    let schema = Arc::new(Schema::new(vec![
        Field::new("subconto", DataType::Utf8, true),
        Field::new("debit_minor", DataType::Int64, false),
    ]));
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(StringArray::from(vec![
                None,
                Some(""),
                Some("DOG-1"),
                None,
                Some(""),
            ])),
            Arc::new(Int64Array::from(vec![100, 200, 300, 50, 25])),
        ],
    )
    .map_err(|e| e.to_string())?;

    let out = rollup_batches(
        &schema,
        &[batch],
        &ArrowRollupPlan {
            group_by: vec!["subconto".to_owned()],
            sum_columns: vec!["debit_minor".to_owned()],
        },
    )
    .map_err(|e| e.to_string())?;

    assert_eq!(
        out.group_count, 3,
        "NULL, '', and 'DOG-1' must be 3 distinct groups"
    );
    assert_eq!(out.groups[0].keys.get("subconto"), Some(&None));
    assert_eq!(out.groups[0].sums_i64.get("debit_minor"), Some(&150));
    assert_eq!(
        out.groups[1].keys.get("subconto"),
        Some(&Some(String::new()))
    );
    assert_eq!(out.groups[1].sums_i64.get("debit_minor"), Some(&225));
    assert_eq!(
        out.groups[2].keys.get("subconto"),
        Some(&Some("DOG-1".to_owned()))
    );
    assert_eq!(out.groups[2].sums_i64.get("debit_minor"), Some(&300));

    // Verify output Arrow IPC schema declares nullable Utf8 and preserves NULL vs ""!
    let (out_schema, out_batches) =
        read_arrow_ipc_stream(&out.output_arrow_ipc).map_err(|e| e.to_string())?;
    assert!(out_schema.field(0).is_nullable());
    let sub_col = out_batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| "expected Utf8 output column".to_owned())?;
    assert!(sub_col.is_null(0), "row 0 must be SQL NULL");
    assert!(
        !sub_col.is_null(1) && sub_col.value(1).is_empty(),
        "row 1 must be empty string ''"
    );
    assert!(!sub_col.is_null(2) && sub_col.value(2) == "DOG-1");
    Ok(())
}

#[test]
fn mig_3gate_recon_catches_000_bal_000_unm_and_41_01_lot_and_emits_arrow_ipc() -> Result<(), String>
{
    let schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new("debit_minor", DataType::Int64, false),
        Field::new("credit_minor", DataType::Int64, false),
    ]));

    // 1. Balanced opening entry using dual account `000.BAL` (as in migration spec §5.2) + `41.01` warehouse lot.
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

    // Positive: Exact parity passes all 3 gates.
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
    assert_eq!(ok_report.gate3.keys_checked, 2); // Both 60.01 and 41.01!

    // M4 Negative #1: Non-zero `000.BAL` (even when total ΣDr == ΣCr!) MUST fail Gate 1!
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
    assert_eq!(rep_bal.gate1.debit_minus_credit_minor, "0");
    assert_eq!(rep_bal.gate1.account_000_net_minor, "100");

    // M4 Negative #2: Any active row on `000.UNM` (even balanced net 0!) MUST fail Gate 1!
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
    assert!(!rep_unm.gate1.passed);
    assert_eq!(rep_unm.gate1.account_000_unm_rows, 2);

    // M4 Negative #3: 1-kopeck mismatch on open warehouse lot `41.01` MUST fail Gate 3!
    let mut bad_lot_items = open_items.clone();
    bad_lot_items[1].open_debit_minor = 199_999; // 1 kopeck short on 41.01!
    let rep_41 = run_3gate_reconciliation(
        std::slice::from_ref(&balanced_batch),
        &osv_1c,
        &osv_1c,
        &bad_lot_items,
    )
    .map_err(|e| e.to_string())?;
    assert!(!rep_41.passed);
    assert!(!rep_41.gate3.passed);
    assert_eq!(rep_41.gate3.discrepancies.len(), 1);
    assert_eq!(rep_41.gate3.discrepancies[0].account, "41.01");
    assert_eq!(rep_41.gate3.discrepancies[0].diff_minor, -1);

    // B4: `execute_olap_query` for `mig3_gate_recon` MUST return non-empty Arrow IPC streams
    //     that unambiguously distinguish `passed=true` from `passed=false`!
    let ledger_ipc =
        write_arrow_ipc_stream(&schema, &[balanced_batch]).map_err(|e| e.to_string())?;
    let ok_plan = serde_json::json!({
        "kind": "mig3_gate_recon",
        "control_1c_osv": osv_1c,
        "aifina_gl_osv": osv_1c,
        "open_items_60_62": open_items,
    });
    let fail_plan = serde_json::json!({
        "kind": "mig3_gate_recon",
        "control_1c_osv": osv_1c,
        "aifina_gl_osv": osv_1c,
        "open_items_60_62": bad_lot_items,
    });
    let ok_exec = execute_olap_query(ok_plan.to_string().as_bytes(), &ledger_ipc)
        .map_err(|e| e.to_string())?;
    let fail_exec = execute_olap_query(fail_plan.to_string().as_bytes(), &ledger_ipc)
        .map_err(|e| e.to_string())?;

    assert!(!ok_exec.output_arrow_ipc.is_empty());
    assert!(!fail_exec.output_arrow_ipc.is_empty());
    assert_ne!(
        ok_exec.output_arrow_ipc, fail_exec.output_arrow_ipc,
        "passing and failing 3-Gate recon MUST emit distinct Arrow IPC streams"
    );

    let (_, ok_batches) =
        read_arrow_ipc_stream(&ok_exec.output_arrow_ipc).map_err(|e| e.to_string())?;
    let ok_passed = ok_batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .ok_or_else(|| "expected Boolean passed column".to_owned())?
        .value(0);
    assert!(ok_passed);

    let (_, fail_batches) =
        read_arrow_ipc_stream(&fail_exec.output_arrow_ipc).map_err(|e| e.to_string())?;
    let fail_passed = fail_batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .ok_or_else(|| "expected Boolean passed column".to_owned())?
        .value(0);
    assert!(!fail_passed);
    Ok(())
}

#[test]
fn duckdb_sql_contract_enforces_readonly_select_no_external_io_and_feature_gate()
-> Result<(), String> {
    // Negative: DDL/DML, comments, SET, and external file table functions are ALL rejected with InvalidInput (status 3).
    for hostile_sql in [
        "DROP TABLE ledger",
        "SELECT 1; DROP TABLE x",
        "SELECT 1 -- trailing comment",
        "SELECT /* block */ 1",
        "SET enable_external_access = true",
        "SELECT * FROM read_csv('/etc/passwd')",
        "SELECT * FROM read_csv_auto('/etc/passwd')",
        "SELECT * FROM read_parquet('/etc/passwd')",
        "SELECT * FROM read_text('/etc/passwd')",
        "SELECT * FROM read_blob('/etc/passwd')",
        "SELECT * FROM glob('/etc/*')",
        "SELECT getenv('PATH')",
        "SELECT * FROM duckdb_secrets()",
    ] {
        let plan = serde_json::json!({
            "kind": "duckdb_sql",
            "sql": hostile_sql,
        });
        let err = execute_olap_query(plan.to_string().as_bytes(), &[])
            .err()
            .ok_or_else(|| format!("hostile SQL MUST be rejected: {hostile_sql}"))?;
        assert_eq!(
            err.ffi_status_code(),
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "expected status 3 for hostile SQL: {hostile_sql}"
        );
    }

    // Build test Arrow IPC AND Parquet datasets (with NULL vs "" group separation + Decimal128(38,2)).
    let schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, true),
        Field::new("debit_minor", DataType::Int64, false),
        Field::new(
            "amount_dec",
            DataType::Decimal128(MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE),
            false,
        ),
    ]));
    let dec_arr = Decimal128Array::from(vec![10_050_i128, 20_025_i128, 5_000_i128, 30_075_i128])
        .with_precision_and_scale(MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE)
        .map_err(|e| e.to_string())?;
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(StringArray::from(vec![
                None,
                Some(""),
                Some("51"),
                Some("51"),
            ])),
            Arc::new(Int64Array::from(vec![100, 200, 50, 300])),
            Arc::new(dec_arr),
        ],
    )
    .map_err(|e| e.to_string())?;
    let ipc_bytes =
        write_arrow_ipc_stream(&schema, std::slice::from_ref(&batch)).map_err(|e| e.to_string())?;
    let parquet_bytes = write_parquet_zstd_bytes(&schema, std::slice::from_ref(&batch))
        .map_err(|e| e.to_string())?;

    // Default build without `--features duckdb-engine` returns clear status 60.
    let res = execute_olap_query(br#"{"kind":"duckdb_sql","sql":"SELECT 42"}"#, &[]);
    #[cfg(feature = "duckdb-engine")]
    {
        // 1. Scalar query
        let exec = res.map_err(|e| e.to_string())?;
        assert!(!exec.output_arrow_ipc.is_empty());
        assert!(exec.result_jcs.contains("42"));

        // 2. Real DuckDB engine="duckdb" rollup over Arrow IPC AND Parquet matches engine="arrow" byte-for-byte!
        let arrow_rollup = execute_olap_query(
            br#"{"kind":"arrow_rollup","engine":"arrow","group_by":["account"],"sum_columns":["debit_minor","amount_dec"]}"#,
            &ipc_bytes,
        )
        .map_err(|e| e.to_string())?;
        let duckdb_ipc_rollup = execute_olap_query(
            br#"{"kind":"arrow_rollup","engine":"duckdb","group_by":["account"],"sum_columns":["debit_minor","amount_dec"]}"#,
            &ipc_bytes,
        )
        .map_err(|e| e.to_string())?;
        let duckdb_pq_rollup = execute_olap_query(
            br#"{"kind":"arrow_rollup","engine":"duckdb","group_by":["account"],"sum_columns":["debit_minor","amount_dec"]}"#,
            &parquet_bytes,
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(duckdb_ipc_rollup.result_jcs, arrow_rollup.result_jcs);
        assert_eq!(
            duckdb_ipc_rollup.output_arrow_ipc,
            arrow_rollup.output_arrow_ipc
        );
        assert_eq!(duckdb_pq_rollup.result_jcs, arrow_rollup.result_jcs);
        assert_eq!(
            duckdb_pq_rollup.output_arrow_ipc,
            arrow_rollup.output_arrow_ipc
        );
        assert_eq!(duckdb_ipc_rollup.row_count, 3);

        // 3. Real DuckDB SQL over passed Arrow IPC AND Parquet buffers!
        let sql_plan = br#"{"kind":"duckdb_sql","sql":"SELECT account, SUM(debit_minor) AS total_debit FROM input_data WHERE account IS NOT NULL GROUP BY account ORDER BY account"}"#;
        let sql_ipc = execute_olap_query(sql_plan, &ipc_bytes).map_err(|e| e.to_string())?;
        let sql_pq = execute_olap_query(sql_plan, &parquet_bytes).map_err(|e| e.to_string())?;
        assert_eq!(sql_ipc.row_count, 2);
        assert_eq!(sql_ipc.result_jcs, sql_pq.result_jcs);
        assert_eq!(sql_ipc.output_arrow_ipc, sql_pq.output_arrow_ipc);
        let sql_json: serde_json::Value =
            serde_json::from_str(&sql_ipc.result_jcs).map_err(|e| e.to_string())?;
        assert_eq!(sql_json["rows"][0]["account"], "");
        assert_eq!(sql_json["rows"][0]["total_debit"], 200);
        assert_eq!(sql_json["rows"][1]["account"], "51");
        assert_eq!(sql_json["rows"][1]["total_debit"], 350);

        // 4. Engine-level lockdown (#3): even replacement scan `SELECT * FROM '/etc/passwd'`
        //    AND direct `SET enable_external_access = true` MUST fail inside locked DuckDB!
        let repl_scan_err = execute_olap_query(
            br#"{"kind":"duckdb_sql","sql":"SELECT * FROM '/etc/passwd'"}"#,
            &[],
        )
        .err()
        .ok_or_else(|| "DuckDB replacement scan on /etc/passwd MUST be blocked".to_owned())?;
        assert_eq!(
            repl_scan_err.ffi_status_code(),
            AIFINA_RS_ERR_OLAP_QUERY_FAILED
        );

        let locked_conn = aifina_olap::arrow_rollup::open_sandboxed_duckdb_connection()
            .map_err(|e| e.to_string())?;
        assert!(
            locked_conn
                .execute_batch("SET enable_external_access = true;")
                .is_err(),
            "lock_configuration=true MUST prevent re-enabling external access"
        );
        assert!(
            locked_conn
                .prepare("SELECT * FROM read_text('/etc/passwd')")
                .and_then(|mut s| s.query_row([], |r| r.get::<_, String>(0)))
                .is_err(),
            "enable_external_access=false MUST block read_text at the DuckDB engine layer"
        );

        // 5. Zero-Float Law on DuckDB SQL output!
        let float_out_err = execute_olap_query(
            br#"{"kind":"duckdb_sql","sql":"SELECT CAST(1.5 AS DOUBLE) AS bad_float"}"#,
            &[],
        )
        .err()
        .ok_or_else(|| "DOUBLE output in duckdb_sql MUST be rejected".to_owned())?;
        assert!(matches!(float_out_err, OlapError::FloatColumnForbidden(_)));
    }
    #[cfg(not(feature = "duckdb-engine"))]
    {
        let _ = (&ipc_bytes, &parquet_bytes);
        let err = res.err().ok_or_else(|| {
            "default build without duckdb-engine must return status 60".to_owned()
        })?;
        assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_OLAP_QUERY_FAILED);
        assert!(err.to_string().contains("duckdb-engine"));
    }
    Ok(())
}
