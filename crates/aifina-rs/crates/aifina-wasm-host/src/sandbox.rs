//! Deterministic WASI 0.2 Component Model and Core WebAssembly hook sandbox (`ADR-058`, `ADR-070`).
//!
//! Security & Determinism Invariants:
//! - `#![forbid(unsafe_code)]`
//! - Zero WASI filesystem, sockets, clocks, or random imports (`0` host imports allowed).
//! - Strict WIT contract validation for `axioma:hooks@2.0.0/posting-contributor-sandbox`
//!   (`func(ctx: hook-context) -> result<hook-verdict, hook-rejection>`).
//! - Deterministic instruction metering: `consume_fuel(true)` capped at `<= 10_000_000`.
//! - Hard **cumulative** linear memory cap across ALL memories/instances via custom
//!   `ResourceLimiter`: `<= 16 MiB` (`16_777_216` bytes, status `53`).
//! - Per-`Store` wall-clock epoch deadline (`<= 15 ms`, status `52`, `INFRA_RETRYABLE`) isolated
//!   via `store.epoch_deadline_callback` so one call's timeout never interrupts a sibling `Store`.
//! - Watchdog and trap propagation cover the entire component lifecycle including `post_return`.
//! - External atomic `KillSwitch` (`ADR-070`) wired for immediate mid-execution interruption.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wasmtime::component::{Component, Linker as ComponentLinker, Type, Val};
use wasmtime::{Config, Engine, Linker, Module, ResourceLimiter, Store, Trap, UpdateDeadline};

use crate::{
    AIFINA_RS_ERR_INVALID_JCS_INPUT, AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT,
    AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED, AIFINA_RS_ERR_WASM_INVALID_MODULE,
    AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED, AIFINA_RS_ERR_WASM_TRAP, WasmHostError,
};

/// Canonical hard ceiling on instruction fuel per hook call (`10 000 000`).
pub const MAX_FUEL_CEILING: u64 = 10_000_000;
/// Canonical hard ceiling on cumulative linear memory in MiB (`16 MiB` = `256` WASM pages).
pub const MAX_MEMORY_MIB_CEILING: u32 = 16;
/// Canonical hard ceiling on cumulative linear memory in bytes (`16_777_216` bytes).
pub const MAX_MEMORY_BYTES_CEILING: usize = 16 * 1024 * 1024;
/// Canonical hard ceiling on wall-clock execution time in milliseconds (`15 ms`).
pub const MAX_TIMEOUT_MS_CEILING: u32 = 15;
/// Canonical cumulative table element ceiling to prevent table allocation DoS.
const MAX_TABLE_ELEMENTS: usize = 10_000;
/// Maximum number of core instances permitted inside a single component/store.
const MAX_INSTANCES: usize = 64;
/// Maximum number of linear memories permitted inside a single component/store.
const MAX_MEMORIES: usize = 64;
/// Maximum number of tables permitted inside a single component/store.
const MAX_TABLES: usize = 64;

/// Canonical WIT contract embedded at compile time (`axioma:hooks@2.0.0`).
pub const HOOKS_WIT_CONTRACT: &str = include_str!("../wit/hooks.wit");

/// External atomic kill switch (`ADR-070`) capable of interrupting an active WASM execution
/// immediately without affecting unrelated `Store`s sharing the same `Engine`.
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

    /// Triggers the kill switch, immediately interrupting any WASM execution observing it.
    pub fn trigger(&self) {
        self.inner.triggered.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.inner.signal.lock() {
            *guard = true;
            self.inner.condvar.notify_all();
        }
    }

    /// Disarms the kill switch (primarily for controlled lifecycle resets / tests).
    pub fn reset(&self) {
        self.inner.triggered.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.inner.signal.lock() {
            *guard = false;
        }
    }

    /// Returns `true` if `trigger()` has been called and not subsequently reset.
    #[must_use]
    pub fn is_triggered(&self) -> bool {
        self.inner.triggered.load(Ordering::SeqCst)
    }
}

/// Hard resource quotas enforced on every `aifina-wasm-host` invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmSandboxLimits {
    /// Instruction fuel limit (clamped to `1..=10_000_000`).
    pub max_fuel: u64,
    /// Cumulative linear memory limit in MiB (clamped to `1..=16`).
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

    /// Maximum cumulative linear memory in bytes (`<= 16_777_216`).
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
    /// Cumulative peak linear memory bytes allocated across all memories/instances (`<= 16 MiB`).
    pub peak_memory_bytes: usize,
    /// `"component"` (WASI 0.2 Component Model) or `"core"` (pure Core WASM).
    pub module_kind: String,
}

