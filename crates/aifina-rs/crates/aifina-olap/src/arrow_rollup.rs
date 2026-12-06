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

/// Validates that an Arrow `Schema` contains zero `Float16`, `Float32`, or `Float64` columns.
pub fn validate_schema_no_floats(schema: &Schema) -> Result<(), OlapError> {
    for field in schema.fields() {
        reject_float_datatype(field.name(), field.data_type())?;
    }
    Ok(())
}

fn reject_float_datatype(field_name: &str, dt: &DataType) -> Result<(), OlapError> {
    match dt {
        DataType::Float16 | DataType::Float32 | DataType::Float64 => {
            Err(OlapError::FloatColumnForbidden(format!(
                "column '{field_name}' uses forbidden floating-point type {dt:?}; use Int64 or Decimal128(38, 2)"
            )))
        }
        DataType::List(inner) | DataType::LargeList(inner) | DataType::FixedSizeList(inner, _) => {
            reject_float_datatype(field_name, inner.data_type())
        }
        DataType::Struct(children) => {
            for child in children {
                reject_float_datatype(child.name(), child.data_type())?;
            }
            Ok(())
        }
        DataType::Map(inner, _) => reject_float_datatype(field_name, inner.data_type()),
        _ => Ok(()),
    }
}

/// Reads an Arrow 54.2 IPC stream (`ipc` + `ipc_compression`), validating zero float columns.
pub fn read_arrow_ipc_stream(bytes: &[u8]) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    if bytes.is_empty() {
        return Err(OlapError::InvalidInput(
            "Arrow IPC stream bytes are empty".to_owned(),
        ));
    }
    let reader = StreamReader::try_new(Cursor::new(bytes), None)
        .map_err(|err| OlapError::QueryFailed(format!("Arrow IPC stream open failed: {err}")))?;
    let schema = reader.schema();
    validate_schema_no_floats(&schema)?;

    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res.map_err(|err| {
            OlapError::QueryFailed(format!("Arrow IPC batch decode error: {err}"))
        })?;
        batches.push(batch);
    }
    Ok((schema, batches))
}

/// Reads an in-memory Parquet (ZSTD / uncompressed) byte slice, validating zero float columns.
pub fn read_parquet_bytes(bytes: &[u8]) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    if bytes.len() < 8 || &bytes[..4] != b"PAR1" || &bytes[bytes.len() - 4..] != b"PAR1" {
        return Err(OlapError::QueryFailed(
            "Parquet payload missing PAR1 magic header/footer".to_owned(),
        ));
    }
    let builder =
        ParquetRecordBatchReaderBuilder::try_new(Bytes::copy_from_slice(bytes)).map_err(|err| {
            OlapError::QueryFailed(format!("Parquet bytes reader init failed: {err}"))
        })?;
    let schema = Arc::clone(builder.schema());
    validate_schema_no_floats(&schema)?;

    let reader = builder
        .build()
        .map_err(|err| OlapError::QueryFailed(format!("Parquet reader build failed: {err}")))?;
    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res
            .map_err(|err| OlapError::QueryFailed(format!("Parquet batch read failed: {err}")))?;
        batches.push(batch);
    }
    Ok((schema, batches))
}

/// Reads either an Arrow 54.2 IPC stream or Parquet (ZSTD) bytes (explicit `input_format` or
/// automatic `PAR1` magic detection), enforcing Zero-Float validation on both formats.
pub fn read_arrow_or_parquet_bytes(
    bytes: &[u8],
    input_format: Option<&str>,
) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    if bytes.is_empty() {
        return Err(OlapError::InvalidInput(
            "OLAP input stream bytes are empty".to_owned(),
        ));
    }
    match input_format.map(str::trim) {
        Some(fmt) if fmt.eq_ignore_ascii_case("parquet") => read_parquet_bytes(bytes),
        Some(fmt) if fmt.eq_ignore_ascii_case("arrow_ipc") || fmt.is_empty() => {
            read_arrow_ipc_stream(bytes)
        }
        Some(other) => Err(OlapError::InvalidInput(format!(
            "unsupported OLAP input_format '{other}'; expected 'arrow_ipc' or 'parquet'"
        ))),
        None => {
            if bytes.len() >= 8 && &bytes[..4] == b"PAR1" && &bytes[bytes.len() - 4..] == b"PAR1" {
                read_parquet_bytes(bytes)
            } else {
                read_arrow_ipc_stream(bytes)
            }
        }
    }
}

/// Serializes Arrow `RecordBatch`es into an Arrow 54.2 IPC stream after validating zero floats.
pub fn write_arrow_ipc_stream(
    schema: &SchemaRef,
    batches: &[RecordBatch],
) -> Result<Vec<u8>, OlapError> {
    validate_schema_no_floats(schema)?;
    let mut out = Vec::new();
    {
        let mut writer = StreamWriter::try_new(&mut out, schema).map_err(|err| {
            OlapError::QueryFailed(format!("Arrow IPC StreamWriter init failed: {err}"))
        })?;
        for batch in batches {
            writer.write(batch).map_err(|err| {
                OlapError::QueryFailed(format!("Arrow IPC StreamWriter write failed: {err}"))
            })?;
        }
        writer.finish().map_err(|err| {
            OlapError::QueryFailed(format!("Arrow IPC StreamWriter finish failed: {err}"))
        })?;
    }
    Ok(out)
}

