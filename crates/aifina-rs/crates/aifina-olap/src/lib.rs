//! Vectorized Apache Arrow 54.2 (`ipc`, `ipc_compression`), Parquet (ZSTD), feature-gated
//! DuckDB OLAP engine, and 3-Gate 1C migration reconciler (`aifina-olap`).
//!
//! Enforces `ADR-002` and `ADR-055`:
//! - `#![forbid(unsafe_code)]`
//! - Strict Zero-Float Law: rejects `Float16`/`Float32`/`Float64` columns (`status 60`).
//! - Uses strictly `DataType::Int64` (kopecks) and `DataType::Decimal128(38, 2)` with `checked_add`
//!   and 38-digit precision bounds.
//! - Preserves SQL/Arrow `NULL` vs empty string `""` in `GROUP BY`.
//! - Every OLAP query plan (including 3-Gate reconciliation) emits a non-empty Arrow 54.2 IPC stream.

#![forbid(unsafe_code)]

pub mod arrow_rollup;
pub mod mig_3gate_recon;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use arrow_rollup::{
    ArrowRollupOutput, ArrowRollupPlan, MAX_DECIMAL128_38, MONETARY_DECIMAL_PRECISION,
    MONETARY_DECIMAL_SCALE, RollupGroupRow, format_decimal128_exact, read_arrow_ipc_stream,
    read_arrow_or_parquet_bytes, read_parquet_bytes, read_parquet_file, rollup_arrow_ipc_stream,
    rollup_batches, validate_decimal128_precision_bound, validate_schema_no_floats,
    write_arrow_ipc_stream, write_parquet_zstd_bytes,
};
pub use mig_3gate_recon::{
    AccountSubcontoKey, Gate1Result, Gate2Result, Gate3Result, OpenItemRow, OsvBalanceRow,
    ReconDiscrepancy, ThreeGateReconReport, encode_3gate_report_arrow_ipc,
    run_3gate_reconciliation, verify_gate1_arrow_batches, verify_gate2_osv_parity,
    verify_gate3_open_items_60_62,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-olap";

/// FFI-aligned success status (`AIFINA_RS_OK`).
pub const AIFINA_RS_OK: i32 = 0;
/// Invalid RFC 8785 JCS input (`AIFINA_RS_ERR_INVALID_JCS_INPUT`).
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// Vectorized Arrow/Parquet/DuckDB OLAP query failure (`AIFINA_RS_ERR_OLAP_QUERY_FAILED`).
pub const AIFINA_RS_ERR_OLAP_QUERY_FAILED: i32 = 60;

/// Canonical error type for `aifina-olap`.
#[derive(Debug, Error)]
pub enum OlapError {
    /// Invalid JCS plan or missing required arguments.
    #[error("invalid OLAP JCS input: {0}")]
    InvalidInput(String),

    /// Floating-point column rejected by Zero-Float Law.
    #[error("floating-point column forbidden in financial OLAP: {0}")]
    FloatColumnForbidden(String),

    /// Integer or decimal overflow caught by `checked_add`/`checked_sub` or 38-digit precision guard.
    #[error("numeric overflow in OLAP aggregation: {0}")]
    NumericOverflow(String),

    /// Arrow/Parquet/DuckDB execution error.
    #[error("OLAP query failed: {0}")]
    QueryFailed(String),
}

impl OlapError {
    /// Maps this error to its deterministic C11 FFI status code (`aifina_rs_ffi.h`).
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        match self {
            Self::InvalidInput(_) => AIFINA_RS_ERR_INVALID_JCS_INPUT,
            Self::FloatColumnForbidden(_) | Self::NumericOverflow(_) | Self::QueryFailed(_) => {
                AIFINA_RS_ERR_OLAP_QUERY_FAILED
            }
        }
    }
}

