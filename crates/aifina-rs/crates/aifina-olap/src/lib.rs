//! Vectorized Apache Arrow 54.2 (`ipc`, `ipc_compression`), Parquet (ZSTD), feature-gated
//! DuckDB OLAP engine, and 3-Gate 1C migration reconciler (`aifina-olap`).
//!
//! Enforces `ADR-002` and `ADR-055`:
//! - `#![forbid(unsafe_code)]`
//! - Strict Zero-Float Law: rejects `Float16`/`Float32`/`Float64` columns (`status 60`).
//! - Uses `DataType::Int64` (kopecks) and `DataType::Decimal128(38, 2)` with `checked_add`.

#![forbid(unsafe_code)]

pub mod arrow_rollup;
pub mod mig_3gate_recon;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use arrow_rollup::{
    ArrowRollupOutput, ArrowRollupPlan, MONETARY_DECIMAL_PRECISION, MONETARY_DECIMAL_SCALE,
    RollupGroupRow, format_decimal128_exact, read_arrow_ipc_stream, read_parquet_file,
    rollup_arrow_ipc_stream, rollup_batches, validate_schema_no_floats, write_arrow_ipc_stream,
    write_parquet_zstd_bytes,
};
pub use mig_3gate_recon::{
    AccountSubcontoKey, Gate1Result, Gate2Result, Gate3Result, OpenItemRow, OsvBalanceRow,
    ReconDiscrepancy, ThreeGateReconReport, run_3gate_reconciliation, verify_gate1_arrow_batches,
    verify_gate2_osv_parity, verify_gate3_open_items_60_62,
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

    /// Integer or decimal overflow caught by `checked_add`/`checked_sub`.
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
    /// Vectorized Arrow IPC stream rollup (`Int64` / `Decimal128`, zero floats).
    ArrowRollup {
        /// Grouping columns.
        #[serde(default)]
        group_by: Vec<String>,
        /// Summed measure columns.
        sum_columns: Vec<String>,
    },
    /// 3-Gate 1C migration reconciliation (`INV-MIG-3`) with Arrow IPC ledger stream + control OSV/open items.
    Mig3GateRecon {
        /// 1C control OSV rows.
        #[serde(default)]
        control_1c_osv: Vec<OsvBalanceRow>,
        /// AiFina General Ledger OSV rows.
        #[serde(default)]
        aifina_gl_osv: Vec<OsvBalanceRow>,
        /// Open settlement items (`60*`/`62*`).
        #[serde(default)]
        open_items_60_62: Vec<OpenItemRow>,
    },
}

/// Unified OLAP query response returning canonical JCS JSON summary and optional Arrow IPC stream bytes.
#[derive(Debug, Clone, Serialize)]
pub struct OlapQueryExecution {
    /// Canonical JCS JSON payload (`ArrowRollupOutput` or `ThreeGateReconReport`).
    pub result_jcs: String,
    /// Output Arrow 54.2 IPC stream bytes (populated for `arrow_rollup`, empty for JSON-only reports).
    #[serde(skip)]
    pub output_arrow_ipc: Vec<u8>,
    /// Output row/group count.
    pub row_count: usize,
}

/// Unified entrypoint for both `aifina_rs_query_arrow_olap` and `POST /v1/olap/query-arrow`.
pub fn execute_olap_query(
    plan_jcs: &[u8],
    arrow_ipc_bytes: &[u8],
) -> Result<OlapQueryExecution, OlapError> {
    let plan: OlapQueryPlan = serde_json::from_slice(plan_jcs)
        .map_err(|err| OlapError::InvalidInput(format!("invalid OLAP plan JCS: {err}")))?;

    match plan {
        OlapQueryPlan::ArrowRollup {
            group_by,
            sum_columns,
        } => {
            let rollup = rollup_arrow_ipc_stream(
                arrow_ipc_bytes,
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
            let batches = if arrow_ipc_bytes.is_empty() {
                Vec::new()
            } else {
                let (_, b) = read_arrow_ipc_stream(arrow_ipc_bytes)?;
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
            Ok(OlapQueryExecution {
                result_jcs,
                output_arrow_ipc: Vec::new(),
                row_count: report.gate2.keys_checked,
            })
        }
    }
}