/// Writes Arrow `RecordBatch`es into a Parquet (ZSTD) buffer after validating zero floats.
pub fn write_parquet_zstd_bytes(
    schema: &SchemaRef,
    batches: &[RecordBatch],
) -> Result<Vec<u8>, OlapError> {
    validate_schema_no_floats(schema)?;
    let zstd_level = ZstdLevel::try_new(3).map_err(|err| {
        OlapError::QueryFailed(format!("failed to construct Parquet ZSTD level: {err}"))
    })?;
    let props = WriterProperties::builder()
        .set_compression(Compression::ZSTD(zstd_level))
        .build();
    let mut out = Vec::new();
    {
        let mut writer =
            ArrowWriter::try_new(&mut out, Arc::clone(schema), Some(props)).map_err(|err| {
                OlapError::QueryFailed(format!("Parquet ArrowWriter init failed: {err}"))
            })?;
        for batch in batches {
            writer.write(batch).map_err(|err| {
                OlapError::QueryFailed(format!("Parquet ArrowWriter write failed: {err}"))
            })?;
        }
        writer.close().map_err(|err| {
            OlapError::QueryFailed(format!("Parquet ArrowWriter close failed: {err}"))
        })?;
    }
    Ok(out)
}

/// Reads a Parquet (ZSTD) file from disk, validating zero float columns.
pub fn read_parquet_file(path: &Path) -> Result<(SchemaRef, Vec<RecordBatch>), OlapError> {
    let file = File::open(path).map_err(|err| {
        OlapError::QueryFailed(format!(
            "failed to open Parquet file '{}': {err}",
            path.display()
        ))
    })?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(|err| OlapError::QueryFailed(format!("Parquet reader init failed: {err}")))?;
    let schema = Arc::clone(builder.schema());
    validate_schema_no_floats(&schema)?;

    let reader = builder
        .build()
        .map_err(|err| OlapError::QueryFailed(format!("Parquet reader build failed: {err}")))?;
    let mut batches = Vec::new();
    for batch_res in reader {
        let batch = batch_res
            .map_err(|err| OlapError::QueryFailed(format!("Parquet batch read failed: {err}")))?;
        batches.push(batch);
    }
    Ok((schema, batches))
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

/// Formats a signed `i128` decimal with explicit scale using `rust_decimal` (falling back to
/// exact integer digit placement for values beyond 96-bit `Decimal` range) with zero float usage.
#[must_use]
pub fn format_decimal128_exact(unscaled: i128, scale: i8) -> String {
    if scale >= 0
        && let Ok(scale_u32) = u32::try_from(scale)
        && let Some(dec) = Decimal::try_from_i128_with_scale(unscaled, scale_u32).ok()
    {
        return dec.to_string();
    }
    if scale <= 0 {
        return unscaled.to_string();
    }
    let scale_usize = usize::try_from(scale).unwrap_or(0);
    let is_neg = unscaled < 0;
    let digits = unscaled.unsigned_abs().to_string();
    let mut out = String::new();
    if is_neg {
        out.push('-');
    }
    if digits.len() <= scale_usize {
        out.push_str("0.");
        for _ in 0..(scale_usize - digits.len()) {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let split = digits.len() - scale_usize;
        out.push_str(&digits[..split]);
        out.push('.');
        out.push_str(&digits[split..]);
    }
    out
}

fn extract_key_cell(col: &ArrayRef, row: usize) -> Result<Option<String>, OlapError> {
    if col.is_null(row) {
        return Ok(None);
    }
    if let Some(arr) = col.as_any().downcast_ref::<StringArray>() {
        return Ok(Some(arr.value(row).to_owned()));
    }
    if let Some(arr) = col.as_any().downcast_ref::<StringViewArray>() {
        return Ok(Some(arr.value(row).to_owned()));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int64Array>() {
        return Ok(Some(arr.value(row).to_string()));
    }
    Err(OlapError::QueryFailed(format!(
        "unsupported group_by column type {:?}; expected Utf8, Utf8View, or Int64",
        col.data_type()
    )))
}

fn build_rollup_output_ipc(
    group_by: &[String],
    i64_cols: &[String],
    dec_cols: &[(String, u8, i8)],
    accum: &BTreeMap<Vec<Option<String>>, GroupAccumulator>,
) -> Result<Vec<u8>, OlapError> {
    let mut fields = Vec::with_capacity(group_by.len() + i64_cols.len() + dec_cols.len() + 1);
    for col in group_by {
        // Preserve SQL/Arrow NULL distinctly from empty string `""`.
        fields.push(Field::new(col, DataType::Utf8, true));
    }
    for col in i64_cols {
        fields.push(Field::new(col, DataType::Int64, false));
    }
    for (col, prec, scale) in dec_cols {
        fields.push(Field::new(col, DataType::Decimal128(*prec, *scale), false));
    }
    fields.push(Field::new("row_count", DataType::Int64, false));

    let schema = Arc::new(Schema::new(fields));
    let mut columns: Vec<ArrayRef> = Vec::with_capacity(schema.fields().len());

    for g_idx in 0..group_by.len() {
        let vals: Vec<Option<&str>> = accum
            .keys()
            .map(|k| k.get(g_idx).and_then(|opt| opt.as_deref()))
            .collect();
        columns.push(Arc::new(StringArray::from(vals)));
    }
    for i_idx in 0..i64_cols.len() {
        let vals: Vec<i64> = accum.values().map(|a| a.sums_i64[i_idx]).collect();
        columns.push(Arc::new(Int64Array::from(vals)));
    }
    for (d_idx, (col_name, prec, scale)) in dec_cols.iter().enumerate() {
        let vals: Vec<i128> = accum.values().map(|a| a.sums_dec[d_idx]).collect();
        for &v in &vals {
            validate_decimal128_precision_bound(v, *prec, col_name)?;
        }
        let arr = Decimal128Array::from(vals)
            .with_precision_and_scale(*prec, *scale)
            .map_err(|err| {
                OlapError::QueryFailed(format!("Decimal128 output array build failed: {err}"))
            })?;
        arr.validate_decimal_precision(*prec).map_err(|err| {
            OlapError::NumericOverflow(format!(
                "Decimal128 output precision validation failed for '{col_name}': {err}"
            ))
        })?;
        columns.push(Arc::new(arr));
    }
    let counts: Vec<i64> = accum
        .values()
        .map(|a| i64::try_from(a.row_count).unwrap_or(i64::MAX))
        .collect();
    columns.push(Arc::new(Int64Array::from(counts)));

    let batch = RecordBatch::try_new(Arc::clone(&schema), columns).map_err(|err| {
        OlapError::QueryFailed(format!("rollup output RecordBatch build failed: {err}"))
    })?;
    write_arrow_ipc_stream(&schema, &[batch])
}

/// Opens an air-gapped in-memory DuckDB connection with external file/network/extension access
/// unconditionally disabled and configuration permanently locked (`SET enable_external_access=false;
/// SET lock_configuration=true;`).
#[cfg(feature = "duckdb-engine")]
pub fn open_sandboxed_duckdb_connection() -> Result<duckdb::Connection, OlapError> {
    let config = duckdb::Config::default()
        .enable_external_access(false)
        .map_err(|err| {
            OlapError::QueryFailed(format!(
                "DuckDB Config::enable_external_access(false) failed: {err}"
            ))
        })?
        .enable_autoload_extension(false)
        .map_err(|err| {
            OlapError::QueryFailed(format!(
                "DuckDB Config::enable_autoload_extension(false) failed: {err}"
            ))
        })?;
    let conn = duckdb::Connection::open_in_memory_with_flags(config)
        .map_err(|err| OlapError::QueryFailed(format!("DuckDB open_in_memory failed: {err}")))?;
    conn.execute_batch(
        "SET enable_external_access = false; \
         SET autoinstall_known_extensions = false; \
         SET autoload_known_extensions = false; \
         SET lock_configuration = true;",
    )
    .map_err(|err| {
        OlapError::QueryFailed(format!("DuckDB lockdown configuration failed: {err}"))
    })?;
    Ok(conn)
}

#[cfg(feature = "duckdb-engine")]
fn quote_duckdb_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

#[cfg(feature = "duckdb-engine")]
fn arrow_type_to_duckdb_sql(col_name: &str, dt: &DataType) -> Result<String, OlapError> {
    match dt {
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => Ok("VARCHAR".to_owned()),
        DataType::Int8 => Ok("TINYINT".to_owned()),
        DataType::Int16 => Ok("SMALLINT".to_owned()),
        DataType::Int32 => Ok("INTEGER".to_owned()),
        DataType::Int64 => Ok("BIGINT".to_owned()),
        DataType::UInt8 => Ok("UTINYINT".to_owned()),
        DataType::UInt16 => Ok("USMALLINT".to_owned()),
        DataType::UInt32 => Ok("UINTEGER".to_owned()),
        DataType::UInt64 => Ok("UBIGINT".to_owned()),
        DataType::Boolean => Ok("BOOLEAN".to_owned()),
        DataType::Binary | DataType::LargeBinary => Ok("BLOB".to_owned()),
        DataType::Date32 => Ok("DATE".to_owned()),
        DataType::Decimal128(precision, scale) => {
            if *precision == 0 || *precision > MONETARY_DECIMAL_PRECISION || *scale < 0 {
                return Err(OlapError::QueryFailed(format!(
                    "unsupported Decimal128({precision}, {scale}) for DuckDB column '{col_name}'"
                )));
            }
            let scale_u8 = u8::try_from(*scale).map_err(|_| {
                OlapError::QueryFailed(format!(
                    "negative Decimal128 scale {scale} on column '{col_name}'"
                ))
            })?;
            if scale_u8 > *precision {
                return Err(OlapError::QueryFailed(format!(
                    "Decimal128 scale {scale_u8} exceeds precision {precision} on column '{col_name}'"
                )));
            }
            Ok(format!("DECIMAL({precision}, {scale_u8})"))
        }
        DataType::Float16 | DataType::Float32 | DataType::Float64 => {
            Err(OlapError::FloatColumnForbidden(format!(
                "column '{col_name}' uses forbidden floating-point type {dt:?}"
            )))
        }
        other => Err(OlapError::QueryFailed(format!(
            "unsupported Arrow column type {other:?} on '{col_name}' for DuckDB ingestion"
        ))),
    }
}

#[cfg(feature = "duckdb-engine")]
fn arrow_cell_to_duckdb_value(
    col: &ArrayRef,
    col_name: &str,
    row: usize,
) -> Result<duckdb::types::Value, OlapError> {
    use arrow::array::{
        BinaryArray, BooleanArray, Date32Array, Int8Array, Int16Array, Int32Array,
        LargeBinaryArray, LargeStringArray, UInt8Array, UInt16Array, UInt32Array, UInt64Array,
    };
    use duckdb::types::{Decimal as DuckDecimal, Value as DuckValue};

    if col.is_null(row) {
        return Ok(DuckValue::Null);
    }

    match col.data_type() {
        DataType::Utf8 => {
            let a = col.as_any().downcast_ref::<StringArray>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' Utf8 downcast failed"))
            })?;
            Ok(DuckValue::Text(a.value(row).to_owned()))
        }
        DataType::LargeUtf8 => {
            let a = col
                .as_any()
                .downcast_ref::<LargeStringArray>()
                .ok_or_else(|| {
                    OlapError::QueryFailed(format!("'{col_name}' LargeUtf8 downcast failed"))
                })?;
            Ok(DuckValue::Text(a.value(row).to_owned()))
        }
        DataType::Utf8View => {
            let a = col
                .as_any()
                .downcast_ref::<StringViewArray>()
                .ok_or_else(|| {
                    OlapError::QueryFailed(format!("'{col_name}' Utf8View downcast failed"))
                })?;
            Ok(DuckValue::Text(a.value(row).to_owned()))
        }
        DataType::Int8 => {
            let a = col.as_any().downcast_ref::<Int8Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' Int8 downcast failed"))
            })?;
            Ok(DuckValue::TinyInt(a.value(row)))
        }
        DataType::Int16 => {
            let a = col.as_any().downcast_ref::<Int16Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' Int16 downcast failed"))
            })?;
            Ok(DuckValue::SmallInt(a.value(row)))
        }
        DataType::Int32 => {
            let a = col.as_any().downcast_ref::<Int32Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' Int32 downcast failed"))
            })?;
            Ok(DuckValue::Int(a.value(row)))
        }
        DataType::Int64 => {
            let a = col.as_any().downcast_ref::<Int64Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' Int64 downcast failed"))
            })?;
            Ok(DuckValue::BigInt(a.value(row)))
        }
        DataType::UInt8 => {
            let a = col.as_any().downcast_ref::<UInt8Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' UInt8 downcast failed"))
            })?;
            Ok(DuckValue::UTinyInt(a.value(row)))
        }
        DataType::UInt16 => {
            let a = col.as_any().downcast_ref::<UInt16Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' UInt16 downcast failed"))
            })?;
            Ok(DuckValue::USmallInt(a.value(row)))
        }
        DataType::UInt32 => {
            let a = col.as_any().downcast_ref::<UInt32Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' UInt32 downcast failed"))
            })?;
            Ok(DuckValue::UInt(a.value(row)))
        }
        DataType::UInt64 => {
            let a = col.as_any().downcast_ref::<UInt64Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' UInt64 downcast failed"))
            })?;
            Ok(DuckValue::UBigInt(a.value(row)))
        }
        DataType::Boolean => {
            let a = col.as_any().downcast_ref::<BooleanArray>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' Boolean downcast failed"))
            })?;
            Ok(DuckValue::Boolean(a.value(row)))
        }
        DataType::Binary => {
            let a = col.as_any().downcast_ref::<BinaryArray>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' Binary downcast failed"))
            })?;
            Ok(DuckValue::Blob(a.value(row).to_vec()))
        }
        DataType::LargeBinary => {
            let a = col
                .as_any()
                .downcast_ref::<LargeBinaryArray>()
                .ok_or_else(|| {
                    OlapError::QueryFailed(format!("'{col_name}' LargeBinary downcast failed"))
                })?;
            Ok(DuckValue::Blob(a.value(row).to_vec()))
        }
        DataType::Date32 => {
            let a = col.as_any().downcast_ref::<Date32Array>().ok_or_else(|| {
                OlapError::QueryFailed(format!("'{col_name}' Date32 downcast failed"))
            })?;
            Ok(DuckValue::Date32(a.value(row)))
        }
        DataType::Decimal128(precision, scale) => {
            let a = col
                .as_any()
                .downcast_ref::<Decimal128Array>()
                .ok_or_else(|| {
                    OlapError::QueryFailed(format!("'{col_name}' Decimal128 downcast failed"))
                })?;
            let raw = a.value(row);
            validate_decimal128_precision_bound(raw, *precision, col_name)?;
            let scale_u8 = u8::try_from(*scale).map_err(|_| {
                OlapError::QueryFailed(format!("negative scale {scale} on '{col_name}'"))
            })?;
            let dec = DuckDecimal::new(*precision, scale_u8, raw).map_err(|err| {
                OlapError::NumericOverflow(format!(
                    "Decimal128({precision}, {scale_u8}) out of range on '{col_name}': {err}"
                ))
            })?;
            Ok(DuckValue::Decimal(dec))
        }
        DataType::Float16 | DataType::Float32 | DataType::Float64 => {
            Err(OlapError::FloatColumnForbidden(format!(
                "column '{col_name}' uses forbidden floating-point type {:?}",
                col.data_type()
            )))
        }
        other => Err(OlapError::QueryFailed(format!(
            "unsupported Arrow type {other:?} on column '{col_name}'"
        ))),
    }
}