/// Custom `wasmtime::ResourceLimiter` strictly enforcing the **cumulative** `<= 16 MiB` linear
/// memory cap and cumulative table element cap across ALL memories, tables, and internal instances
/// within a single `Store`.
#[derive(Debug)]
struct WasmMemoryLimiter {
    max_memory_bytes: usize,
    memory_exceeded: bool,
    total_memory_bytes: usize,
    peak_memory_bytes: usize,
    total_table_elements: usize,
}

impl WasmMemoryLimiter {
    const fn new(max_memory_bytes: usize) -> Self {
        Self {
            max_memory_bytes,
            memory_exceeded: false,
            total_memory_bytes: 0,
            peak_memory_bytes: 0,
            total_table_elements: 0,
        }
    }
}

impl ResourceLimiter for WasmMemoryLimiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let delta = desired.saturating_sub(current);
        let Some(new_total) = self.total_memory_bytes.checked_add(delta) else {
            self.memory_exceeded = true;
            return Err(wasmtime::Error::msg(
                "cumulative linear memory size arithmetic overflow",
            ));
        };
        if new_total > self.max_memory_bytes {
            self.memory_exceeded = true;
            return Err(wasmtime::Error::msg(format!(
                "cumulative linear memory {new_total} bytes (current_total={} + delta={delta}) exceeds hard cap {} bytes",
                self.total_memory_bytes, self.max_memory_bytes
            )));
        }
        self.total_memory_bytes = new_total;
        if self.total_memory_bytes > self.peak_memory_bytes {
            self.peak_memory_bytes = self.total_memory_bytes;
        }
        Ok(true)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let delta = desired.saturating_sub(current);
        let Some(new_total) = self.total_table_elements.checked_add(delta) else {
            return Err(wasmtime::Error::msg(
                "cumulative table element count arithmetic overflow",
            ));
        };
        if new_total > MAX_TABLE_ELEMENTS {
            return Err(wasmtime::Error::msg(format!(
                "cumulative table growth {new_total} exceeds cap {MAX_TABLE_ELEMENTS}"
            )));
        }
        self.total_table_elements = new_total;
        Ok(true)
    }

    fn instances(&self) -> usize {
        MAX_INSTANCES
    }

    fn tables(&self) -> usize {
        MAX_TABLES
    }

    fn memories(&self) -> usize {
        MAX_MEMORIES
    }
}

struct StoreState {
    limiter: WasmMemoryLimiter,
    killed_by_switch: bool,
    timed_out: bool,
}

#[derive(Debug)]
struct TickerState {
    active_calls: usize,
    shutdown: bool,
}

