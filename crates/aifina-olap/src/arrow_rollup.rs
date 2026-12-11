//! Vectorized Apache Arrow 54.2 IPC Stream and Parquet (ZSTD) exact-integer/decimal rollup engine.
//!
//! Zero-Float Law (`ADR-002`, `ADR-055`):
//! - `#![forbid(unsafe_code)]`
//! - `Float16`, `Float32`, and `Float64` columns are unconditionally rejected (`status 60`).
//! - Monetary measures use strictly `DataType::Int64` (minor kopecks) and
//!   `DataType::Decimal128(38, 2)` with `checked_add` and exact 38-digit precision guards.
//! - `GROUP BY` strictly distinguishes Arrow/SQL `NULL` (`None`) from empty string `""` (`Some("")`).
//! - Feature-gated `duckdb-engine` executes read-only DuckDB analytical queries when compiled with
//!   `--features duckdb-engine`.

mod columnar_io;
pub use columnar_io::read_arrow_ipc_stream;
pub use columnar_io::read_arrow_or_parquet_bytes;
pub use columnar_io::read_parquet_bytes;
pub use columnar_io::read_parquet_file;
pub use columnar_io::validate_schema_no_floats;
pub use columnar_io::write_arrow_ipc_stream;
pub use columnar_io::write_parquet_zstd_bytes;
pub use columnar_io::{
    InputLimits, MAX_INPUT_DECODED_BYTES, MAX_INPUT_ROWS, read_parquet_bytes_with_limits,
};
mod output;
use output::build_rollup_output_ipc;
use output::extract_key_cell;
pub use output::format_decimal128_exact;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, Decimal128Array, Int64Array, RecordBatch, StringArray, StringViewArray,
};
use arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use arrow::ipc::reader::StreamReader;
use arrow::ipc::writer::StreamWriter;
use bytes::Bytes;
use parquet::arrow::ArrowWriter;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::OlapError;

/// Canonical monetary Decimal128 precision (`Decimal128(38, 2)`).
pub const MONETARY_DECIMAL_PRECISION: u8 = 38;
/// Canonical monetary Decimal128 scale (`2` fractional digits for kopecks).
pub const MONETARY_DECIMAL_SCALE: i8 = 2;
/// Exact maximum representable magnitude for `Decimal128(38, 2)`: `10^38 - 1` (38 nines).
pub const MAX_DECIMAL128_38: i128 = 99_999_999_999_999_999_999_999_999_999_999_999_999;

/// Validates that an `i128` unscaled decimal fits strictly within `precision` decimal digits
/// (`[-MAX_DECIMAL128_38, +MAX_DECIMAL128_38]` for precision 38).
pub fn validate_decimal128_precision_bound(
    value: i128,
    precision: u8,
    col_name: &str,
) -> Result<(), OlapError> {
    let max_abs = if precision == MONETARY_DECIMAL_PRECISION {
        MAX_DECIMAL128_38
    } else if precision == 0 || precision > MONETARY_DECIMAL_PRECISION {
        return Err(OlapError::QueryFailed(format!(
            "invalid Decimal128 precision {precision} for column '{col_name}'"
        )));
    } else {
        10_i128.pow(u32::from(precision)) - 1
    };

    if value < -max_abs || value > max_abs {
        return Err(OlapError::NumericOverflow(format!(
            "Decimal128({precision}, {MONETARY_DECIMAL_SCALE}) precision overflow on column '{col_name}': value {value} exceeds {precision} decimal digits"
        )));
    }
    Ok(())
}

/// Rollup query plan parsed from RFC 8785 JCS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrowRollupPlan {
    /// Column names to group by (UTF-8 strings or Int64 codes). Empty means grand total.
    #[serde(default)]
    pub group_by: Vec<String>,
    /// Monetary/quantity measure columns to sum (`Int64` or `Decimal128(38, 2)` only, zero floats).
    pub sum_columns: Vec<String>,
}

