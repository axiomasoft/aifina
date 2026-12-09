//! Vectorized Apache Arrow IPC & Parquet (ZSTD) rollup engine (`aifina-olap`).
//!
//! Architectural override (`00-ARCHITECTURE-OVERRIDE.md §5`): DuckDB is deferred to Phase 3+
//! (0 `duckdb` dependency on M1), and 3-Gate 1C migration reconciliation lives in `aifina-migration`.
//! Enforces `#![forbid(unsafe_code)]`, strict Zero-Float Law, and RFC 8785 JCS via `aifina-core`.

#![forbid(unsafe_code)]

pub mod arrow_rollup;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use arrow_rollup::{
    ArrowRollupOutput, ArrowRollupPlan, InputLimits, MAX_DECIMAL128_38, MAX_INPUT_DECODED_BYTES,
    MAX_INPUT_ROWS, MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE, RollupGroupRow,
    format_decimal128_exact, read_arrow_ipc_stream, read_arrow_or_parquet_bytes,
    read_parquet_bytes, read_parquet_bytes_with_limits, read_parquet_file, rollup_arrow_ipc_stream,
    rollup_batches, validate_decimal128_precision_bound, validate_schema_no_floats,
    write_arrow_ipc_stream, write_parquet_zstd_bytes,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-olap";
/// Success status code.
pub const AIFINA_RS_OK: i32 = 0;
/// Invalid RFC 8785 JCS input status code.
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// Vectorized Arrow/Parquet OLAP query failure status code.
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

    /// Input exceeds the row or decoded-size limit.
    #[error("OLAP input too large: {0}")]
    InputTooLarge(String),

    /// Arrow/Parquet execution error.
    #[error("OLAP query failed: {0}")]
    QueryFailed(String),
}

impl OlapError {
    /// Maps this error to its deterministic status code.
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        match self {
            Self::InvalidInput(_) => AIFINA_RS_ERR_INVALID_JCS_INPUT,
            Self::FloatColumnForbidden(_)
            | Self::NumericOverflow(_)
            | Self::QueryFailed(_)
            | Self::InputTooLarge(_) => AIFINA_RS_ERR_OLAP_QUERY_FAILED,
        }
    }
}

/// Top-level OLAP execution plan (`ArrowRollup` only on M1; zero DuckDB).
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OlapQueryPlan {
    /// Vectorized Arrow IPC stream or Parquet (ZSTD) rollup (`Int64` / `Decimal128(38, 2)`, zero floats).
    ArrowRollup {
        /// Grouping columns.
        #[serde(default)]
        group_by: Vec<String>,
        /// Summed measure columns.
        sum_columns: Vec<String>,
        /// Optional input format hint (`"arrow_ipc"`, `"parquet"`, or omitted for auto-detect).
        #[serde(default)]
        input_format: Option<String>,
    },
}

/// Unified OLAP query response returning canonical JCS JSON summary and a non-empty Arrow IPC stream.
#[derive(Debug, Clone, Serialize)]
pub struct OlapQueryExecution {
    /// Canonical RFC 8785 JCS JSON payload.
    pub result_jcs: String,
    /// Output Arrow IPC stream bytes.
    #[serde(skip)]
    pub output_arrow_ipc: Vec<u8>,
    /// Output group count in `output_arrow_ipc`.
    pub row_count: usize,
}

/// Executes a vectorized zero-float Arrow/Parquet rollup plan.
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
        } => {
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
            let result_jcs = aifina_core::canonicalize_jcs_string(&rollup).map_err(|err| {
                OlapError::QueryFailed(format!("failed to serialize rollup to JCS: {err}"))
            })?;
            Ok(OlapQueryExecution {
                result_jcs,
                output_arrow_ipc: rollup.output_arrow_ipc,
                row_count: rollup.group_count,
            })
        }
    }
}