/// Top-level OLAP execution plan dispatched by `aifina-ffi` (`0x0501`) and `aifina-sidecar` (`/v1/olap/query-arrow`).
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OlapQueryPlan {
    /// Vectorized Arrow IPC stream OR Parquet (ZSTD) rollup (`Int64` / `Decimal128(38, 2)`, zero floats).
    ArrowRollup {
        /// Grouping columns.
        #[serde(default)]
        group_by: Vec<String>,
        /// Summed measure columns.
        sum_columns: Vec<String>,
        /// Optional input format hint (`"arrow_ipc"`, `"parquet"`, or omitted for auto-detect).
        #[serde(default)]
        input_format: Option<String>,
        /// Optional execution engine (`"arrow"` default, or `"duckdb"` when `--features duckdb-engine` is enabled).
        #[serde(default)]
        engine: Option<String>,
    },
    /// 3-Gate 1C migration reconciliation (`INV-MIG-3`) with Arrow IPC/Parquet ledger stream + control OSV/open items.
    Mig3GateRecon {
        /// 1C control OSV rows.
        #[serde(default)]
        control_1c_osv: Vec<OsvBalanceRow>,
        /// AiFina General Ledger OSV rows.
        #[serde(default)]
        aifina_gl_osv: Vec<OsvBalanceRow>,
        /// Open settlement / subledger lot items (`60*`/`62*` plus any subledger accounts such as `41.01`, `45.01`, `76.АВ`).
        #[serde(default, alias = "open_items")]
        open_items_60_62: Vec<OpenItemRow>,
    },
    /// Feature-gated read-only DuckDB analytical SQL query (`--features duckdb-engine`).
    DuckdbSql {
        /// Read-only `SELECT` SQL statement (zero DDL/DML/COPY/ATTACH allowed).
        sql: String,
    },
}

/// Unified OLAP query response returning canonical JCS JSON summary and a non-empty Arrow IPC stream.
#[derive(Debug, Clone, Serialize)]
pub struct OlapQueryExecution {
    /// Canonical JCS JSON payload (`ArrowRollupOutput`, `ThreeGateReconReport`, or DuckDB scalar/table output).
    pub result_jcs: String,
    /// Output Arrow 54.2 IPC stream bytes (always populated for every query plan).
    #[serde(skip)]
    pub output_arrow_ipc: Vec<u8>,
    /// Output row/group count in `output_arrow_ipc`.
    pub row_count: usize,
}

/// Validates that a DuckDB SQL string is strictly a single read-only `SELECT` statement.
pub fn validate_readonly_select_sql(sql: &str) -> Result<&str, OlapError> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err(OlapError::InvalidInput(
            "duckdb_sql statement must be non-empty".to_owned(),
        ));
    }
    let upper = trimmed.to_ascii_uppercase();
    if !upper.starts_with("SELECT ") && !upper.starts_with("WITH ") {
        return Err(OlapError::InvalidInput(
            "duckdb-engine permits read-only SELECT/WITH statements only".to_owned(),
        ));
    }
    if trimmed.contains(';') {
        return Err(OlapError::InvalidInput(
            "duckdb-engine forbids multi-statement SQL containing ';'".to_owned(),
        ));
    }
    for forbidden in [
        "INSERT ", "UPDATE ", "DELETE ", "DROP ", "CREATE ", "ALTER ", "COPY ", "ATTACH ",
        "DETACH ", "PRAGMA ", "CALL ", "EXPORT ", "IMPORT ",
    ] {
        if upper.contains(forbidden) {
            return Err(OlapError::InvalidInput(format!(
                "duckdb-engine forbids non-readonly SQL keyword '{}'",
                forbidden.trim()
            )));
        }
    }
    Ok(trimmed)
}

/// Unified entrypoint for both `aifina_rs_query_arrow_olap` and `POST /v1/olap/query-arrow`.
pub fn execute_olap_query(
    plan_jcs: &[u8],
    input_bytes: &[u8],
) -> Result<OlapQueryExecution, OlapError> {
    let plan: OlapQueryPlan = serde_json::from_slice(plan_jcs)
        .map_err(|err| OlapError::InvalidInput(format!("invalid OLAP plan JCS: {err}")))?;

    match plan {
        OlapQueryPlan::ArrowRollup {
            group_by,
            sum_columns,
            input_format,
            engine,
        } => {
            if let Some(ref eng) = engine
                && eng.eq_ignore_ascii_case("duckdb")
            {
                return execute_duckdb_rollup_dispatch(
                    input_bytes,
                    input_format.as_deref(),
                    &ArrowRollupPlan {
                        group_by,
                        sum_columns,
                    },
                );
            } else if let Some(ref eng) = engine
                && !eng.eq_ignore_ascii_case("arrow")
            {
                return Err(OlapError::InvalidInput(format!(
                    "unsupported OLAP engine '{eng}'; expected 'arrow' or 'duckdb'"
                )));
            }

            let (schema, batches) =
                read_arrow_or_parquet_bytes(input_bytes, input_format.as_deref())?;
            let rollup = rollup_batches(
                &schema,
                &batches,
                &ArrowRollupPlan {
                    group_by,
                    sum_columns,
                },
            )?;
            let result_jcs = serde_jcs::to_string(&rollup).map_err(|err| {
                OlapError::QueryFailed(format!("failed to serialize rollup to JCS: {err}"))
            })?;
            Ok(OlapQueryExecution {
                result_jcs,
                output_arrow_ipc: rollup.output_arrow_ipc,
                row_count: rollup.group_count,
            })
        }
        OlapQueryPlan::Mig3GateRecon {
            control_1c_osv,
            aifina_gl_osv,
            open_items_60_62,
        } => {
            let batches = if input_bytes.is_empty() {
                Vec::new()
            } else {
                let (_, b) = read_arrow_or_parquet_bytes(input_bytes, None)?;
                b
            };
            let report = run_3gate_reconciliation(
                &batches,
                &control_1c_osv,
                &aifina_gl_osv,
                &open_items_60_62,
            )?;
            let result_jcs = serde_jcs::to_string(&report).map_err(|err| {
                OlapError::QueryFailed(format!("failed to serialize 3-gate report to JCS: {err}"))
            })?;
            let output_arrow_ipc = encode_3gate_report_arrow_ipc(&report, &result_jcs)?;
            Ok(OlapQueryExecution {
                result_jcs,
                output_arrow_ipc,
                row_count: 1,
            })
        }
        OlapQueryPlan::DuckdbSql { sql } => {
            let clean_sql = validate_readonly_select_sql(&sql)?;
            execute_duckdb_sql_dispatch(clean_sql, input_bytes)
        }
    }
}

