//! Deterministic WASI 0.2 Component Model and Core WebAssembly hook sandbox (`aifina-wasm-host`).
//!
//! Enforces `ADR-058` and `ADR-070`:
//! - `#![forbid(unsafe_code)]`
//! - Zero WASI filesystem, sockets, clocks, or random imports.
//! - Hard ceilings: `fuel <= 10_000_000` (`status 51`), cumulative `RAM <= 16 MiB` (`status 53`),
//!   `epoch <= 15 ms` (`status 52`, mapped to `INFRA_RETRYABLE` `503` in Dart).

#![forbid(unsafe_code)]

pub mod sandbox;

use std::sync::OnceLock;

use thiserror::Error;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-wasm-host";

/// FFI-aligned success status (`AIFINA_RS_OK`).
pub const AIFINA_RS_OK: i32 = 0;
/// Invalid RFC 8785 JCS input (`AIFINA_RS_ERR_INVALID_JCS_INPUT`).
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// Invalid WASM module or forbidden host/WASI import (`AIFINA_RS_ERR_WASM_INVALID_MODULE`).
pub const AIFINA_RS_ERR_WASM_INVALID_MODULE: i32 = 50;
/// Deterministic instruction fuel ceiling exceeded (`AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED`).
pub const AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED: i32 = 51;
/// Wall-clock epoch deadline or external `KillSwitch` triggered (`AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT`).
pub const AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT: i32 = 52;
/// Linear memory `<= 16 MiB` ceiling exceeded (`AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED`).
pub const AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED: i32 = 53;
/// Unhandled guest WebAssembly trap (`AIFINA_RS_ERR_WASM_TRAP`).
pub const AIFINA_RS_ERR_WASM_TRAP: i32 = 54;

/// Canonical error type for `aifina-wasm-host`.
#[derive(Debug, Error)]
pub enum WasmHostError {
    /// Invalid JSON/JCS input payload.
    #[error("invalid JCS input: {0}")]
    InvalidInput(String),

    /// Invalid WASM binary, missing export, wrong WIT signature, or forbidden WASI/host import.
    #[error("invalid or forbidden WASM module: {0}")]
    InvalidModule(String),

    /// Deterministic fuel cap (`<= 10_000_000`) exhausted.
    #[error("WASM instruction fuel exhausted (limit={max_fuel})")]
    FuelExhausted {
        /// Enforced fuel ceiling.
        max_fuel: u64,
    },

    /// Wall-clock epoch timeout (`<= 15 ms`) or external `KillSwitch` (`INFRA_RETRYABLE`).
    #[error(
        "WASM epoch timeout after <= {timeout_ms} ms (kill_switch={killed_by_switch}): {detail}"
    )]
    EpochTimeout {
        /// Enforced timeout ceiling in milliseconds.
        timeout_ms: u32,
        /// True when triggered externally via `KillSwitch`.
        killed_by_switch: bool,
        /// Diagnostic detail.
        detail: String,
    },

    /// Cumulative linear memory exceeded `<= 16 MiB` ceiling.
    #[error("WASM memory limit exceeded: {0}")]
    MemoryLimitExceeded(String),

    /// Guest trap during execution or `post_return` (rolls back enclosing command atomically).
    #[error("WASM trap: {0}")]
    Trap(String),
}

impl WasmHostError {
    /// Maps this error to its deterministic C11 FFI status code (`aifina_rs_ffi.h`).
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        match self {
            Self::InvalidInput(_) => AIFINA_RS_ERR_INVALID_JCS_INPUT,
            Self::InvalidModule(_) => AIFINA_RS_ERR_WASM_INVALID_MODULE,
            Self::FuelExhausted { .. } => AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED,
            Self::EpochTimeout { .. } => AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT,
            Self::MemoryLimitExceeded(_) => AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED,
            Self::Trap(_) => AIFINA_RS_ERR_WASM_TRAP,
        }
    }

    /// Returns `"INFRA_RETRYABLE"` for epoch wall-clock timeouts (`OPUS-Z5-07`), otherwise `None`.
    #[must_use]
    pub const fn timeout_outcome(&self) -> Option<&'static str> {
        match self {
            Self::EpochTimeout { .. } => Some("INFRA_RETRYABLE"),
            _ => None,
        }
    }
}

pub use sandbox::{
    HOOKS_WIT_CONTRACT, HookContext, HookRejection, HookVerdict, KillSwitch, LedgerLegProposal,
    MAX_FUEL_CEILING, MAX_MEMORY_BYTES_CEILING, MAX_MEMORY_MIB_CEILING, MAX_TIMEOUT_MS_CEILING,
    WasmHookExecutionResult, WasmHookSandbox, WasmSandboxLimits,
};

static GLOBAL_KILL_SWITCH: OnceLock<KillSwitch> = OnceLock::new();
static SHARED_SANDBOX: OnceLock<Result<WasmHookSandbox, String>> = OnceLock::new();

/// Returns the process-wide atomic `KillSwitch` (`ADR-070`) wired into `run_wasm_hook`
/// (and therefore into both `aifina-ffi` and `aifina-sidecar` default hook execution paths).
#[must_use]
pub fn global_kill_switch() -> &'static KillSwitch {
    GLOBAL_KILL_SWITCH.get_or_init(KillSwitch::new)
}

/// Returns the shared reusable `WasmHookSandbox` engine with per-store epoch isolation.
pub fn shared_sandbox() -> Result<&'static WasmHookSandbox, WasmHostError> {
    let res = SHARED_SANDBOX.get_or_init(|| WasmHookSandbox::new().map_err(|err| err.to_string()));
    match res {
        Ok(sb) => Ok(sb),
        Err(msg) => Err(WasmHostError::InvalidModule(msg.clone())),
    }
}

/// Top-level convenience entrypoint matching C11 `aifina_rs_run_wasm_hook`, wired to the
/// process-wide `KillSwitch` (`ADR-070`) and shared per-store-isolated `WasmHookSandbox`.
pub fn run_wasm_hook(
    wasm_bytes: &[u8],
    entrypoint_name: &str,
    input_jcs: &[u8],
    max_fuel: u64,
    max_memory_mib: u32,
    timeout_ms: u32,
) -> Result<WasmHookExecutionResult, WasmHostError> {
    run_wasm_hook_with_kill_switch(
        wasm_bytes,
        entrypoint_name,
        input_jcs,
        max_fuel,
        max_memory_mib,
        timeout_ms,
        Some(global_kill_switch()),
    )
}

/// Executes a WASM hook on the shared sandbox with an explicit external `KillSwitch` (`ADR-070`)
/// (in addition to observing `global_kill_switch()`).
pub fn run_wasm_hook_with_kill_switch(
    wasm_bytes: &[u8],
    entrypoint_name: &str,
    input_jcs: &[u8],
    max_fuel: u64,
    max_memory_mib: u32,
    timeout_ms: u32,
    kill_switch: Option<&KillSwitch>,
) -> Result<WasmHookExecutionResult, WasmHostError> {
    let sandbox = shared_sandbox()?;
    let limits = WasmSandboxLimits::clamped(max_fuel, max_memory_mib, timeout_ms);
    sandbox.run_hook_with_kill_switch(wasm_bytes, entrypoint_name, input_jcs, limits, kill_switch)
}
