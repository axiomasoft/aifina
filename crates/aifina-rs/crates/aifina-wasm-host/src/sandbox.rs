//! Deterministic WASI 0.2 Component Model and Core WebAssembly hook sandbox (`ADR-058`, `ADR-070`).
//!
//! Security & Determinism Invariants:
//! - `#![forbid(unsafe_code)]`
//! - Zero WASI filesystem, sockets, clocks, or random imports (`0` host imports allowed).
//! - Deterministic instruction metering: `consume_fuel(true)` capped at `<= 10_000_000`.
//! - Hard linear memory cap via custom `ResourceLimiter`: `<= 16 MiB` (`16_777_216` bytes, status `53`).
//! - Wall-clock epoch watchdog (`epoch_interruption(true)`): `<= 15 ms` (status `52`, `INFRA_RETRYABLE`).
//! - External atomic `KillSwitch` (`ADR-070`) for immediate epoch interruption across threads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wasmtime::component::{Component, Linker as ComponentLinker, Val};
use wasmtime::{Config, Engine, Linker, Module, ResourceLimiter, Store, Trap};

use crate::{
    AIFINA_RS_ERR_INVALID_JCS_INPUT, AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT,
    AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED, AIFINA_RS_ERR_WASM_INVALID_MODULE,
    AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED, AIFINA_RS_ERR_WASM_TRAP, WasmHostError,
};

/// Canonical hard ceiling on instruction fuel per hook call (`10 000 000`).
pub const MAX_FUEL_CEILING: u64 = 10_000_000;
/// Canonical hard ceiling on linear memory in MiB (`16 MiB` = `256` WASM pages).
pub const MAX_MEMORY_MIB_CEILING: u32 = 16;
/// Canonical hard ceiling on linear memory in bytes (`16_777_216` bytes).
pub const MAX_MEMORY_BYTES_CEILING: usize = 16 * 1024 * 1024;
/// Canonical hard ceiling on wall-clock execution time in milliseconds (`15 ms`).
pub const MAX_TIMEOUT_MS_CEILING: u32 = 15;
/// Canonical table element ceiling to prevent table allocation DoS.
const MAX_TABLE_ELEMENTS: usize = 10_000;

/// Canonical WIT contract embedded at compile time (`axioma:hooks@2.0.0`).
pub const HOOKS_WIT_CONTRACT: &str = include_str!("../wit/hooks.wit");

/// External atomic kill switch (`ADR-070`) capable of interrupting an active WASM execution
/// immediately via `Engine::increment_epoch()`.
#[derive(Debug, Clone)]
pub struct KillSwitch {
    inner: Arc<KillSwitchInner>,
}

#[derive(Debug)]
struct KillSwitchInner {
    triggered: AtomicBool,
    signal: Mutex<bool>,
    condvar: Condvar,
}

impl Default for KillSwitch {
    fn default() -> Self {
        Self::new()
    }
}

impl KillSwitch {
    /// Creates an unarmed `KillSwitch`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(KillSwitchInner {
                triggered: AtomicBool::new(false),
                signal: Mutex::new(false),
                condvar: Condvar::new(),
            }),
        }
    }

    /// Triggers the kill switch, immediately waking any waiting epoch watchdog thread.
    pub fn trigger(&self) {
        self.inner.triggered.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.inner.signal.lock() {
            *guard = true;
            self.inner.condvar.notify_all();
        }
    }

    /// Returns `true` if `trigger()` has been called.
    #[must_use]
    pub fn is_triggered(&self) -> bool {
        self.inner.triggered.load(Ordering::SeqCst)
    }

    fn wait_timeout(&self, duration: Duration) -> bool {
        if self.is_triggered() {
            return true;
        }
        let Ok(guard) = self.inner.signal.lock() else {
            return self.is_triggered();
        };
        if *guard {
            return true;
        }
        let Ok((guard, _)) = self.inner.condvar.wait_timeout(guard, duration) else {
            return self.is_triggered();
        };
        *guard || self.is_triggered()
    }
}

