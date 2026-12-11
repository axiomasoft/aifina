//! Hardened WASI 0.2 Component Model sandbox on `Wasmtime =51.0.1` (`p2` ONLY, Material #24).
//!
//! Features:
//! - Dual isolated pooling engines: `HookEngine` (`16 MiB` / `10M` fuel / `15 ms` epoch) vs
//!   `BatchEngine` (`64 MiB` / `200M` fuel / `5 s` epoch)
//! - Shared `1 ms` background epoch ticker + `release_idle_pool_memory()`
//! - Static `wasmparser` pre-validation policy scanner (0 float opcodes, `br_table <= 65_520`,
//!   strictly 1 linear memory, banned WASI imports)
//! - Strict 8-interface synchronous WASI 0.2 `Linker` (0 FS / Sockets / HTTP / CLI)
//! - TOCTOU-safe AOT `.cwasm` cache keyed on `blake3` + Ed25519 `verify_strict` + Linux `memfd_create` seals
//! - `tokio::task::spawn_blocking` executor with `wall_deadline` armed inside the worker thread.

pub mod aot_cache;
pub mod engine;
pub mod error;
pub mod executor;
pub mod killswitch_hook;
pub mod limiter;
pub mod linker;
pub mod local_cwasm_cache;
pub mod policy;

pub use wasmparser;
pub use wasmtime;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use wasmtime::Engine;
use wasmtime::component::Linker;

#[cfg(target_os = "linux")]
pub use aot_cache::load_verified_cwasm_sealed_memfd;
pub use aot_cache::{
    AotCacheKey, AotError, SignedCwasmEnvelope, WASMTIME_PIN_VERSION, load_verified_cwasm_ram,
    precompile_from_verified_wasm,
};
pub use engine::{
    BATCH_EPOCH_DEADLINE_TICKS, BATCH_FUEL_BUDGET, BATCH_MAX_MEMORY_BYTES, DeploymentProfile,
    EPOCH_TICK_MS, HOOK_EPOCH_DEADLINE_TICKS, HOOK_FUEL_BUDGET, HOOK_MAX_MEMORY_BYTES,
    INIT_FUEL_BUDGET, KIB, LOCKED_DETERMINISM_FLAGS, MAX_HOSTCALL_FUEL_BYTES, MAX_RANDOM_BYTES,
    MAX_RESOURCE_HANDLES, MAX_WASM_STACK_BYTES, MIB, OS_WORKER_STACK_BYTES,
    WasmtimeDeterminismFlags, WorkloadClass, build_hardened_engine,
    kernel_release_allows_pagemap_scan, spawn_shared_epoch_ticker,
};
pub use error::{WasmHostError, WasmProblemDetails};
pub use executor::{
    ExecutionProfile, create_sandboxed_store, map_trap_to_rfc9457, run_preinstantiated_blocking,
};
pub use killswitch_hook::{
    POSTING_HOOK_SAVEPOINT, PostingHookAbortDecision, PostingHookAbortGuard,
    hard_revoke_and_bump_epochs,
};
pub use limiter::TrackingLimiter;
pub use linker::{
    ALLOWED_WASI_INTERFACES, DeterministicMonotonicClock, FixedWallClock, HostStoreState,
    PluginRuntimeState, configure_strict_7_interface_linker,
};
pub use local_cwasm_cache::{LOCAL_CWASM_CACHE_MAX_BYTES, LocalCwasmCache};
pub use policy::{
    BANNED_HTTP_CRATE, MAX_BR_TABLE_TARGETS, MAX_HOOK_WASM_BYTES, MAX_JAVY_HOOK_BYTES,
    PolicyViolation, validate_wasm_policy,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-wasm-host";

/// Top-level runtime owning the isolated `HookEngine`, `BatchEngine`, and shared `1 ms` epoch ticker.
pub struct WasmHostRuntime {
    hook_engine: Engine,
    batch_engine: Engine,
    stop_ticker: Arc<AtomicBool>,
    ticker_handle: Option<JoinHandle<()>>,
    profile: DeploymentProfile,
}

impl WasmHostRuntime {
    /// Initializes both isolated pooling `Engine`s and starts the shared `1 ms` epoch ticker.
    pub fn new(
        profile: DeploymentProfile,
        replay_strict_cow_off: bool,
    ) -> Result<Self, WasmHostError> {
        let hook_engine =
            build_hardened_engine(profile, WorkloadClass::MicroHook, replay_strict_cow_off)
                .map_err(|e| WasmHostError::Init(format!("HookEngine init failed: {e}")))?;
        let batch_engine =
            build_hardened_engine(profile, WorkloadClass::BatchPack, replay_strict_cow_off)
                .map_err(|e| WasmHostError::Init(format!("BatchEngine init failed: {e}")))?;

        let stop_ticker = Arc::new(AtomicBool::new(false));
        let ticker_handle =
            spawn_shared_epoch_ticker(&hook_engine, &batch_engine, Arc::clone(&stop_ticker))
                .map_err(|e| WasmHostError::Init(format!("epoch ticker spawn failed: {e}")))?;

        Ok(Self {
            hook_engine,
            batch_engine,
            stop_ticker,
            ticker_handle: Some(ticker_handle),
            profile,
        })
    }

    /// Returns the `HookEngine` (`16 MiB` / `10M` fuel / `15 ms` epoch).
    #[must_use]
    pub const fn hook_engine(&self) -> &Engine {
        &self.hook_engine
    }

    /// Returns the `BatchEngine` (`64 MiB` / `200M` fuel / `5 s` epoch).
    #[must_use]
    pub const fn batch_engine(&self) -> &Engine {
        &self.batch_engine
    }

    /// Returns the `Engine` corresponding to `workload`.
    #[must_use]
    pub const fn engine_for(&self, workload: WorkloadClass) -> &Engine {
        match workload {
            WorkloadClass::MicroHook => &self.hook_engine,
            WorkloadClass::BatchPack => &self.batch_engine,
        }
    }

    /// Returns the active [`DeploymentProfile`].
    #[must_use]
    pub const fn profile(&self) -> DeploymentProfile {
        self.profile
    }

    /// Constructs a strict 8-interface WASI 0.2 `Linker` bound to `workload`'s `Engine`.
    pub fn build_strict_linker(
        &self,
        workload: WorkloadClass,
    ) -> Result<Linker<HostStoreState>, WasmHostError> {
        let mut linker = Linker::<HostStoreState>::new(self.engine_for(workload));
        configure_strict_7_interface_linker(&mut linker)
            .map_err(|e| WasmHostError::Init(format!("strict linker configuration failed: {e}")))?;
        Ok(linker)
    }

    /// Releases idle pooling memory pages back to the OS (`Wasmtime >= 50.0.0`).
    pub fn release_idle_pool_memory(&self) {
        self.hook_engine.release_idle_pool_memory();
        self.batch_engine.release_idle_pool_memory();
    }

    /// Immediately advances Wasmtime epochs on both engines for Barrier-3 `HardRevoked` (`<= 2 ms`).
    pub fn increment_epochs(&self) {
        self.hook_engine.increment_epoch();
        self.batch_engine.increment_epoch();
    }
}

impl Drop for WasmHostRuntime {
    fn drop(&mut self) {
        self.stop_ticker.store(true, Ordering::SeqCst);
        if let Some(handle) = self.ticker_handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests;