/// Shared refcounted epoch ticker owned by a `WasmHookSandbox`.
///
/// Advances `Engine::increment_epoch()` every 1 ms ONLY while at least one hook call is active.
/// Individual `Store`s evaluate their own wall-clock deadline and `KillSwitch` inside
/// `store.epoch_deadline_callback`, guaranteeing zero cross-store interruption!
struct EngineEpochTicker {
    state: Arc<(Mutex<TickerState>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
}

impl EngineEpochTicker {
    fn start(engine: Engine) -> Self {
        let state = Arc::new((
            Mutex::new(TickerState {
                active_calls: 0,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let bg = Arc::clone(&state);

        let handle = thread::spawn(move || {
            loop {
                let active = {
                    let Ok(mut guard) = bg.0.lock() else {
                        return;
                    };
                    while !guard.shutdown && guard.active_calls == 0 {
                        let Ok(next) = bg.1.wait(guard) else {
                            return;
                        };
                        guard = next;
                    }
                    if guard.shutdown {
                        return;
                    }
                    guard.active_calls > 0
                };

                if active {
                    let Ok(guard) = bg.0.lock() else {
                        return;
                    };
                    if guard.shutdown {
                        return;
                    }
                    let _ = bg.1.wait_timeout(guard, Duration::from_millis(1));
                    engine.increment_epoch();
                }
            }
        });

        Self {
            state,
            handle: Some(handle),
        }
    }

    fn acquire(&self) -> TickerGuard {
        if let Ok(mut guard) = self.state.0.lock() {
            guard.active_calls = guard.active_calls.saturating_add(1);
            if guard.active_calls == 1 {
                self.state.1.notify_all();
            }
        }
        TickerGuard {
            state: Arc::clone(&self.state),
        }
    }
}

impl Drop for EngineEpochTicker {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.0.lock() {
            guard.shutdown = true;
            self.state.1.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct TickerGuard {
    state: Arc<(Mutex<TickerState>, Condvar)>,
}

impl Drop for TickerGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.0.lock() {
            guard.active_calls = guard.active_calls.saturating_sub(1);
        }
    }
}

/// Reusable deterministic Wasmtime 29.0 sandbox engine configured with fuel metering,
/// per-store epoch interruption, and WASI 0.2 Component Model support (zero host WASI imports).
pub struct WasmHookSandbox {
    engine: Engine,
    ticker: EngineEpochTicker,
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
        let ticker = EngineEpochTicker::start(engine.clone());
        Ok(Self { engine, ticker })
    }

    /// Executes a WASM hook (either WASI 0.2 Component Model or Core WASM binary) under hard
    /// fuel, cumulative linear memory, and per-store wall-clock epoch ceilings.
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
            WasmHostError::InvalidModule(format!("invalid WASI 0.2 component binary: {err:#}"))
        })?;

        // Enforce ZERO WASI filesystem, sockets, clocks, random, or any host imports.
        let comp_ty = component.component_type();
        if let Some((import_name, _)) = comp_ty.imports(&self.engine).next() {
            return Err(WasmHostError::InvalidModule(format!(
                "forbidden component import '{import_name}': sandbox provides 0 host/WASI imports"
            )));
        }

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

        let started = Instant::now();
        let deadline = started + Duration::from_millis(u64::from(limits.timeout_ms));
        let mut store = self.new_bounded_store(limits, deadline, kill_switch.cloned())?;
        let _ticker_guard = self.ticker.acquire();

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

        // Strictly validate WIT `axioma:hooks@2.0.0/posting-contributor-sandbox` signature:
        //   `func(ctx: hook-context) -> result<hook-verdict, hook-rejection>`
        validate_posting_contributor_signature(&store, &func, entrypoint_name)?;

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

        // Watchdog (`_ticker_guard` + per-store `epoch_deadline_callback`) stays ACTIVE across
        // BOTH `func.call` AND `func.post_return`! Any trap, fuel exhaustion, memory violation,
        // or timeout during `post_return` MUST fail the hook so the caller rolls back the command.
        let mut results = vec![Val::Bool(false); 1];
        if let Err(err) = func.call(&mut store, &[ctx_val], &mut results) {
            return Err(classify_execution_error(&store, err, limits, kill_switch));
        }
        if let Err(err) = func.post_return(&mut store) {
            return Err(classify_execution_error(&store, err, limits, kill_switch));
        }
        drop(_ticker_guard);

        let elapsed_micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let remaining_fuel = store.get_fuel().unwrap_or(0);
        let fuel_consumed = limits.max_fuel.saturating_sub(remaining_fuel);
        let peak_memory_bytes = store.data().limiter.peak_memory_bytes;

        let result_json = component_posting_result_to_json(&results)?;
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

        let started = Instant::now();
        let deadline = started + Duration::from_millis(u64::from(limits.timeout_ms));
        let mut store = self.new_bounded_store(limits, deadline, kill_switch.cloned())?;
        let _ticker_guard = self.ticker.acquire();

        let linker = Linker::<StoreState>::new(&self.engine);
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|err| classify_execution_error(&store, err, limits, kill_switch))?;

        let func = instance
            .get_func(&mut store, entrypoint_name)
            .ok_or_else(|| {
                WasmHostError::InvalidModule(format!(
                    "WASM module does not export function '{entrypoint_name}'"
                ))
            })?;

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

        drop(_ticker_guard);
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
        deadline: Instant,
        kill_switch: Option<KillSwitch>,
    ) -> Result<Store<StoreState>, WasmHostError> {
        let mut store = Store::new(
            &self.engine,
            StoreState {
                limiter: WasmMemoryLimiter::new(limits.max_memory_bytes()),
                killed_by_switch: false,
                timed_out: false,
            },
        );
        store.limiter(|state| &mut state.limiter);
        store
            .set_fuel(limits.max_fuel)
            .map_err(|err| WasmHostError::InvalidModule(format!("set_fuel failed: {err}")))?;
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(move |mut ctx| {
            if let Some(ref ks) = kill_switch
                && ks.is_triggered()
            {
                ctx.data_mut().killed_by_switch = true;
                return Err(wasmtime::Error::from(Trap::Interrupt));
            }
            if Instant::now() >= deadline {
                ctx.data_mut().timed_out = true;
                return Err(wasmtime::Error::from(Trap::Interrupt));
            }
            Ok(UpdateDeadline::Continue(1))
        });
        Ok(store)
    }
}

