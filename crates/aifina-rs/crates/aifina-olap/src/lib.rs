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
    ///
    /// When `input_bytes` is non-empty (Arrow 54.2 IPC stream or Parquet ZSTD), the dataset is
    /// Zero-Float validated and materialized in-memory under `table_name` (default `"input_data"`).
    /// External file/network/extension access is unconditionally disabled and configuration locked.
    DuckdbSql {
        /// Read-only `SELECT`/`WITH` SQL statement (zero DDL/DML/COPY/ATTACH/external IO allowed).
        sql: String,
        /// Optional input format hint (`"arrow_ipc"`, `"parquet"`, or omitted for auto-detect).
        #[serde(default)]
        input_format: Option<String>,
        /// Optional in-memory table name for the passed Arrow/Parquet dataset (default `"input_data"`).
        #[serde(default)]
        table_name: Option<String>,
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

/// Extracts uppercase SQL identifier/keyword tokens outside single-quoted string literals.
fn extract_sql_tokens_outside_quotes(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut in_single_quote = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_single_quote {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single_quote = false;
            }
            i += 1;
            continue;
        }
        if b == b'\'' {
            in_single_quote = true;
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if let Ok(tok) = std::str::from_utf8(&bytes[start..i]) {
                tokens.push(tok.to_ascii_uppercase());
            }
        } else {
            i += 1;
        }
    }
    tokens
}

/// Validates that a DuckDB SQL string is strictly a single read-only `SELECT`/`WITH` statement
/// with zero DDL/DML/configuration mutation, zero SQL comments, and zero external-IO table functions.
pub fn validate_readonly_select_sql(sql: &str) -> Result<&str, OlapError> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err(OlapError::InvalidInput(
            "duckdb_sql statement must be non-empty".to_owned(),
        ));
    }
    if trimmed.contains(';') {
        return Err(OlapError::InvalidInput(
            "duckdb-engine forbids multi-statement SQL containing ';'".to_owned(),
        ));
    }
    if trimmed.contains("--") || trimmed.contains("/*") || trimmed.contains("*/") {
        return Err(OlapError::InvalidInput(
            "duckdb-engine forbids SQL comments ('--', '/*') in analytical queries".to_owned(),
        ));
    }

    let tokens = extract_sql_tokens_outside_quotes(trimmed);
    let Some(first) = tokens.first().map(String::as_str) else {
        return Err(OlapError::InvalidInput(
            "duckdb-engine permits read-only SELECT/WITH statements only".to_owned(),
        ));
    };
    if first != "SELECT" && first != "WITH" {
        return Err(OlapError::InvalidInput(
            "duckdb-engine permits read-only SELECT/WITH statements only".to_owned(),
        ));
    }

    const FORBIDDEN_KEYWORDS: &[&str] = &[
        "INSERT",
        "UPDATE",
        "DELETE",
        "MERGE",
        "DROP",
        "CREATE",
        "ALTER",
        "COPY",
        "ATTACH",
        "DETACH",
        "PRAGMA",
        "CALL",
        "EXPORT",
        "IMPORT",
        "SET",
        "RESET",
        "LOAD",
        "INSTALL",
        "TRUNCATE",
        "VACUUM",
        "CHECKPOINT",
        "USE",
        "FORCE",
        "EXECUTE",
        "PREPARE",
        "DEALLOCATE",
        "COMMIT",
        "ROLLBACK",
        "BEGIN",
    ];

    const FORBIDDEN_EXTERNAL_FUNCS: &[&str] = &[
        "READ_CSV",
        "READ_CSV_AUTO",
        "READ_PARQUET",
        "READ_JSON",
        "READ_JSON_AUTO",
        "READ_JSON_OBJECTS",
        "READ_NDJSON",
        "READ_NDJSON_AUTO",
        "READ_NDJSON_OBJECTS",
        "READ_TEXT",
        "READ_BLOB",
        "GLOB",
        "PARQUET_SCAN",
        "PARQUET_METADATA",
        "PARQUET_SCHEMA",
        "PARQUET_FILE_METADATA",
        "PARQUET_KV_METADATA",
        "SNIFF_CSV",
        "DUCKDB_SECRETS",
        "WHICH_SECRET",
        "GETENV",
        "CURRENT_SETTING",
        "DUCKDB_SETTINGS",
        "DUCKDB_EXTENSIONS",
        "DUCKDB_DATABASES",
        "SQLITE_SCAN",
        "SQLITE_ATTACH",
        "POSTGRES_SCAN",
        "POSTGRES_ATTACH",
        "ICEBERG_SCAN",
        "DELTA_SCAN",
        "HTTP_GET",
        "LOAD_AWS_CREDENTIALS",
    ];

    for tok in &tokens {
        let t = tok.as_str();
        if FORBIDDEN_KEYWORDS.contains(&t) {
            return Err(OlapError::InvalidInput(format!(
                "duckdb-engine forbids non-readonly SQL keyword '{t}'"
            )));
        }
        if FORBIDDEN_EXTERNAL_FUNCS.contains(&t) {
            return Err(OlapError::InvalidInput(format!(
                "duckdb-engine forbids external-access function '{t}'"
            )));
        }
    }
    Ok(trimmed)
}

/// Validates a safe ASCII DuckDB table identifier (`[A-Za-z_][A-Za-z0-9_]*`, max 64 chars).
pub fn validate_duckdb_table_name(raw: Option<&str>) -> Result<&str, OlapError> {
    let name = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("input_data");
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 64
        || !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return Err(OlapError::InvalidInput(format!(
            "invalid DuckDB table_name '{name}': must match [A-Za-z_][A-Za-z0-9_]{{0,63}}"
        )));
    }
    Ok(name)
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
        OlapQueryPlan::DuckdbSql {
            sql,
            input_format,
            table_name,
        } => {
            let clean_sql = validate_readonly_select_sql(&sql)?;
            let clean_table = validate_duckdb_table_name(table_name.as_deref())?;
            execute_duckdb_sql_dispatch(
                clean_sql,
                input_bytes,
                input_format.as_deref(),
                clean_table,
            )
        }
    }
}

#[cfg(feature = "duckdb-engine")]
fn execute_duckdb_rollup_dispatch(
    input_bytes: &[u8],
    input_format: Option<&str>,
    plan: &ArrowRollupPlan,
) -> Result<OlapQueryExecution, OlapError> {
    let (schema, batches) = read_arrow_or_parquet_bytes(input_bytes, input_format)?;
    let rollup = arrow_rollup::rollup_batches_duckdb(&schema, &batches, plan)?;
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
    input_bytes: &[u8],
    input_format: Option<&str>,
    table_name: &str,
) -> Result<OlapQueryExecution, OlapError> {
    arrow_rollup::execute_duckdb_readonly_sql_over_bytes(sql, input_bytes, input_format, table_name)
}

#[cfg(not(feature = "duckdb-engine"))]
fn execute_duckdb_sql_dispatch(
    _sql: &str,
    _input_bytes: &[u8],
    _input_format: Option<&str>,
    _table_name: &str,
) -> Result<OlapQueryExecution, OlapError> {
    Err(OlapError::QueryFailed(
        "duckdb-engine feature is not enabled in this build; rebuild aifina-olap with --features duckdb-engine"
            .to_owned(),
    ))
}