/// One aggregated group row in RFC 8785 JCS-compatible form (exact integers / decimal strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollupGroupRow {
    /// Group key values keyed by column name (`None` = SQL/Arrow `NULL`, `Some("")` = empty string).
    pub keys: BTreeMap<String, Option<String>>,
    /// Exact `Int64` column sums (`checked_add`).
    pub sums_i64: BTreeMap<String, i64>,
    /// Exact `Decimal128(38, 2)` column sums rendered as canonical decimal strings (zero float).
    pub sums_decimal: BTreeMap<String, String>,
    /// Number of input rows accumulated into this group.
    pub row_count: u64,
}

/// Complete rollup output: both deterministic JCS rows and a serialized Arrow 54.2 IPC stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrowRollupOutput {
    /// Aggregated groups sorted deterministically by group key tuple (`NULL` < `""` < non-empty).
    pub groups: Vec<RollupGroupRow>,
    /// Total number of input rows scanned.
    pub total_rows: u64,
    /// Number of output groups.
    pub group_count: usize,
    /// Output Arrow 54.2 IPC stream bytes (excluded from JCS summary JSON when sent separately).
    #[serde(skip)]
    pub output_arrow_ipc: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
enum MeasureKind {
    Int64,
    Decimal128,
}

#[derive(Debug, Clone)]
struct GroupAccumulator {
    sums_i64: Vec<i64>,
    sums_dec: Vec<i128>,
    row_count: u64,
}

