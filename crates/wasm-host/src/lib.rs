//! Thin product facade over [`erp_sdk_wasm_host`] (WASI 0.2 Component Model sandbox on
//! `Wasmtime =51.0.1` with deterministic pooling & local HMAC `.cwasm` cache).

#![forbid(unsafe_code)]

pub mod plugin_bridge;

pub use erp_sdk_wasm_host::{
    ALLOWED_WASI_INTERFACES, AotCacheKey, AotError, BANNED_HTTP_CRATE, BATCH_EPOCH_DEADLINE_TICKS,
    BATCH_FUEL_BUDGET, BATCH_MAX_MEMORY_BYTES, DeploymentProfile, DeterministicMonotonicClock,
    EPOCH_TICK_MS, ExecutionProfile, FixedWallClock, HOOK_EPOCH_DEADLINE_TICKS, HOOK_FUEL_BUDGET,
    HOOK_MAX_MEMORY_BYTES, HostStoreState, INIT_FUEL_BUDGET, KIB, LOCAL_CWASM_CACHE_MAX_BYTES,
    LOCKED_DETERMINISM_FLAGS, LocalCwasmCache, MAX_BR_TABLE_TARGETS, MAX_HOOK_WASM_BYTES,
    MAX_HOSTCALL_FUEL_BYTES, MAX_JAVY_HOOK_BYTES, MAX_RANDOM_BYTES, MAX_RESOURCE_HANDLES,
    MAX_WASM_STACK_BYTES, MIB, OS_WORKER_STACK_BYTES, POSTING_HOOK_SAVEPOINT,
    PluginCapabilityWhitelist, PluginRuntimeState, PolicyViolation, PostingHookAbortDecision,
    PostingHookAbortGuard, SignedCwasmEnvelope, TrackingLimiter, WASMTIME_PIN_VERSION,
    WasmHostError, WasmHostRuntime, WasmProblemDetails, WasmtimeDeterminismFlags, WorkloadClass,
    aot_cache, build_hardened_engine, configure_strict_7_interface_linker, create_sandboxed_store,
    engine, error, executor, hard_revoke_and_bump_epochs, kernel_release_allows_pagemap_scan,
    killswitch_hook, limiter, linker, load_verified_cwasm_ram, local_cwasm_cache,
    map_trap_to_rfc9457, policy, precompile_from_verified_wasm, run_preinstantiated_blocking,
    spawn_shared_epoch_ticker, validate_wasm_policy, wasmparser, wasmtime,
};
pub use plugin_bridge::{
    CANONICAL_AIFINA_PLUGIN_WORLD, EntityReadCallback, RegisterQueryCallback,
    WASM_FUEL_EXHAUSTED_CODE, WASM_MODULE_REVOKED_CODE, WasmPluginInstance,
};

#[cfg(target_os = "linux")]
pub use erp_sdk_wasm_host::load_verified_cwasm_sealed_memfd;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-wasm-host";
/// Single canonical Wave-1 WIT world for synchronous document posting hooks.
pub const CANONICAL_POSTING_HOOK_WORLD: &str = "aifina:docs/doc-posting-hook@1.0.0";
/// RFC 9457 machine code emitted when `wasmparser` rejects `f32`/`f64` opcodes (`422`).
pub const WASM_FLOAT_FORBIDDEN_CODE: &str = "WASM_FLOAT_FORBIDDEN";

/// Maps a static [`PolicyViolation`] into a canonical RFC 9457 [`aifina_core::ProblemDetails`].
#[must_use]
pub fn map_policy_violation_to_problem(v: &PolicyViolation) -> aifina_core::ProblemDetails {
    use PolicyViolation::{FloatOpcodeForbidden, FloatTypeForbidden};
    let code = if matches!(v, FloatOpcodeForbidden { .. } | FloatTypeForbidden { .. }) {
        WASM_FLOAT_FORBIDDEN_CODE
    } else {
        "aifina.wasm.policy_violation"
    };
    aifina_core::ProblemDetails::from_code(code, v.to_string()).with_status(422)
}

/// Validates raw `.wasm`/component bytes under micro-hook 0-float policy (`422 WASM_FLOAT_FORBIDDEN`).
pub fn validate_posting_hook_module(bytes: &[u8]) -> Result<(), aifina_core::ProblemDetails> {
    validate_wasm_policy(bytes, MAX_HOOK_WASM_BYTES, true)
        .map_err(|e| map_policy_violation_to_problem(&e))
}

#[cfg(test)]
mod float_guard_tests {
    use super::*;
    #[test]
    fn wasmparser_rejects_f32_and_f64_opcodes_with_422_float_forbidden()
    -> Result<(), Box<dyn std::error::Error>> {
        for (a, b) in [(0x41_u8, 0xbe_u8), (0x42_u8, 0xbf_u8)] {
            let mut w = *b"\0asm\x01\0\0\0\x01\x04\x01`\0\0\x03\x02\x01\0\x0a\x08\x01\x06\0\0\x01\0\x1a\x0b";
            (w[23], w[25]) = (a, b);
            let e = validate_posting_hook_module(&w).err().ok_or("float")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (422, WASM_FLOAT_FORBIDDEN_CODE)
            );
        }
        Ok(())
    }
}