/// Validates that a WASI 0.2 component export strictly conforms to
/// `axioma:hooks@2.0.0/posting-contributor-sandbox`:
/// `func(ctx: hook-context) -> result<hook-verdict, hook-rejection>`.
fn validate_posting_contributor_signature(
    store: &Store<StoreState>,
    func: &wasmtime::component::Func,
    entrypoint_name: &str,
) -> Result<(), WasmHostError> {
    let params = func.params(store);
    if params.len() != 1 {
        return Err(WasmHostError::InvalidModule(format!(
            "component export '{entrypoint_name}' must take exactly 1 parameter (hook-context), got {}",
            params.len()
        )));
    }
    validate_hook_context_type(&params[0].1, entrypoint_name)?;

    let results = func.results(store);
    if results.len() != 1 {
        return Err(WasmHostError::InvalidModule(format!(
            "component export '{entrypoint_name}' must return exactly 1 result (result<hook-verdict, hook-rejection>), got {}",
            results.len()
        )));
    }
    validate_hook_result_type(&results[0], entrypoint_name)?;
    Ok(())
}

fn validate_hook_context_type(ty: &Type, entrypoint_name: &str) -> Result<(), WasmHostError> {
    let Type::Record(rec) = ty else {
        return Err(WasmHostError::InvalidModule(format!(
            "component export '{entrypoint_name}' parameter must be record hook-context, got {ty:?}"
        )));
    };
    let fields: Vec<(&str, Type)> = rec.fields().map(|f| (f.name, f.ty)).collect();
    if fields.len() != 6 {
        return Err(WasmHostError::InvalidModule(format!(
            "hook-context must have 6 fields, got {}",
            fields.len()
        )));
    }
    expect_record_field(&fields, "org-ulid", |t| matches!(t, Type::String))?;
    expect_record_field(&fields, "doc-ulid", |t| matches!(t, Type::String))?;
    expect_record_field(&fields, "economic-date", |t| matches!(t, Type::String))?;
    expect_record_field(&fields, "book-code", |t| matches!(t, Type::String))?;
    expect_record_field(&fields, "doc-jcs", is_list_u8)?;
    expect_record_field(&fields, "prefetched-slices-jcs", is_list_u8)?;
    Ok(())
}

fn validate_hook_result_type(ty: &Type, entrypoint_name: &str) -> Result<(), WasmHostError> {
    let Type::Result(res_ty) = ty else {
        return Err(WasmHostError::InvalidModule(format!(
            "component export '{entrypoint_name}' result must be result<hook-verdict, hook-rejection>, got {ty:?}"
        )));
    };

    let Some(ok_ty) = res_ty.ok() else {
        return Err(WasmHostError::InvalidModule(format!(
            "component export '{entrypoint_name}' result ok payload is missing (expected hook-verdict)"
        )));
    };
    validate_hook_verdict_type(&ok_ty, entrypoint_name)?;

    let Some(err_ty) = res_ty.err() else {
        return Err(WasmHostError::InvalidModule(format!(
            "component export '{entrypoint_name}' result err payload is missing (expected hook-rejection)"
        )));
    };
    validate_hook_rejection_type(&err_ty, entrypoint_name)?;
    Ok(())
}

fn validate_hook_verdict_type(ty: &Type, entrypoint_name: &str) -> Result<(), WasmHostError> {
    let Type::Record(rec) = ty else {
        return Err(WasmHostError::InvalidModule(format!(
            "component export '{entrypoint_name}' ok payload must be record hook-verdict, got {ty:?}"
        )));
    };
    let fields: Vec<(&str, Type)> = rec.fields().map(|f| (f.name, f.ty)).collect();
    if fields.len() != 3 {
        return Err(WasmHostError::InvalidModule(format!(
            "hook-verdict must have 3 fields (legs, register-deltas-jcs, warnings), got {}",
            fields.len()
        )));
    }
    expect_record_field(&fields, "legs", is_list_ledger_leg_proposal)?;
    expect_record_field(&fields, "register-deltas-jcs", is_list_u8)?;
    expect_record_field(&fields, "warnings", is_list_string)?;
    Ok(())
}