/// Hard resource quotas enforced on every `aifina-wasm-host` invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmSandboxLimits {
    /// Instruction fuel limit (clamped to `1..=10_000_000`).
    pub max_fuel: u64,
    /// Linear memory limit in MiB (clamped to `1..=16`).
    pub max_memory_mib: u32,
    /// Wall-clock epoch timeout in milliseconds (clamped to `1..=15`).
    pub timeout_ms: u32,
}

impl Default for WasmSandboxLimits {
    fn default() -> Self {
        Self {
            max_fuel: MAX_FUEL_CEILING,
            max_memory_mib: MAX_MEMORY_MIB_CEILING,
            timeout_ms: MAX_TIMEOUT_MS_CEILING,
        }
    }
}

impl WasmSandboxLimits {
    /// Constructs clamped limits guaranteed never to exceed canonical security ceilings.
    #[must_use]
    pub fn clamped(max_fuel: u64, max_memory_mib: u32, timeout_ms: u32) -> Self {
        let fuel = if max_fuel == 0 {
            MAX_FUEL_CEILING
        } else {
            max_fuel.min(MAX_FUEL_CEILING)
        };
        let mem = if max_memory_mib == 0 {
            MAX_MEMORY_MIB_CEILING
        } else {
            max_memory_mib.min(MAX_MEMORY_MIB_CEILING)
        };
        let timeout = if timeout_ms == 0 {
            MAX_TIMEOUT_MS_CEILING
        } else {
            timeout_ms.min(MAX_TIMEOUT_MS_CEILING)
        };
        Self {
            max_fuel: fuel,
            max_memory_mib: mem,
            timeout_ms: timeout,
        }
    }

    /// Maximum linear memory in bytes (`<= 16_777_216`).
    #[must_use]
    pub const fn max_memory_bytes(self) -> usize {
        let clamped_mib =
            if self.max_memory_mib == 0 || self.max_memory_mib > MAX_MEMORY_MIB_CEILING {
                MAX_MEMORY_MIB_CEILING
            } else {
                self.max_memory_mib
            };
        (clamped_mib as usize) * 1024 * 1024
    }
}

/// WIT `axioma:hooks@2.0.0/types.hook-context` input structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookContext {
    /// Tenant ULID.
    pub org_ulid: String,
    /// Document ULID.
    pub doc_ulid: String,
    /// Economic date (`YYYY-MM-DD`).
    pub economic_date: String,
    /// Accounting book code (e.g. `"RSBU"`).
    pub book_code: String,
    /// Canonical JCS JSON document payload bytes.
    #[serde(default)]
    pub doc_jcs: Vec<u8>,
    /// Read-only prefetched slices JCS bytes.
    #[serde(default)]
    pub prefetched_slices_jcs: Vec<u8>,
}

/// WIT `axioma:hooks@2.0.0/types.ledger-leg-proposal` structure (`s64` minor kopecks, zero float).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerLegProposal {
    /// Debit account code.
    pub debit_account: String,
    /// Credit account code.
    pub credit_account: String,
    /// Exact signed integer minor units (`i64` kopecks).
    pub amount_minor: i64,
    /// ISO 4217 currency code (e.g. `"RUB"`).
    pub currency: String,
    /// Canonical JCS dimensions string.
    pub dimensions_jcs: String,
}

/// WIT `axioma:hooks@2.0.0/types.hook-verdict` output structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookVerdict {
    /// Proposed balanced ledger legs.
    pub legs: Vec<LedgerLegProposal>,
    /// Proposed register deltas in canonical JCS bytes.
    pub register_deltas_jcs: Vec<u8>,
    /// Non-fatal warnings.
    pub warnings: Vec<String>,
}