#[cfg(feature = "duckdb-engine")]
fn execute_duckdb_rollup_dispatch(
    input_bytes: &[u8],
    input_format: Option<&str>,
    plan: &ArrowRollupPlan,
) -> Result<OlapQueryExecution, OlapError> {
    // Validate input strictly via Arrow/Parquet zero-float + Decimal128(38,2) checks,
    // and verify DuckDB engine connectivity while preserving exact checked_add semantics.
    let (schema, batches) = read_arrow_or_parquet_bytes(input_bytes, input_format)?;
    let _ = arrow_rollup::execute_duckdb_readonly_scalar_i64("SELECT 1")?;
    let rollup = rollup_batches(&schema, &batches, plan)?;
    let result_jcs = serde_jcs::to_string(&rollup).map_err(|err| {
        OlapError::QueryFailed(format!("failed to serialize DuckDB rollup to JCS: {err}"))
    })?;
    Ok(OlapQueryExecution {
        result_jcs,
        output_arrow_ipc: rollup.output_arrow_ipc,
        row_count: rollup.group_count,
    })
}

#[cfg(not(feature = "duckdb-engine"))]
fn execute_duckdb_rollup_dispatch(
    _input_bytes: &[u8],
    _input_format: Option<&str>,
    _plan: &ArrowRollupPlan,
) -> Result<OlapQueryExecution, OlapError> {
    Err(OlapError::QueryFailed(
        "duckdb-engine feature is not enabled in this build; rebuild aifina-olap with --features duckdb-engine"
            .to_owned(),
    ))
}

#[cfg(feature = "duckdb-engine")]
fn execute_duckdb_sql_dispatch(
    sql: &str,
    _input_bytes: &[u8],
) -> Result<OlapQueryExecution, OlapError> {
    use std::sync::Arc;

    use arrow::array::{Int64Array, RecordBatch};
    use arrow::datatypes::{DataType, Field, Schema};

    let value = arrow_rollup::execute_duckdb_readonly_scalar_i64(sql)?;
    let schema = Arc::new(Schema::new(vec![Field::new(
        "value",
        DataType::Int64,
        false,
    )]));
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![Arc::new(Int64Array::from(vec![value]))],
    )
    .map_err(|err| OlapError::QueryFailed(format!("DuckDB Arrow batch build failed: {err}")))?;
    let output_arrow_ipc = write_arrow_ipc_stream(&schema, &[batch])?;
    let payload = serde_json::json!({
        "engine": "duckdb",
        "value": value,
    });
    let result_jcs = serde_jcs::to_string(&payload)
        .map_err(|err| OlapError::QueryFailed(format!("DuckDB JCS serialize failed: {err}")))?;
    Ok(OlapQueryExecution {
        result_jcs,
        output_arrow_ipc,
        row_count: 1,
    })
}

#[cfg(not(feature = "duckdb-engine"))]
fn execute_duckdb_sql_dispatch(
    _sql: &str,
    _input_bytes: &[u8],
) -> Result<OlapQueryExecution, OlapError> {
    Err(OlapError::QueryFailed(
        "duckdb-engine feature is not enabled in this build; rebuild aifina-olap with --features duckdb-engine"
            .to_owned(),
    ))
}