fn validate_hook_rejection_type(ty: &Type, entrypoint_name: &str) -> Result<(), WasmHostError> {
    let Type::Record(rec) = ty else {
        return Err(WasmHostError::InvalidModule(format!(
            "component export '{entrypoint_name}' err payload must be record hook-rejection, got {ty:?}"
        )));
    };
    let fields: Vec<(&str, Type)> = rec.fields().map(|f| (f.name, f.ty)).collect();
    if fields.len() != 3 {
        return Err(WasmHostError::InvalidModule(format!(
            "hook-rejection must have 3 fields (code, field, message), got {}",
            fields.len()
        )));
    }
    expect_record_field(&fields, "code", |t| matches!(t, Type::String))?;
    expect_record_field(
        &fields,
        "field",
        |t| matches!(t, Type::Option(opt) if matches!(opt.ty(), Type::String)),
    )?;
    expect_record_field(&fields, "message", |t| matches!(t, Type::String))?;
    Ok(())
}

fn is_list_u8(ty: &Type) -> bool {
    matches!(ty, Type::List(l) if matches!(l.ty(), Type::U8))
}

fn is_list_string(ty: &Type) -> bool {
    matches!(ty, Type::List(l) if matches!(l.ty(), Type::String))
}

fn is_list_ledger_leg_proposal(ty: &Type) -> bool {
    let Type::List(list) = ty else {
        return false;
    };
    let Type::Record(rec) = list.ty() else {
        return false;
    };
    let fields: Vec<(&str, Type)> = rec.fields().map(|f| (f.name, f.ty)).collect();
    if fields.len() != 5 {
        return false;
    }
    expect_record_field(&fields, "debit-account", |t| matches!(t, Type::String)).is_ok()
        && expect_record_field(&fields, "credit-account", |t| matches!(t, Type::String)).is_ok()
        && expect_record_field(&fields, "amount-minor", |t| matches!(t, Type::S64)).is_ok()
        && expect_record_field(&fields, "currency", |t| matches!(t, Type::String)).is_ok()
        && expect_record_field(&fields, "dimensions-jcs", |t| matches!(t, Type::String)).is_ok()
}

fn expect_record_field<F>(
    fields: &[(&str, Type)],
    name: &str,
    predicate: F,
) -> Result<(), WasmHostError>
where
    F: Fn(&Type) -> bool,
{
    let Some((_, ty)) = fields.iter().find(|(n, _)| *n == name) else {
        return Err(WasmHostError::InvalidModule(format!(
            "WIT record missing required field '{name}'"
        )));
    };
    if !predicate(ty) {
        return Err(WasmHostError::InvalidModule(format!(
            "WIT record field '{name}' has incompatible type {ty:?}"
        )));
    }
    Ok(())
}