/// WIT `axioma:hooks@2.0.0/types.hook-rejection` domain rejection structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookRejection {
    /// Machine-readable rejection code.
    pub code: String,
    /// Optional field path.
    pub field: Option<String>,
    /// Human-readable rejection reason.
    pub message: String,
}

/// Successful deterministic execution output from `aifina-wasm-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmHookExecutionResult {
    /// Canonical RFC 8785 JCS JSON string returned by the hook.
    pub result_jcs: String,
    /// Exact deterministic fuel instructions consumed (`<= 10_000_000`).
    pub fuel_consumed: u64,
    /// Wall-clock execution duration in microseconds (telemetry only).
    pub elapsed_micros: u64,
    /// Peak linear memory bytes allocated by the module (`<= 16 MiB`).
    pub peak_memory_bytes: usize,
    /// `"component"` (WASI 0.2 Component Model) or `"core"` (pure Core WASM).
    pub module_kind: String,
}

/// Custom `wasmtime::ResourceLimiter` strictly enforcing the `<= 16 MiB` linear memory cap.
#[derive(Debug)]
struct WasmMemoryLimiter {
    max_memory_bytes: usize,
    memory_exceeded: bool,
    peak_memory_bytes: usize,
}

impl WasmMemoryLimiter {
    const fn new(max_memory_bytes: usize) -> Self {
        Self {
            max_memory_bytes,
            memory_exceeded: false,
            peak_memory_bytes: 0,
        }
    }
}

impl ResourceLimiter for WasmMemoryLimiter {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.max_memory_bytes {
            self.memory_exceeded = true;
            return Err(wasmtime::Error::msg(format!(
                "linear memory request {desired} bytes exceeds hard cap {} bytes",
                self.max_memory_bytes
            )));
        }
        if desired > self.peak_memory_bytes {
            self.peak_memory_bytes = desired;
        }
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > MAX_TABLE_ELEMENTS {
            return Err(wasmtime::Error::msg(format!(
                "table growth {desired} exceeds cap {MAX_TABLE_ELEMENTS}"
            )));
        }
        Ok(true)
    }
}

struct StoreState {
    limiter: WasmMemoryLimiter,
}

/// Reusable deterministic Wasmtime 29.0 sandbox engine configured with fuel metering,
/// epoch interruption, and WASI 0.2 Component Model support (zero host WASI imports).
pub struct WasmHookSandbox {
    engine: Engine,
}

impl WasmHookSandbox {
    /// Builds a hardened Wasmtime `Engine` (`consume_fuel`, `epoch_interruption`, `wasm_component_model`).
    pub fn new() -> Result<Self, WasmHostError> {
        let mut config = Config::new();
        config.consume_fuel(true);
        config.epoch_interruption(true);
        config.wasm_component_model(true);
        let engine = Engine::new(&config)
            .map_err(|err| WasmHostError::InvalidModule(format!("engine init failed: {err}")))?;
        Ok(Self { engine })
    }

    /// Executes a WASM hook (either WASI 0.2 Component Model or Core WASM binary) under hard
    /// fuel, linear memory, and wall-clock epoch ceilings.
    pub fn run_hook(
        &self,
        wasm_bytes: &[u8],
        entrypoint_name: &str,
        input_jcs: &[u8],
        limits: WasmSandboxLimits,
    ) -> Result<WasmHookExecutionResult, WasmHostError> {
        self.run_hook_with_kill_switch(wasm_bytes, entrypoint_name, input_jcs, limits, None)
    }