/// Executes a vectorized exact-integer / `Decimal128(38, 2)` rollup over Arrow `RecordBatch`es.
pub fn rollup_batches(
    schema: &SchemaRef,
    batches: &[RecordBatch],
    plan: &ArrowRollupPlan,
) -> Result<ArrowRollupOutput, OlapError> {
    validate_schema_no_floats(schema)?;
    if plan.sum_columns.is_empty() {
        return Err(OlapError::InvalidInput(
            "rollup plan must specify at least one sum_column".to_owned(),
        ));
    }

    let mut group_indices = Vec::with_capacity(plan.group_by.len());
    for col in &plan.group_by {
        let idx = schema.index_of(col).map_err(|_| {
            OlapError::QueryFailed(format!("group_by column '{col}' not found in Arrow schema"))
        })?;
        group_indices.push(idx);
    }

    let mut sum_specs: Vec<(usize, String, MeasureKind)> =
        Vec::with_capacity(plan.sum_columns.len());
    let mut i64_col_names = Vec::new();
    let mut dec_col_specs: Vec<(String, u8, i8)> = Vec::new();

    for col in &plan.sum_columns {
        let idx = schema.index_of(col).map_err(|_| {
            OlapError::QueryFailed(format!("sum column '{col}' not found in Arrow schema"))
        })?;
        let field = schema.field(idx);
        let kind = match field.data_type() {
            DataType::Int64 => {
                i64_col_names.push(col.clone());
                MeasureKind::Int64
            }
            DataType::Decimal128(precision, scale) => {
                if *precision != MONETARY_DECIMAL_PRECISION || *scale != MONETARY_DECIMAL_SCALE {
                    return Err(OlapError::QueryFailed(format!(
                        "monetary Decimal128 column '{col}' must be strictly Decimal128({MONETARY_DECIMAL_PRECISION}, {MONETARY_DECIMAL_SCALE}), got Decimal128({precision}, {scale})"
                    )));
                }
                dec_col_specs.push((col.clone(), *precision, *scale));
                MeasureKind::Decimal128
            }
            DataType::Float16 | DataType::Float32 | DataType::Float64 => {
                return Err(OlapError::FloatColumnForbidden(format!(
                    "sum column '{col}' is floating-point ({:?})",
                    field.data_type()
                )));
            }
            other => {
                return Err(OlapError::QueryFailed(format!(
                    "sum column '{col}' has unsupported type {other:?}; expected Int64 or Decimal128({MONETARY_DECIMAL_PRECISION}, {MONETARY_DECIMAL_SCALE})"
                )));
            }
        };
        sum_specs.push((idx, col.clone(), kind));
    }

    let mut accum: BTreeMap<Vec<Option<String>>, GroupAccumulator> = BTreeMap::new();
    let mut total_rows = 0u64;

    for batch in batches {
        let num_rows = batch.num_rows();
        total_rows = total_rows
            .checked_add(u64::try_from(num_rows).unwrap_or(u64::MAX))
            .ok_or_else(|| OlapError::NumericOverflow("total_rows overflow".to_owned()))?;

        // Fast path for grand-total rollup (no group_by) using direct typed slice iteration + checked_add.
        if group_indices.is_empty() {
            let entry = accum.entry(Vec::new()).or_insert_with(|| GroupAccumulator {
                sums_i64: vec![0i64; i64_col_names.len()],
                sums_dec: vec![0i128; dec_col_specs.len()],
                row_count: 0,
            });
            entry.row_count = entry
                .row_count
                .checked_add(u64::try_from(num_rows).unwrap_or(u64::MAX))
                .ok_or_else(|| OlapError::NumericOverflow("group row_count overflow".to_owned()))?;

            let mut i64_pos = 0usize;
            let mut dec_pos = 0usize;
            for (col_idx, col_name, kind) in &sum_specs {
                let col_arr = batch.column(*col_idx);
                match kind {
                    MeasureKind::Int64 => {
                        let arr =
                            col_arr
                                .as_any()
                                .downcast_ref::<Int64Array>()
                                .ok_or_else(|| {
                                    OlapError::QueryFailed(format!(
                                        "column '{col_name}' failed Int64 downcast"
                                    ))
                                })?;
                        let mut acc = entry.sums_i64[i64_pos];
                        if arr.null_count() == 0 {
                            for &v in arr.values() {
                                acc = acc.checked_add(v).ok_or_else(|| {
                                    OlapError::NumericOverflow(format!(
                                        "Int64 overflow summing column '{col_name}'"
                                    ))
                                })?;
                            }
                        } else {
                            for row in 0..num_rows {
                                if !arr.is_null(row) {
                                    acc = acc.checked_add(arr.value(row)).ok_or_else(|| {
                                        OlapError::NumericOverflow(format!(
                                            "Int64 overflow summing column '{col_name}'"
                                        ))
                                    })?;
                                }
                            }
                        }
                        entry.sums_i64[i64_pos] = acc;
                        i64_pos += 1;
                    }
                    MeasureKind::Decimal128 => {
                        let arr = col_arr
                            .as_any()
                            .downcast_ref::<Decimal128Array>()
                            .ok_or_else(|| {
                                OlapError::QueryFailed(format!(
                                    "column '{col_name}' failed Decimal128 downcast"
                                ))
                            })?;
                        let prec = dec_col_specs[dec_pos].1;
                        let mut acc = entry.sums_dec[dec_pos];
                        if arr.null_count() == 0 {
                            for &v in arr.values() {
                                validate_decimal128_precision_bound(v, prec, col_name)?;
                                acc = acc.checked_add(v).ok_or_else(|| {
                                    OlapError::NumericOverflow(format!(
                                        "Decimal128 overflow summing column '{col_name}'"
                                    ))
                                })?;
                                validate_decimal128_precision_bound(acc, prec, col_name)?;
                            }
                        } else {
                            for row in 0..num_rows {
                                if !arr.is_null(row) {
                                    let v = arr.value(row);
                                    validate_decimal128_precision_bound(v, prec, col_name)?;
                                    acc = acc.checked_add(v).ok_or_else(|| {
                                        OlapError::NumericOverflow(format!(
                                            "Decimal128 overflow summing column '{col_name}'"
                                        ))
                                    })?;
                                    validate_decimal128_precision_bound(acc, prec, col_name)?;
                                }
                            }
                        }
                        entry.sums_dec[dec_pos] = acc;
                        dec_pos += 1;
                    }
                }
            }
            continue;
        }

        // Grouped aggregation path.
        let mut i64_arrays: Vec<(&str, &Int64Array)> = Vec::with_capacity(i64_col_names.len());
        let mut dec_arrays: Vec<(&str, u8, &Decimal128Array)> =
            Vec::with_capacity(dec_col_specs.len());
        let mut dec_spec_idx = 0usize;
        for (col_idx, col_name, kind) in &sum_specs {
            let col_arr = batch.column(*col_idx);
            match kind {
                MeasureKind::Int64 => {
                    let arr = col_arr
                        .as_any()
                        .downcast_ref::<Int64Array>()
                        .ok_or_else(|| {
                            OlapError::QueryFailed(format!(
                                "column '{col_name}' failed Int64 downcast"
                            ))
                        })?;
                    i64_arrays.push((col_name.as_str(), arr));
                }
                MeasureKind::Decimal128 => {
                    let arr = col_arr
                        .as_any()
                        .downcast_ref::<Decimal128Array>()
                        .ok_or_else(|| {
                            OlapError::QueryFailed(format!(
                                "column '{col_name}' failed Decimal128 downcast"
                            ))
                        })?;
                    let prec = dec_col_specs[dec_spec_idx].1;
                    dec_spec_idx += 1;
                    dec_arrays.push((col_name.as_str(), prec, arr));
                }
            }
        }

        for row in 0..num_rows {
            let mut key = Vec::with_capacity(group_indices.len());
            for &g_idx in &group_indices {
                key.push(extract_key_cell(batch.column(g_idx), row)?);
            }
            let entry = accum.entry(key).or_insert_with(|| GroupAccumulator {
                sums_i64: vec![0i64; i64_arrays.len()],
                sums_dec: vec![0i128; dec_arrays.len()],
                row_count: 0,
            });
            entry.row_count = entry
                .row_count
                .checked_add(1)
                .ok_or_else(|| OlapError::NumericOverflow("group row_count overflow".to_owned()))?;

            for (pos, (col_name, arr)) in i64_arrays.iter().enumerate() {
                if !arr.is_null(row) {
                    entry.sums_i64[pos] = entry.sums_i64[pos]
                        .checked_add(arr.value(row))
                        .ok_or_else(|| {
                            OlapError::NumericOverflow(format!(
                                "Int64 overflow summing column '{col_name}'"
                            ))
                        })?;
                }
            }
            for (pos, (col_name, prec, arr)) in dec_arrays.iter().enumerate() {
                if !arr.is_null(row) {
                    let v = arr.value(row);
                    validate_decimal128_precision_bound(v, *prec, col_name)?;
                    let next = entry.sums_dec[pos].checked_add(v).ok_or_else(|| {
                        OlapError::NumericOverflow(format!(
                            "Decimal128 overflow summing column '{col_name}'"
                        ))
                    })?;
                    validate_decimal128_precision_bound(next, *prec, col_name)?;
                    entry.sums_dec[pos] = next;
                }
            }
        }
    }

    let mut groups = Vec::with_capacity(accum.len());
    for (key_vals, acc) in &accum {
        let mut keys = BTreeMap::new();
        for (col_name, val) in plan.group_by.iter().zip(key_vals.iter()) {
            keys.insert(col_name.clone(), val.clone());
        }
        let mut sums_i64 = BTreeMap::new();
        for (col_name, &sum) in i64_col_names.iter().zip(acc.sums_i64.iter()) {
            sums_i64.insert(col_name.clone(), sum);
        }
        let mut sums_decimal = BTreeMap::new();
        for ((col_name, _prec, scale), &sum) in dec_col_specs.iter().zip(acc.sums_dec.iter()) {
            sums_decimal.insert(col_name.clone(), format_decimal128_exact(sum, *scale));
        }
        groups.push(RollupGroupRow {
            keys,
            sums_i64,
            sums_decimal,
            row_count: acc.row_count,
        });
    }

    let output_arrow_ipc =
        build_rollup_output_ipc(&plan.group_by, &i64_col_names, &dec_col_specs, &accum)?;
    let group_count = groups.len();

    Ok(ArrowRollupOutput {
        groups,
        total_rows,
        group_count,
        output_arrow_ipc,
    })
}

/// Convenience helper reading an Arrow IPC stream (or Parquet bytes) and running `rollup_batches`.
pub fn rollup_arrow_ipc_stream(
    ipc_bytes: &[u8],
    plan: &ArrowRollupPlan,
) -> Result<ArrowRollupOutput, OlapError> {
    let (schema, batches) = read_arrow_or_parquet_bytes(ipc_bytes, None)?;
    rollup_batches(&schema, &batches, plan)
}
