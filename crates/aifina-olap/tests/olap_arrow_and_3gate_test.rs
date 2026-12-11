//! Vectorized Apache Arrow rollup, Parquet ZSTD round-trip, Zero-Float Law,
//! strict Decimal128(38, 2) precision bounds, and NULL vs "" GROUP BY separation (`aifina-olap`).
//! Note: DuckDB removed on M1 and 3-Gate reconciliation moved to `aifina-migration`.

use std::fs;
use std::sync::Arc;

use aifina_olap::{
    AIFINA_RS_ERR_OLAP_QUERY_FAILED, ArrowRollupPlan, InputLimits, MAX_DECIMAL128_38,
    MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE, OlapError, execute_olap_query,
    read_arrow_ipc_stream, read_parquet_bytes, read_parquet_bytes_with_limits, read_parquet_file,
    rollup_arrow_ipc_stream, rollup_batches, write_arrow_ipc_stream, write_parquet_zstd_bytes,
};
use arrow::array::{Array, Decimal128Array, Float64Array, Int64Array, RecordBatch, StringArray};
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
    assert_eq!(
        grand.groups[0].sums_i64.get("debit_minor").copied(),
        Some(expected_total_dr)
    );
    assert_eq!(
        grand.groups[0].sums_i64.get("credit_minor").copied(),
        Some(expected_total_cr)
    );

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
    Ok(())
}

#[test]
fn float64_non_canonical_decimal_and_39_digit_precision_overflow_rejected() -> Result<(), String> {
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

    let dec_schema = Arc::new(Schema::new(vec![
        Field::new("account", DataType::Utf8, false),
        Field::new(
            "amount_dec",
            DataType::Decimal128(MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE),
            false,
        ),
    ]));
    let sixty_pct_max = (MAX_DECIMAL128_38 / 10) * 6;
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
    assert!(matches!(dec_ov_err, OlapError::NumericOverflow(_)));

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

    assert_eq!(out.group_count, 3);
    let (out_schema, out_batches) =
        read_arrow_ipc_stream(&out.output_arrow_ipc).map_err(|e| e.to_string())?;
    assert!(out_schema.field(0).is_nullable());
    let sub_col = out_batches[0]
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| "expected Utf8 output column".to_owned())?;
    assert!(sub_col.is_null(0));
    assert!(!sub_col.is_null(1) && sub_col.value(1).is_empty());
    assert!(!sub_col.is_null(2) && sub_col.value(2) == "DOG-1");
    Ok(())
}

#[test]
fn parquet_input_over_the_row_or_size_limit_is_a_typed_error() -> Result<(), String> {
    let schema = Arc::new(Schema::new(vec![Field::new(
        "amount",
        DataType::Int64,
        false,
    )]));
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![Arc::new(Int64Array::from((0..1_000).collect::<Vec<i64>>()))],
    )
    .map_err(|e| e.to_string())?;
    let bytes = write_parquet_zstd_bytes(&schema, &[batch]).map_err(|e| e.to_string())?;

    let (_, ok) = read_parquet_bytes(&bytes).map_err(|e| e.to_string())?;
    assert_eq!(ok.iter().map(RecordBatch::num_rows).sum::<usize>(), 1_000);

    // The footer already declares the row count, so the row limit fires before decoding.
    let rows = read_parquet_bytes_with_limits(
        &bytes,
        InputLimits {
            max_rows: 999,
            max_decoded_bytes: usize::MAX,
        },
    )
    .err()
    .ok_or("row limit must reject")?;
    assert!(matches!(rows, OlapError::InputTooLarge(_)), "{rows}");
    assert_eq!(rows.ffi_status_code(), AIFINA_RS_ERR_OLAP_QUERY_FAILED);

    let size = read_parquet_bytes_with_limits(
        &bytes,
        InputLimits {
            max_rows: u64::MAX,
            max_decoded_bytes: 1_000,
        },
    )
    .err()
    .ok_or("decoded size limit must reject")?;
    assert!(matches!(size, OlapError::InputTooLarge(_)), "{size}");
    Ok(())
}