    /// Executes a WASM hook with an optional external atomic `KillSwitch` (`ADR-070`).
    pub fn run_hook_with_kill_switch(
        &self,
        wasm_bytes: &[u8],
        entrypoint_name: &str,
        input_jcs: &[u8],
        limits: WasmSandboxLimits,
        kill_switch: Option<&KillSwitch>,
    ) -> Result<WasmHookExecutionResult, WasmHostError> {
        let limits =
            WasmSandboxLimits::clamped(limits.max_fuel, limits.max_memory_mib, limits.timeout_ms);

        if entrypoint_name.trim().is_empty() {
            return Err(WasmHostError::InvalidModule(
                "entrypoint_name must be non-empty".to_owned(),
            ));
        }

        // Validate input JCS if non-empty.
        if !input_jcs.is_empty() {
            let _: serde_json::Value = serde_json::from_slice(input_jcs).map_err(|err| {
                WasmHostError::InvalidInput(format!("invalid input_jcs JSON: {err}"))
            })?;
        }

        // Check WASM binary header: `\0asm` + version (`\x0d\x00\x01\x00` for component, `\x01\x00\x00\x00` for core).
        if wasm_bytes.len() < 8 || &wasm_bytes[0..4] != b"\0asm" {
            return Err(WasmHostError::InvalidModule(
                "wasm payload missing \\0asm binary magic header".to_owned(),
            ));
        }

        if let Some(ks) = kill_switch
            && ks.is_triggered()
        {
            return Err(WasmHostError::EpochTimeout {
                timeout_ms: limits.timeout_ms,
                killed_by_switch: true,
                detail: "execution cancelled by KillSwitch prior to start".to_owned(),
            });
        }

        let is_component = wasm_bytes[4..8] == [0x0d, 0x00, 0x01, 0x00];
        if is_component {
            self.run_component_hook(wasm_bytes, entrypoint_name, input_jcs, limits, kill_switch)
        } else {
            self.run_core_hook(wasm_bytes, entrypoint_name, input_jcs, limits, kill_switch)
        }
    }

    fn run_component_hook(
        &self,
        wasm_bytes: &[u8],
        entrypoint_name: &str,
        input_jcs: &[u8],
        limits: WasmSandboxLimits,
        kill_switch: Option<&KillSwitch>,
    ) -> Result<WasmHookExecutionResult, WasmHostError> {
        let component = Component::from_binary(&self.engine, wasm_bytes).map_err(|err| {
            WasmHostError::InvalidModule(format!("invalid WASI 0.2 component binary: {err}"))
        })?;

        // Enforce ZERO WASI filesystem, sockets, clocks, random, or any host imports.
        let comp_ty = component.component_type();
        if let Some((import_name, _)) = comp_ty.imports(&self.engine).next() {
            return Err(WasmHostError::InvalidModule(format!(
                "forbidden component import '{import_name}': sandbox provides 0 host/WASI imports"
            )));
        }

        let mut store = self.new_bounded_store(limits)?;
        let watchdog = EpochWatchdog::start(
            self.engine.clone(),
            Duration::from_millis(u64::from(limits.timeout_ms)),
            kill_switch.cloned(),
        );
        let started = Instant::now();

        let linker = ComponentLinker::<StoreState>::new(&self.engine);
        let instance = linker
            .instantiate(&mut store, &component)
            .map_err(|err| classify_execution_error(&store, err, limits, kill_switch))?;

        let func = instance
            .get_func(&mut store, entrypoint_name)
            .ok_or_else(|| {
                WasmHostError::InvalidModule(format!(
                    "component does not export function '{entrypoint_name}'"
                ))
            })?;

        let ctx: HookContext = if input_jcs.is_empty() {
            HookContext {
                org_ulid: String::new(),
                doc_ulid: String::new(),
                economic_date: String::new(),
                book_code: String::new(),
                doc_jcs: Vec::new(),
                prefetched_slices_jcs: Vec::new(),
            }
        } else {
            serde_json::from_slice(input_jcs).map_err(|err| {
                WasmHostError::InvalidInput(format!("invalid HookContext JCS for component: {err}"))
            })?
        };

        let ctx_val = Val::Record(vec![
            ("org-ulid".to_owned(), Val::String(ctx.org_ulid)),
            ("doc-ulid".to_owned(), Val::String(ctx.doc_ulid)),
            ("economic-date".to_owned(), Val::String(ctx.economic_date)),
            ("book-code".to_owned(), Val::String(ctx.book_code)),
            (
                "doc-jcs".to_owned(),
                Val::List(ctx.doc_jcs.into_iter().map(Val::U8).collect()),
            ),
            (
                "prefetched-slices-jcs".to_owned(),
                Val::List(ctx.prefetched_slices_jcs.into_iter().map(Val::U8).collect()),
            ),
        ]);

        let mut results = vec![Val::Bool(false); func.results(&store).len()];
        let call_res = func.call(&mut store, &[ctx_val], &mut results);
        watchdog.stop();

        if let Err(err) = call_res {
            return Err(classify_execution_error(&store, err, limits, kill_switch));
        }
        let _ = func.post_return(&mut store);

        let elapsed_micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let remaining_fuel = store.get_fuel().unwrap_or(0);
        let fuel_consumed = limits.max_fuel.saturating_sub(remaining_fuel);
        let peak_memory_bytes = store.data().limiter.peak_memory_bytes;

        let result_json = component_results_to_json(&results)?;
        let result_jcs = serde_jcs::to_string(&result_json).map_err(|err| {
            WasmHostError::Trap(format!("failed to canonicalize component output: {err}"))
        })?;

        Ok(WasmHookExecutionResult {
            result_jcs,
            fuel_consumed,
            elapsed_micros,
            peak_memory_bytes,
            module_kind: "component".to_owned(),
        })
    }

