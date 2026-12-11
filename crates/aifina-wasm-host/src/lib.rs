//! Thin product facade over [`axioma_wasm_host`] (WASI 0.2 Component Model sandbox on
//! `Wasmtime =51.0.1` with deterministic pooling & local HMAC `.cwasm` cache).

#![forbid(unsafe_code)]

pub use axioma_wasm_host::{
    ALLOWED_WASI_INTERFACES, AotCacheKey, AotError, BANNED_HTTP_CRATE, BATCH_EPOCH_DEADLINE_TICKS,
    BATCH_FUEL_BUDGET, BATCH_MAX_MEMORY_BYTES, DeploymentProfile, DeterministicMonotonicClock,
    EPOCH_TICK_MS, ExecutionProfile, FixedWallClock, HOOK_EPOCH_DEADLINE_TICKS, HOOK_FUEL_BUDGET,
    HOOK_MAX_MEMORY_BYTES, HostStoreState, INIT_FUEL_BUDGET, KIB, LOCAL_CWASM_CACHE_MAX_BYTES,
    LOCKED_DETERMINISM_FLAGS, LocalCwasmCache, MAX_BR_TABLE_TARGETS, MAX_HOOK_WASM_BYTES,
    MAX_HOSTCALL_FUEL_BYTES, MAX_JAVY_HOOK_BYTES, MAX_RANDOM_BYTES, MAX_RESOURCE_HANDLES,
    MAX_WASM_STACK_BYTES, MIB, OS_WORKER_STACK_BYTES, POSTING_HOOK_SAVEPOINT, PluginRuntimeState,
    PolicyViolation, PostingHookAbortDecision, PostingHookAbortGuard, SignedCwasmEnvelope,
    TrackingLimiter, WASMTIME_PIN_VERSION, WasmHostError, WasmHostRuntime, WasmProblemDetails,
    WasmtimeDeterminismFlags, WorkloadClass, aot_cache, build_hardened_engine,
    configure_strict_7_interface_linker, create_sandboxed_store, engine, error, executor,
    hard_revoke_and_bump_epochs, kernel_release_allows_pagemap_scan, killswitch_hook, limiter,
    linker, load_verified_cwasm_ram, local_cwasm_cache, map_trap_to_rfc9457, policy,
    precompile_from_verified_wasm, run_preinstantiated_blocking, spawn_shared_epoch_ticker,
    validate_wasm_policy, wasmparser, wasmtime,
};

#[cfg(target_os = "linux")]
pub use axioma_wasm_host::load_verified_cwasm_sealed_memfd;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-wasm-host";