/// Materializes Zero-Float validated Arrow `RecordBatch`es into an in-memory DuckDB table via
/// `Appender` (zero external filesystem access).
#[cfg(feature = "duckdb-engine")]
fn load_arrow_batches_into_duckdb(
    conn: &duckdb::Connection,
    table_name: &str,
    schema: &SchemaRef,
    batches: &[RecordBatch],
) -> Result<u64, OlapError> {
    validate_schema_no_floats(schema)?;
    if schema.fields().is_empty() {
        return Err(OlapError::InvalidInput(
            "cannot load Arrow schema with 0 columns into DuckDB".to_owned(),
        ));
    }

    let mut col_defs = Vec::with_capacity(schema.fields().len());
    for field in schema.fields() {
        let sql_ty = arrow_type_to_duckdb_sql(field.name(), field.data_type())?;
        col_defs.push(format!("{} {sql_ty}", quote_duckdb_ident(field.name())));
    }
    let create_sql = format!(
        "CREATE TABLE {} ({})",
        quote_duckdb_ident(table_name),
        col_defs.join(", ")
    );
    conn.execute_batch(&create_sql)
        .map_err(|err| OlapError::QueryFailed(format!("DuckDB CREATE TABLE failed: {err}")))?;

    let mut appender = conn
        .appender(table_name)
        .map_err(|err| OlapError::QueryFailed(format!("DuckDB appender init failed: {err}")))?;

    let num_cols = schema.fields().len();
    let mut total_rows = 0u64;
    for batch in batches {
        let batch_rows = batch.num_rows();
        total_rows = total_rows
            .checked_add(u64::try_from(batch_rows).unwrap_or(u64::MAX))
            .ok_or_else(|| OlapError::NumericOverflow("total_rows overflow".to_owned()))?;
        for row_idx in 0..batch_rows {
            let mut row_vals = Vec::with_capacity(num_cols);
            for col_idx in 0..num_cols {
                let col_name = schema.field(col_idx).name();
                row_vals.push(arrow_cell_to_duckdb_value(
                    batch.column(col_idx),
                    col_name,
                    row_idx,
                )?);
            }
            appender
                .append_row(duckdb::appender_params_from_iter(row_vals))
                .map_err(|err| {
                    OlapError::QueryFailed(format!("DuckDB append_row failed: {err}"))
                })?;
        }
    }
    appender
        .flush()
        .map_err(|err| OlapError::QueryFailed(format!("DuckDB appender flush failed: {err}")))?;
    Ok(total_rows)
}