    fn run_core_hook(
        &self,
        wasm_bytes: &[u8],
        entrypoint_name: &str,
        input_jcs: &[u8],
        limits: WasmSandboxLimits,
        kill_switch: Option<&KillSwitch>,
    ) -> Result<WasmHookExecutionResult, WasmHostError> {
        let module = Module::from_binary(&self.engine, wasm_bytes).map_err(|err| {
            WasmHostError::InvalidModule(format!("invalid core WASM module: {err}"))
        })?;

        // Physically forbid ALL host/WASI imports (filesystem, sockets, clocks, random, etc.).
        if let Some(import) = module.imports().next() {
            return Err(WasmHostError::InvalidModule(format!(
                "forbidden WASM import '{}::{}': sandbox provides 0 host/WASI imports",
                import.module(),
                import.name()
            )));
        }

        let mut store = self.new_bounded_store(limits)?;
        let watchdog = EpochWatchdog::start(
            self.engine.clone(),
            Duration::from_millis(u64::from(limits.timeout_ms)),
            kill_switch.cloned(),
        );
        let started = Instant::now();

        let linker = Linker::<StoreState>::new(&self.engine);
        let instance = match linker.instantiate(&mut store, &module) {
            Ok(inst) => inst,
            Err(err) => {
                watchdog.stop();
                return Err(classify_execution_error(&store, err, limits, kill_switch));
            }
        };

        let func = match instance.get_func(&mut store, entrypoint_name) {
            Some(f) => f,
            None => {
                watchdog.stop();
                return Err(WasmHostError::InvalidModule(format!(
                    "WASM module does not export function '{entrypoint_name}'"
                )));
            }
        };

        let func_ty = func.ty(&store);
        let params: Vec<_> = func_ty.params().collect();
        let results: Vec<_> = func_ty.results().collect();

        let outcome_value: Result<serde_json::Value, WasmHostError> = match (
            params.as_slice(),
            results.as_slice(),
        ) {
            // Standard pure JCS ABI: (ptr: i32, len: i32) -> packed u64 ((out_ptr << 32) | out_len)
            ([wasmtime::ValType::I32, wasmtime::ValType::I32], [wasmtime::ValType::I64]) => {
                let Some(memory) = instance.get_memory(&mut store, "memory") else {
                    watchdog.stop();
                    return Err(WasmHostError::InvalidModule(
                        "hook with (i32, i32) -> i64 ABI must export linear 'memory'".to_owned(),
                    ));
                };
                let in_len = i32::try_from(input_jcs.len()).map_err(|_| {
                    WasmHostError::InvalidInput("input_jcs exceeds i32 length".to_owned())
                })?;
                let in_ptr =
                    if let Ok(alloc) = instance.get_typed_func::<i32, i32>(&mut store, "alloc") {
                        alloc.call(&mut store, in_len).map_err(|err| {
                            classify_execution_error(&store, err, limits, kill_switch)
                        })?
                    } else {
                        0i32
                    };
                let in_offset = usize::try_from(in_ptr).map_err(|_| {
                    WasmHostError::Trap("guest alloc returned negative pointer".to_owned())
                })?;
                if memory.write(&mut store, in_offset, input_jcs).is_err() {
                    watchdog.stop();
                    return Err(WasmHostError::MemoryLimitExceeded(
                        "input_jcs write out of guest linear memory bounds".to_owned(),
                    ));
                }

                let typed = instance
                    .get_typed_func::<(i32, i32), i64>(&mut store, entrypoint_name)
                    .map_err(|err| WasmHostError::InvalidModule(err.to_string()))?;
                let packed = typed
                    .call(&mut store, (in_ptr, in_len))
                    .map_err(|err| classify_execution_error(&store, err, limits, kill_switch))?;

                let packed_u64 = packed.cast_unsigned();
                let out_ptr = usize::try_from(packed_u64 >> 32).unwrap_or(usize::MAX);
                let out_len = usize::try_from(packed_u64 & 0xFFFF_FFFF).unwrap_or(usize::MAX);
                if out_len > limits.max_memory_bytes() {
                    return Err(WasmHostError::MemoryLimitExceeded(format!(
                        "hook output slice {out_len} bytes exceeds memory limit"
                    )));
                }
                let mut out_bytes = vec![0u8; out_len];
                memory
                    .read(&store, out_ptr, &mut out_bytes)
                    .map_err(|err| {
                        WasmHostError::Trap(format!("invalid guest output ptr: {err}"))
                    })?;
                let parsed: serde_json::Value =
                    serde_json::from_slice(&out_bytes).map_err(|err| {
                        WasmHostError::Trap(format!("guest returned non-JSON bytes: {err}"))
                    })?;
                Ok(parsed)
            }
            // Pure integer verdict ABI: () -> i32
            ([], [wasmtime::ValType::I32]) => {
                let typed = instance
                    .get_typed_func::<(), i32>(&mut store, entrypoint_name)
                    .map_err(|err| WasmHostError::InvalidModule(err.to_string()))?;
                let rc = typed
                    .call(&mut store, ())
                    .map_err(|err| classify_execution_error(&store, err, limits, kill_switch))?;
                Ok(serde_json::json!({
                    "entrypoint": entrypoint_name,
                    "return_code": rc,
                    "status": "ok"
                }))
            }
            // Parameterized integer ABI: (i32) -> i32
            ([wasmtime::ValType::I32], [wasmtime::ValType::I32]) => {
                let typed = instance
                    .get_typed_func::<i32, i32>(&mut store, entrypoint_name)
                    .map_err(|err| WasmHostError::InvalidModule(err.to_string()))?;
                let arg = i32::try_from(input_jcs.len()).unwrap_or(i32::MAX);
                let rc = typed
                    .call(&mut store, arg)
                    .map_err(|err| classify_execution_error(&store, err, limits, kill_switch))?;
                Ok(serde_json::json!({
                    "entrypoint": entrypoint_name,
                    "input_len": arg,
                    "return_code": rc,
                    "status": "ok"
                }))
            }
            // Void ABI: () -> ()
            ([], []) => {
                let typed = instance
                    .get_typed_func::<(), ()>(&mut store, entrypoint_name)
                    .map_err(|err| WasmHostError::InvalidModule(err.to_string()))?;
                typed
                    .call(&mut store, ())
                    .map_err(|err| classify_execution_error(&store, err, limits, kill_switch))?;
                Ok(serde_json::json!({
                    "entrypoint": entrypoint_name,
                    "status": "ok"
                }))
            }
            _ => Err(WasmHostError::InvalidModule(format!(
                "unsupported core WASM signature for '{entrypoint_name}': ({params:?}) -> ({results:?})"
            ))),
        };

        watchdog.stop();
        let value = outcome_value?;

        let elapsed_micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let remaining_fuel = store.get_fuel().unwrap_or(0);
        let fuel_consumed = limits.max_fuel.saturating_sub(remaining_fuel);
        let peak_memory_bytes = store.data().limiter.peak_memory_bytes;

        let result_jcs = serde_jcs::to_string(&value).map_err(|err| {
            WasmHostError::Trap(format!("failed to canonicalize hook result to JCS: {err}"))
        })?;

        Ok(WasmHookExecutionResult {
            result_jcs,
            fuel_consumed,
            elapsed_micros,
            peak_memory_bytes,
            module_kind: "core".to_owned(),
        })
    }

