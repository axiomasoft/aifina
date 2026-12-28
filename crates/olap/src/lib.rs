//! Thin product facade over [`erp_sdk_olap`] (Vectorized Arrow IPC & Parquet ZSTD rollup kernel).

#![forbid(unsafe_code)]

pub use erp_sdk_olap::{
    AXIOMA_RS_ERR_INVALID_JCS_INPUT as AIFINA_RS_ERR_INVALID_JCS_INPUT,
    AXIOMA_RS_ERR_OLAP_QUERY_FAILED as AIFINA_RS_ERR_OLAP_QUERY_FAILED,
    AXIOMA_RS_OK as AIFINA_RS_OK, ArrowRollupOutput, ArrowRollupPlan, InputLimits,
    MAX_DECIMAL128_38, MAX_INPUT_DECODED_BYTES, MAX_INPUT_ROWS, MONETARY_DECIMAL_PRECISION,
    MONETARY_DECIMAL_SCALE, OlapError, OlapQueryExecution, OlapQueryPlan, RollupGroupRow,
    arrow_rollup, execute_olap_query, format_decimal128_exact, read_arrow_ipc_stream,
    read_arrow_or_parquet_bytes, read_parquet_bytes, read_parquet_bytes_with_limits,
    read_parquet_file, rollup_arrow_ipc_stream, rollup_batches,
    validate_decimal128_precision_bound, validate_schema_no_floats, write_arrow_ipc_stream,
    write_parquet_zstd_bytes,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-olap";