#[cfg(feature = "duckdb-engine")]
fn map_duckdb_query_error(context: &str, err: duckdb::Error) -> OlapError {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("overflow") || lower.contains("out of range") {
        OlapError::NumericOverflow(format!("{context}: {msg}"))
    } else {
        OlapError::QueryFailed(format!("{context}: {msg}"))
    }
}

/// Executes a real DuckDB `GROUP BY` / `SUM` rollup query over the materialized Arrow/Parquet
/// dataset inside a locked-down in-memory DuckDB instance (`enable_external_access=false`,
/// `lock_configuration=true`), enforcing exact `Int64` and `Decimal128(38, 2)` precision & overflow
/// invariants (`M7`).
#[cfg(feature = "duckdb-engine")]
pub fn rollup_batches_duckdb(
    schema: &SchemaRef,
    batches: &[RecordBatch],
    plan: &ArrowRollupPlan,
) -> Result<ArrowRollupOutput, OlapError> {
    use duckdb::types::ValueRef;

    validate_schema_no_floats(schema)?;
    if plan.sum_columns.is_empty() {
        return Err(OlapError::InvalidInput(
            "rollup plan must specify at least one sum_column".to_owned(),
        ));
    }

    for col in &plan.group_by {
        let idx = schema.index_of(col).map_err(|_| {
            OlapError::QueryFailed(format!("group_by column '{col}' not found in Arrow schema"))
        })?;
        match schema.field(idx).data_type() {
            DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View | DataType::Int64 => {}
            other => {
                return Err(OlapError::QueryFailed(format!(
                    "unsupported group_by column type {other:?}; expected Utf8, Utf8View, or Int64"
                )));
            }
        }
    }

    let mut i64_col_names = Vec::new();
    let mut dec_col_specs: Vec<(String, u8, i8)> = Vec::new();
    for col in &plan.sum_columns {
        let idx = schema.index_of(col).map_err(|_| {
            OlapError::QueryFailed(format!("sum column '{col}' not found in Arrow schema"))
        })?;
        let field = schema.field(idx);
        match field.data_type() {
            DataType::Int64 => i64_col_names.push(col.clone()),
            DataType::Decimal128(precision, scale) => {
                if *precision != MONETARY_DECIMAL_PRECISION || *scale != MONETARY_DECIMAL_SCALE {
                    return Err(OlapError::QueryFailed(format!(
                        "monetary Decimal128 column '{col}' must be strictly Decimal128({MONETARY_DECIMAL_PRECISION}, {MONETARY_DECIMAL_SCALE}), got Decimal128({precision}, {scale})"
                    )));
                }
                dec_col_specs.push((col.clone(), *precision, *scale));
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
        }
    }

    let conn = open_sandboxed_duckdb_connection()?;
    let total_rows = load_arrow_batches_into_duckdb(&conn, "input_data", schema, batches)?;

    let mut accum: BTreeMap<Vec<Option<String>>, GroupAccumulator> = BTreeMap::new();
    if total_rows > 0 {
        let mut select_exprs =
            Vec::with_capacity(plan.group_by.len() + i64_col_names.len() + dec_col_specs.len() + 1);
        for col in &plan.group_by {
            select_exprs.push(format!("CAST({} AS VARCHAR)", quote_duckdb_ident(col)));
        }
        for col in &i64_col_names {
            select_exprs.push(format!("COALESCE(SUM({}), 0)", quote_duckdb_ident(col)));
        }
        for (col, prec, scale) in &dec_col_specs {
            select_exprs.push(format!(
                "COALESCE(SUM({}), CAST(0 AS DECIMAL({prec}, {scale})))",
                quote_duckdb_ident(col)
            ));
        }
        select_exprs.push("COUNT(*)".to_owned());

        let sql = if plan.group_by.is_empty() {
            format!("SELECT {} FROM \"input_data\"", select_exprs.join(", "))
        } else {
            let group_exprs: Vec<String> = plan
                .group_by
                .iter()
                .map(|c| quote_duckdb_ident(c))
                .collect();
            format!(
                "SELECT {} FROM \"input_data\" GROUP BY {}",
                select_exprs.join(", "),
                group_exprs.join(", ")
            )
        };

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|err| map_duckdb_query_error("DuckDB rollup prepare failed", err))?;
        let mut rows = stmt
            .query([])
            .map_err(|err| map_duckdb_query_error("DuckDB rollup query failed", err))?;

        let g_len = plan.group_by.len();
        let i_len = i64_col_names.len();
        let d_len = dec_col_specs.len();

        while let Some(row) = rows
            .next()
            .map_err(|err| map_duckdb_query_error("DuckDB rollup row fetch failed", err))?
        {
            let mut key = Vec::with_capacity(g_len);
            for g_idx in 0..g_len {
                let cell = row.get_ref(g_idx).map_err(|err| {
                    OlapError::QueryFailed(format!("DuckDB key cell read failed: {err}"))
                })?;
                let opt_str = match cell {
                    ValueRef::Null => None,
                    ValueRef::Text(bytes) => {
                        let s = std::str::from_utf8(bytes).map_err(|err| {
                            OlapError::QueryFailed(format!("DuckDB key UTF-8 error: {err}"))
                        })?;
                        Some(s.to_owned())
                    }
                    other => {
                        return Err(OlapError::QueryFailed(format!(
                            "unexpected DuckDB group key cell type: {other:?}"
                        )));
                    }
                };
                key.push(opt_str);
            }

            let mut sums_i64 = Vec::with_capacity(i_len);
            for (i_pos, col_name) in i64_col_names.iter().enumerate() {
                let cell = row.get_ref(g_len + i_pos).map_err(|err| {
                    OlapError::QueryFailed(format!("DuckDB Int64 sum read failed: {err}"))
                })?;
                let sum_i128: i128 = match cell {
                    ValueRef::Null => 0,
                    ValueRef::TinyInt(v) => i128::from(v),
                    ValueRef::SmallInt(v) => i128::from(v),
                    ValueRef::Int(v) => i128::from(v),
                    ValueRef::BigInt(v) => i128::from(v),
                    ValueRef::HugeInt(v) => v,
                    ValueRef::Decimal(d) if d.scale() == 0 => d.value(),
                    ValueRef::Float(_) | ValueRef::Double(_) => {
                        return Err(OlapError::FloatColumnForbidden(format!(
                            "DuckDB returned forbidden float for Int64 sum '{col_name}'"
                        )));
                    }
                    other => {
                        return Err(OlapError::QueryFailed(format!(
                            "unexpected DuckDB Int64 sum value for '{col_name}': {other:?}"
                        )));
                    }
                };
                let exact_i64 = i64::try_from(sum_i128).map_err(|_| {
                    OlapError::NumericOverflow(format!(
                        "Int64 overflow summing column '{col_name}' in DuckDB (sum={sum_i128})"
                    ))
                })?;
                sums_i64.push(exact_i64);
            }

            let mut sums_dec = Vec::with_capacity(d_len);
            for (d_pos, (col_name, prec, expected_scale)) in dec_col_specs.iter().enumerate() {
                let cell = row.get_ref(g_len + i_len + d_pos).map_err(|err| {
                    OlapError::QueryFailed(format!("DuckDB Decimal128 sum read failed: {err}"))
                })?;
                let unscaled: i128 = match cell {
                    ValueRef::Null => 0,
                    ValueRef::Decimal(d) => {
                        let exp_u8 = u8::try_from(*expected_scale).unwrap_or(0);
                        if d.scale() != exp_u8 {
                            return Err(OlapError::QueryFailed(format!(
                                "DuckDB Decimal sum scale mismatch on '{col_name}': expected {exp_u8}, got {}",
                                d.scale()
                            )));
                        }
                        d.value()
                    }
                    ValueRef::Float(_) | ValueRef::Double(_) => {
                        return Err(OlapError::FloatColumnForbidden(format!(
                            "DuckDB returned forbidden float for Decimal128 sum '{col_name}'"
                        )));
                    }
                    other => {
                        return Err(OlapError::QueryFailed(format!(
                            "unexpected DuckDB Decimal128 sum value for '{col_name}': {other:?}"
                        )));
                    }
                };
                validate_decimal128_precision_bound(unscaled, *prec, col_name)?;
                sums_dec.push(unscaled);
            }

            let count_cell = row.get_ref(g_len + i_len + d_len).map_err(|err| {
                OlapError::QueryFailed(format!("DuckDB COUNT(*) read failed: {err}"))
            })?;
            let row_count: u64 = match count_cell {
                ValueRef::BigInt(v) => u64::try_from(v).unwrap_or(0),
                ValueRef::UBigInt(v) => v,
                ValueRef::HugeInt(v) => u64::try_from(v).unwrap_or(u64::MAX),
                other => {
                    return Err(OlapError::QueryFailed(format!(
                        "unexpected DuckDB COUNT(*) value: {other:?}"
                    )));
                }
            };

            accum.insert(
                key,
                GroupAccumulator {
                    sums_i64,
                    sums_dec,
                    row_count,
                },
            );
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

#[cfg(feature = "duckdb-engine")]
#[derive(Debug, Clone)]
enum DuckResultCell {
    Null,
    Bool(bool),
    Int64(i64),
    Decimal { unscaled: i128, scale: u8 },
    Utf8(String),
}

/// Executes a read-only DuckDB analytical SQL query over an optional Arrow 54.2 IPC / Parquet
/// dataset inside a locked-down in-memory DuckDB instance (`enable_external_access=false`,
/// `lock_configuration=true`), enforcing the Zero-Float Law on both inputs and outputs (`M7`, `#3`).
#[cfg(feature = "duckdb-engine")]
pub fn execute_duckdb_readonly_sql_over_bytes(
    sql: &str,
    input_bytes: &[u8],
    input_format: Option<&str>,
    table_name: &str,
) -> Result<crate::OlapQueryExecution, OlapError> {
    use arrow::array::BooleanArray;
    use duckdb::core::LogicalTypeId;
    use duckdb::types::ValueRef;

    let clean_sql = crate::validate_readonly_select_sql(sql)?;
    let clean_table = crate::validate_duckdb_table_name(Some(table_name))?;
    let conn = open_sandboxed_duckdb_connection()?;

    if !input_bytes.is_empty() {
        let (in_schema, in_batches) = read_arrow_or_parquet_bytes(input_bytes, input_format)?;
        let _ = load_arrow_batches_into_duckdb(&conn, clean_table, &in_schema, &in_batches)?;
    }

    let mut stmt = conn
        .prepare(clean_sql)
        .map_err(|err| map_duckdb_query_error("DuckDB SQL prepare failed", err))?;
    let mut rows = stmt
        .query([])
        .map_err(|err| map_duckdb_query_error("DuckDB SQL execute failed", err))?;

    let (col_names, col_type_ids) = {
        let executed_stmt = rows.as_ref().ok_or_else(|| {
            OlapError::QueryFailed("DuckDB executed statement metadata unavailable".to_owned())
        })?;
        let count = executed_stmt.column_count();
        let names = executed_stmt.column_names();
        let mut type_ids = Vec::with_capacity(count);
        for idx in 0..count {
            let tid = executed_stmt.column_logical_type(idx).id();
            if matches!(tid, LogicalTypeId::Float | LogicalTypeId::Double) {
                let cname = names.get(idx).map(String::as_str).unwrap_or("?");
                return Err(OlapError::FloatColumnForbidden(format!(
                    "DuckDB SQL output column '{cname}' has forbidden floating-point type {tid:?}"
                )));
            }
            type_ids.push(tid);
        }
        (names, type_ids)
    };

    let num_cols = col_names.len();
    let mut col_cells: Vec<Vec<DuckResultCell>> = vec![Vec::new(); num_cols];
    let mut json_rows: Vec<serde_json::Value> = Vec::new();

    while let Some(row) = rows
        .next()
        .map_err(|err| map_duckdb_query_error("DuckDB SQL row fetch failed", err))?
    {
        let mut obj = serde_json::Map::new();
        for col_idx in 0..num_cols {
            let col_name = &col_names[col_idx];
            let vref = row.get_ref(col_idx).map_err(|err| {
                OlapError::QueryFailed(format!(
                    "DuckDB SQL cell read failed on '{col_name}': {err}"
                ))
            })?;
            let (cell, jval) = match vref {
                ValueRef::Null => (DuckResultCell::Null, serde_json::Value::Null),
                ValueRef::Boolean(b) => (DuckResultCell::Bool(b), serde_json::Value::Bool(b)),
                ValueRef::TinyInt(v) => {
                    let i = i64::from(v);
                    (DuckResultCell::Int64(i), serde_json::json!(i))
                }
                ValueRef::SmallInt(v) => {
                    let i = i64::from(v);
                    (DuckResultCell::Int64(i), serde_json::json!(i))
                }
                ValueRef::Int(v) => {
                    let i = i64::from(v);
                    (DuckResultCell::Int64(i), serde_json::json!(i))
                }
                ValueRef::BigInt(v) => (DuckResultCell::Int64(v), serde_json::json!(v)),
                ValueRef::UTinyInt(v) => {
                    let i = i64::from(v);
                    (DuckResultCell::Int64(i), serde_json::json!(i))
                }
                ValueRef::USmallInt(v) => {
                    let i = i64::from(v);
                    (DuckResultCell::Int64(i), serde_json::json!(i))
                }
                ValueRef::UInt(v) => {
                    let i = i64::from(v);
                    (DuckResultCell::Int64(i), serde_json::json!(i))
                }
                ValueRef::UBigInt(v) => match i64::try_from(v) {
                    Ok(i) => (DuckResultCell::Int64(i), serde_json::json!(i)),
                    Err(_) => {
                        let s = v.to_string();
                        (
                            DuckResultCell::Utf8(s.clone()),
                            serde_json::Value::String(s),
                        )
                    }
                },
                ValueRef::HugeInt(v) => match i64::try_from(v) {
                    Ok(i) => (DuckResultCell::Int64(i), serde_json::json!(i)),
                    Err(_) => {
                        if (-MAX_DECIMAL128_38..=MAX_DECIMAL128_38).contains(&v) {
                            (
                                DuckResultCell::Decimal {
                                    unscaled: v,
                                    scale: 0,
                                },
                                serde_json::Value::String(v.to_string()),
                            )
                        } else {
                            let s = v.to_string();
                            (
                                DuckResultCell::Utf8(s.clone()),
                                serde_json::Value::String(s),
                            )
                        }
                    }
                },
                ValueRef::UHugeInt(v) => {
                    let s = v.to_string();
                    (
                        DuckResultCell::Utf8(s.clone()),
                        serde_json::Value::String(s),
                    )
                }
                ValueRef::Decimal(d) => {
                    let scale_i8 = i8::try_from(d.scale()).unwrap_or(0);
                    validate_decimal128_precision_bound(
                        d.value(),
                        MONETARY_DECIMAL_PRECISION,
                        col_name,
                    )?;
                    let formatted = format_decimal128_exact(d.value(), scale_i8);
                    (
                        DuckResultCell::Decimal {
                            unscaled: d.value(),
                            scale: d.scale(),
                        },
                        serde_json::Value::String(formatted),
                    )
                }
                ValueRef::Text(bytes) => {
                    let s = std::str::from_utf8(bytes)
                        .map_err(|err| {
                            OlapError::QueryFailed(format!(
                                "DuckDB SQL UTF-8 decode error on '{col_name}': {err}"
                            ))
                        })?
                        .to_owned();
                    (
                        DuckResultCell::Utf8(s.clone()),
                        serde_json::Value::String(s),
                    )
                }
                ValueRef::Date32(days) => (
                    DuckResultCell::Int64(i64::from(days)),
                    serde_json::json!(days),
                ),
                ValueRef::Float(_) | ValueRef::Double(_) => {
                    return Err(OlapError::FloatColumnForbidden(format!(
                        "DuckDB SQL output column '{col_name}' produced forbidden floating-point value"
                    )));
                }
                other => {
                    let s = format!("{other:?}");
                    (
                        DuckResultCell::Utf8(s.clone()),
                        serde_json::Value::String(s),
                    )
                }
            };
            col_cells[col_idx].push(cell);
            obj.insert(col_name.clone(), jval);
        }
        json_rows.push(serde_json::Value::Object(obj));
    }

    let row_count = json_rows.len();
    let mut fields = Vec::with_capacity(num_cols);
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(num_cols);

    for col_idx in 0..num_cols {
        let name = &col_names[col_idx];
        let cells = &col_cells[col_idx];
        let tid = col_type_ids[col_idx];

        let has_decimal = cells
            .iter()
            .any(|c| matches!(c, DuckResultCell::Decimal { .. }));
        let has_utf8 = cells.iter().any(|c| matches!(c, DuckResultCell::Utf8(_)));
        let has_bool = cells.iter().any(|c| matches!(c, DuckResultCell::Bool(_)));
        let has_i64 = cells.iter().any(|c| matches!(c, DuckResultCell::Int64(_)));

        if has_utf8
            || (!has_i64 && !has_decimal && !has_bool && matches!(tid, LogicalTypeId::Varchar))
        {
            fields.push(Field::new(name, DataType::Utf8, true));
            let vals: Vec<Option<String>> = cells
                .iter()
                .map(|c| match c {
                    DuckResultCell::Null => None,
                    DuckResultCell::Bool(b) => Some(b.to_string()),
                    DuckResultCell::Int64(i) => Some(i.to_string()),
                    DuckResultCell::Decimal { unscaled, scale } => Some(format_decimal128_exact(
                        *unscaled,
                        i8::try_from(*scale).unwrap_or(0),
                    )),
                    DuckResultCell::Utf8(s) => Some(s.clone()),
                })
                .collect();
            arrays.push(Arc::new(StringArray::from(vals)));
        } else if has_decimal || matches!(tid, LogicalTypeId::Decimal) {
            let target_scale = cells
                .iter()
                .find_map(|c| match c {
                    DuckResultCell::Decimal { scale, .. } => i8::try_from(*scale).ok(),
                    _ => None,
                })
                .unwrap_or(MONETARY_DECIMAL_SCALE);
            fields.push(Field::new(
                name,
                DataType::Decimal128(MONETARY_DECIMAL_PRECISION, target_scale),
                true,
            ));
            let vals: Vec<Option<i128>> = cells
                .iter()
                .map(|c| match c {
                    DuckResultCell::Null => None,
                    DuckResultCell::Decimal { unscaled, .. } => Some(*unscaled),
                    DuckResultCell::Int64(i) => Some(i128::from(*i)),
                    _ => None,
                })
                .collect();
            let arr = Decimal128Array::from(vals)
                .with_precision_and_scale(MONETARY_DECIMAL_PRECISION, target_scale)
                .map_err(|err| {
                    OlapError::QueryFailed(format!(
                        "DuckDB Decimal128 Arrow array build failed: {err}"
                    ))
                })?;
            arrays.push(Arc::new(arr));
        } else if has_bool || matches!(tid, LogicalTypeId::Boolean) {
            fields.push(Field::new(name, DataType::Boolean, true));
            let vals: Vec<Option<bool>> = cells
                .iter()
                .map(|c| match c {
                    DuckResultCell::Bool(b) => Some(*b),
                    _ => None,
                })
                .collect();
            arrays.push(Arc::new(BooleanArray::from(vals)));
        } else {
            fields.push(Field::new(name, DataType::Int64, true));
            let vals: Vec<Option<i64>> = cells
                .iter()
                .map(|c| match c {
                    DuckResultCell::Int64(i) => Some(*i),
                    _ => None,
                })
                .collect();
            arrays.push(Arc::new(Int64Array::from(vals)));
        }
    }

    let out_schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(Arc::clone(&out_schema), arrays)
        .map_err(|err| OlapError::QueryFailed(format!("DuckDB Arrow batch build failed: {err}")))?;
    let output_arrow_ipc = write_arrow_ipc_stream(&out_schema, &[batch])?;

    let mut payload = serde_json::Map::new();
    payload.insert("columns".to_owned(), serde_json::json!(col_names));
    payload.insert("engine".to_owned(), serde_json::json!("duckdb"));
    payload.insert("row_count".to_owned(), serde_json::json!(row_count));
    if row_count == 1
        && num_cols == 1
        && let Some(first_row) = json_rows.first().and_then(serde_json::Value::as_object)
        && let Some(first_val) = first_row.get(&col_names[0])
    {
        payload.insert("value".to_owned(), first_val.clone());
    }
    payload.insert("rows".to_owned(), serde_json::Value::Array(json_rows));

    let result_jcs = serde_jcs::to_string(&serde_json::Value::Object(payload))
        .map_err(|err| OlapError::QueryFailed(format!("DuckDB JCS serialize failed: {err}")))?;

    Ok(crate::OlapQueryExecution {
        result_jcs,
        output_arrow_ipc,
        row_count,
    })
}

/// Optional read-only DuckDB analytical scalar helper enabled ONLY via `--features duckdb-engine`
/// with external file/network access disabled and configuration locked.
#[cfg(feature = "duckdb-engine")]
pub fn execute_duckdb_readonly_scalar_i64(sql: &str) -> Result<i64, OlapError> {
    let trimmed = crate::validate_readonly_select_sql(sql)?;
    let conn = open_sandboxed_duckdb_connection()?;
    let mut stmt = conn
        .prepare(trimmed)
        .map_err(|err| map_duckdb_query_error("DuckDB prepare failed", err))?;
    let val: i64 = stmt
        .query_row([], |row| row.get(0))
        .map_err(|err| map_duckdb_query_error("DuckDB query_row failed", err))?;
    Ok(val)
}