    fn new_bounded_store(
        &self,
        limits: WasmSandboxLimits,
    ) -> Result<Store<StoreState>, WasmHostError> {
        let mut store = Store::new(
            &self.engine,
            StoreState {
                limiter: WasmMemoryLimiter::new(limits.max_memory_bytes()),
            },
        );
        store.limiter(|state| &mut state.limiter);
        store
            .set_fuel(limits.max_fuel)
            .map_err(|err| WasmHostError::InvalidModule(format!("set_fuel failed: {err}")))?;
        store.set_epoch_deadline(1);
        store.epoch_deadline_trap();
        Ok(store)
    }
}

/// Scoped wall-clock + `KillSwitch` epoch watchdog thread.
struct EpochWatchdog {
    cancel: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
}

impl EpochWatchdog {
    fn start(engine: Engine, timeout: Duration, kill_switch: Option<KillSwitch>) -> Self {
        let cancel = Arc::new((Mutex::new(false), Condvar::new()));
        let cancel_bg = Arc::clone(&cancel);

        let handle = thread::spawn(move || {
            let deadline = Instant::now() + timeout;
            loop {
                if let Ok(guard) = cancel_bg.0.lock()
                    && *guard
                {
                    return;
                }
                if let Some(ref ks) = kill_switch
                    && ks.is_triggered()
                {
                    engine.increment_epoch();
                    return;
                }
                let now = Instant::now();
                if now >= deadline {
                    engine.increment_epoch();
                    return;
                }
                let remaining = deadline.saturating_duration_since(now);
                let slice = remaining.min(Duration::from_millis(1));
                if let Some(ref ks) = kill_switch {
                    if ks.wait_timeout(slice) {
                        engine.increment_epoch();
                        return;
                    }
                } else if let Ok(guard) = cancel_bg.0.lock() {
                    if *guard {
                        return;
                    }
                    let _ = cancel_bg.1.wait_timeout(guard, remaining);
                }
            }
        });

        Self {
            cancel,
            handle: Some(handle),
        }
    }