fn classify_execution_error(
    store: &Store<StoreState>,
    err: wasmtime::Error,
    limits: WasmSandboxLimits,
    kill_switch: Option<&KillSwitch>,
) -> WasmHostError {
    if store.data().limiter.memory_exceeded {
        return WasmHostError::MemoryLimitExceeded(format!(
            "WASM cumulative linear memory exceeded ceiling of {} MiB ({} bytes)",
            limits.max_memory_mib,
            limits.max_memory_bytes()
        ));
    }

    if store.data().killed_by_switch {
        return WasmHostError::EpochTimeout {
            timeout_ms: limits.timeout_ms,
            killed_by_switch: true,
            detail: "execution interrupted by KillSwitch".to_owned(),
        };
    }

    if store.data().timed_out {
        return WasmHostError::EpochTimeout {
            timeout_ms: limits.timeout_ms,
            killed_by_switch: false,
            detail: "execution interrupted by per-store wall-clock epoch deadline".to_owned(),
        };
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

fn component_posting_result_to_json(results: &[Val]) -> Result<serde_json::Value, WasmHostError> {
    if results.len() != 1 {
        return Err(WasmHostError::InvalidModule(format!(
            "expected exactly 1 result value from posting-contributor-sandbox, got {}",
            results.len()
        )));
    }
    let Val::Result(res) = &results[0] else {
        return Err(WasmHostError::InvalidModule(
            "posting-contributor-sandbox return value is not a WIT result".to_owned(),
        ));
    };
    match res {
        Ok(Some(inner)) => {
            let verdict = parse_hook_verdict_val(inner)?;
            serde_json::to_value(serde_json::json!({ "ok": verdict }))
                .map_err(|err| WasmHostError::Trap(format!("failed to serialize verdict: {err}")))
        }
        Err(Some(inner)) => {
            let rejection = parse_hook_rejection_val(inner)?;
            serde_json::to_value(serde_json::json!({ "err": rejection }))
                .map_err(|err| WasmHostError::Trap(format!("failed to serialize rejection: {err}")))
        }
        _ => Err(WasmHostError::InvalidModule(
            "posting-contributor-sandbox result payload must carry hook-verdict or hook-rejection"
                .to_owned(),
        )),
    }
}

fn parse_hook_verdict_val(val: &Val) -> Result<HookVerdict, WasmHostError> {
    let Val::Record(fields) = val else {
        return Err(WasmHostError::InvalidModule(
            "hook-verdict value must be a WIT record".to_owned(),
        ));
    };
    let legs_val = find_val_field(fields, "legs")?;
    let deltas_val = find_val_field(fields, "register-deltas-jcs")?;
    let warnings_val = find_val_field(fields, "warnings")?;

    let Val::List(leg_items) = legs_val else {
        return Err(WasmHostError::InvalidModule(
            "hook-verdict.legs must be a list".to_owned(),
        ));
    };
    let mut legs = Vec::with_capacity(leg_items.len());
    for item in leg_items {
        let Val::Record(lf) = item else {
            return Err(WasmHostError::InvalidModule(
                "ledger-leg-proposal must be a record".to_owned(),
            ));
        };
        let debit_account = expect_string_val(find_val_field(lf, "debit-account")?)?;
        let credit_account = expect_string_val(find_val_field(lf, "credit-account")?)?;
        let amount_minor = match find_val_field(lf, "amount-minor")? {
            Val::S64(n) => *n,
            _ => {
                return Err(WasmHostError::InvalidModule(
                    "ledger-leg-proposal.amount-minor must be s64".to_owned(),
                ));
            }
        };
        let currency = expect_string_val(find_val_field(lf, "currency")?)?;
        let dimensions_jcs = expect_string_val(find_val_field(lf, "dimensions-jcs")?)?;
        legs.push(LedgerLegProposal {
            debit_account,
            credit_account,
            amount_minor,
            currency,
            dimensions_jcs,
        });
    }

    let register_deltas_jcs = expect_bytes_val(deltas_val)?;
    let Val::List(warn_items) = warnings_val else {
        return Err(WasmHostError::InvalidModule(
            "hook-verdict.warnings must be a list<string>".to_owned(),
        ));
    };
    let mut warnings = Vec::with_capacity(warn_items.len());
    for w in warn_items {
        warnings.push(expect_string_val(w)?);
    }

    Ok(HookVerdict {
        legs,
        register_deltas_jcs,
        warnings,
    })
}

fn parse_hook_rejection_val(val: &Val) -> Result<HookRejection, WasmHostError> {
    let Val::Record(fields) = val else {
        return Err(WasmHostError::InvalidModule(
            "hook-rejection value must be a WIT record".to_owned(),
        ));
    };
    let code = expect_string_val(find_val_field(fields, "code")?)?;
    let field = match find_val_field(fields, "field")? {
        Val::Option(None) => None,
        Val::Option(Some(inner)) => Some(expect_string_val(inner)?),
        _ => {
            return Err(WasmHostError::InvalidModule(
                "hook-rejection.field must be option<string>".to_owned(),
            ));
        }
    };
    let message = expect_string_val(find_val_field(fields, "message")?)?;
    Ok(HookRejection {
        code,
        field,
        message,
    })
}

fn find_val_field<'a>(fields: &'a [(String, Val)], name: &str) -> Result<&'a Val, WasmHostError> {
    fields
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v)
        .ok_or_else(|| WasmHostError::InvalidModule(format!("missing WIT field '{name}'")))
}

fn expect_string_val(val: &Val) -> Result<String, WasmHostError> {
    match val {
        Val::String(s) => Ok(s.clone()),
        _ => Err(WasmHostError::InvalidModule(
            "expected WIT string value".to_owned(),
        )),
    }
}

fn expect_bytes_val(val: &Val) -> Result<Vec<u8>, WasmHostError> {
    let Val::List(items) = val else {
        return Err(WasmHostError::InvalidModule(
            "expected WIT list<u8> value".to_owned(),
        ));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Val::U8(b) => out.push(*b),
            _ => {
                return Err(WasmHostError::InvalidModule(
                    "expected u8 element inside WIT list<u8>".to_owned(),
                ));
            }
        }
    }
    Ok(out)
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