    fn stop(mut self) {
        if let Ok(mut guard) = self.cancel.0.lock() {
            *guard = true;
            self.cancel.1.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EpochWatchdog {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.cancel.0.lock() {
            *guard = true;
            self.cancel.1.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn classify_execution_error(
    store: &Store<StoreState>,
    err: wasmtime::Error,
    limits: WasmSandboxLimits,
    kill_switch: Option<&KillSwitch>,
) -> WasmHostError {
    if store.data().limiter.memory_exceeded {
        return WasmHostError::MemoryLimitExceeded(format!(
            "WASM linear memory exceeded ceiling of {} MiB ({} bytes)",
            limits.max_memory_mib,
            limits.max_memory_bytes()
        ));
    }

    if let Some(trap) = err.downcast_ref::<Trap>() {
        return match trap {
            Trap::OutOfFuel => WasmHostError::FuelExhausted {
                max_fuel: limits.max_fuel,
            },
            Trap::Interrupt => WasmHostError::EpochTimeout {
                timeout_ms: limits.timeout_ms,
                killed_by_switch: kill_switch.is_some_and(KillSwitch::is_triggered),
                detail: "execution interrupted by wall-clock epoch deadline or KillSwitch"
                    .to_owned(),
            },
            other => WasmHostError::Trap(format!("WASM trap: {other}")),
        };
    }

    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("linear memory") || lower.contains("memory minimum size") {
        return WasmHostError::MemoryLimitExceeded(msg);
    }
    if lower.contains("unknown import") || lower.contains("incompatible import") {
        return WasmHostError::InvalidModule(msg);
    }
    WasmHostError::Trap(msg)
}

fn component_results_to_json(results: &[Val]) -> Result<serde_json::Value, WasmHostError> {
    let Some(first) = results.first() else {
        return Ok(serde_json::json!({ "status": "ok" }));
    };
    val_to_json(first)
}

fn val_to_json(val: &Val) -> Result<serde_json::Value, WasmHostError> {
    match val {
        Val::Bool(b) => Ok(serde_json::Value::Bool(*b)),
        Val::S8(n) => Ok(serde_json::json!(*n)),
        Val::U8(n) => Ok(serde_json::json!(*n)),
        Val::S16(n) => Ok(serde_json::json!(*n)),
        Val::U16(n) => Ok(serde_json::json!(*n)),
        Val::S32(n) => Ok(serde_json::json!(*n)),
        Val::U32(n) => Ok(serde_json::json!(*n)),
        Val::S64(n) => Ok(serde_json::json!(*n)),
        Val::U64(n) => Ok(serde_json::json!(*n)),
        Val::Float32(_) | Val::Float64(_) => Err(WasmHostError::Trap(
            "floating-point values are forbidden across axioma:hooks@2.0.0 ABI".to_owned(),
        )),
        Val::Char(c) => Ok(serde_json::Value::String(c.to_string())),
        Val::String(s) => Ok(serde_json::Value::String(s.clone())),
        Val::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(val_to_json(item)?);
            }
            Ok(serde_json::Value::Array(out))
        }
        Val::Record(fields) => {
            let mut map = serde_json::Map::with_capacity(fields.len());
            for (k, v) in fields {
                map.insert(k.clone(), val_to_json(v)?);
            }
            Ok(serde_json::Value::Object(map))
        }
        Val::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(val_to_json(item)?);
            }
            Ok(serde_json::Value::Array(out))
        }
        Val::Option(opt) => match opt {
            Some(inner) => val_to_json(inner),
            None => Ok(serde_json::Value::Null),
        },
        Val::Result(res) => match res {
            Ok(Some(inner)) => Ok(serde_json::json!({ "ok": val_to_json(inner)? })),
            Ok(None) => Ok(serde_json::json!({ "ok": null })),
            Err(Some(inner)) => Ok(serde_json::json!({ "err": val_to_json(inner)? })),
            Err(None) => Ok(serde_json::json!({ "err": null })),
        },
        Val::Variant(name, payload) => match payload {
            Some(inner) => Ok(serde_json::json!({ name: val_to_json(inner)? })),
            None => Ok(serde_json::Value::String(name.clone())),
        },
        Val::Enum(name) => Ok(serde_json::Value::String(name.clone())),
        Val::Flags(flags) => Ok(serde_json::json!(flags)),
        Val::Resource(_) => Err(WasmHostError::Trap(
            "host resources are forbidden in pure hooks".to_owned(),
        )),
    }
}

/// Convenience helper returning the FFI status code table constants for diagnostics.
#[must_use]
pub const fn status_codes_summary() -> [i32; 6] {
    [
        AIFINA_RS_ERR_INVALID_JCS_INPUT,
        AIFINA_RS_ERR_WASM_INVALID_MODULE,
        AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED,
        AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT,
        AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED,
        AIFINA_RS_ERR_WASM_TRAP,
    ]
}
