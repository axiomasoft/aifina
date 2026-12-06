//! `tokio::task::spawn_blocking` executor isolating synchronous Wasmtime `=51.0.1` calls from
//! async Tokio workers, arming `wall_deadline` INSIDE `spawn_blocking`, and mapping traps to RFC 9457.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use wasmtime::component::{Instance, InstancePre};
use wasmtime::{Engine, Store, Trap, UpdateDeadline};

use crate::engine::{
    EPOCH_TICK_MS, INIT_FUEL_BUDGET, MAX_HOSTCALL_FUEL_BYTES, MAX_RESOURCE_HANDLES, WorkloadClass,
};
use crate::error::WasmProblemDetails;
use crate::linker::{HostStoreState, PluginRuntimeState};

/// Deterministic telemetry emitted for every WASM invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionProfile {
    /// Consumed Wasmtime fuel units.
    pub instruction_count: u64,
    /// `true` on clean completion or deterministic `OutOfFuel`.
    pub instruction_count_exact: bool,
    /// Peak linear memory usage in KiB.
    pub memory_usage_kib: u64,
    /// Module size in KiB.
    pub module_size_kib: u64,
    /// Observed wall-clock duration in microseconds.
    pub wall_time_us: u64,
}

/// Constructs a hardened `Store<HostStoreState>` without starting the wall-clock deadline yet.
pub fn create_sandboxed_store(
    engine: &Engine,
    workload: WorkloadClass,
    org_id: String,
    event_ts_ms: u64,
    rng_seed: [u8; 32],
    kill_state: Arc<AtomicU8>,
) -> wasmtime::Result<Store<HostStoreState>> {
    let state = HostStoreState::new(
        org_id,
        event_ts_ms,
        rng_seed,
        workload.max_memory_bytes(),
        kill_state,
    );
    let mut store = Store::new(engine, state);
    store.limiter(|s| &mut s.limiter);
    store.set_hostcall_fuel(MAX_HOSTCALL_FUEL_BYTES);
    store.set_max_component_handles(MAX_RESOURCE_HANDLES);
    store.set_fuel(INIT_FUEL_BUDGET)?;

    store.epoch_deadline_callback(|ctx| {
        let s = ctx.data();
        if s.kill_state.load(Ordering::Acquire) == PluginRuntimeState::HardRevoked as u8 {
            return Err(wasmtime::Error::from(Trap::Interrupt));
        }
        if s.wall_deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(wasmtime::Error::from(Trap::Interrupt));
        }
        Ok(UpdateDeadline::Continue(1))
    });
    Ok(store)
}

/// Runs a pre-instantiated component on `tokio::task::spawn_blocking`, arming `wall_deadline`
/// strictly inside the blocking OS thread and resetting business fuel AFTER instantiation.
pub async fn run_preinstantiated_blocking<F, R>(
    pre: Arc<InstancePre<HostStoreState>>,
    mut store: Store<HostStoreState>,
    workload: WorkloadClass,
    plugin_id: String,
    doc_id: String,
    module_size_kib: u64,
    invoke: F,
) -> Result<(R, ExecutionProfile), WasmProblemDetails>
where
    F: FnOnce(Instance, &mut Store<HostStoreState>) -> wasmtime::Result<R> + Send + 'static,
    R: Send + 'static,
{
    let fuel_budget = workload.fuel_budget();
    let deadline_ms = workload.epoch_deadline_ticks() * EPOCH_TICK_MS;
    let join_res = tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        store.data_mut().wall_deadline = Some(started + Duration::from_millis(deadline_ms));
        store.set_epoch_deadline(1);

        let instance = pre.instantiate(&mut store).map_err(|e| {
            map_trap_to_rfc9457(
                &e,
                &store,
                INIT_FUEL_BUDGET,
                module_size_kib,
                started.elapsed(),
                &plugin_id,
                &doc_id,
            )
        })?;

        store.set_fuel(fuel_budget).map_err(|e| {
            map_trap_to_rfc9457(
                &e,
                &store,
                fuel_budget,
                module_size_kib,
                started.elapsed(),
                &plugin_id,
                &doc_id,
            )
        })?;

        let result = invoke(instance, &mut store).map_err(|e| {
            map_trap_to_rfc9457(
                &e,
                &store,
                fuel_budget,
                module_size_kib,
                started.elapsed(),
                &plugin_id,
                &doc_id,
            )
        })?;

        let remaining = store.get_fuel().unwrap_or(0);
        Ok((
            result,
            ExecutionProfile {
                instruction_count: fuel_budget.saturating_sub(remaining),
                instruction_count_exact: true,
                memory_usage_kib: store.data().limiter.peak_kib(),
                module_size_kib,
                wall_time_us: u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
            },
        ))
    })
    .await;

    match join_res {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:executor-unavailable",
            code: "aifina.wasm.executor_unavailable",
            title: "WASM Blocking Executor Failed",
            status: 503,
            retryable: true,
            detail: format!("Blocking worker terminated unexpectedly: {join_err}"),
            hint: "Retry with the same Idempotency-Key and inspect worker pool health.".to_owned(),
            profile: ExecutionProfile {
                instruction_count: 0,
                instruction_count_exact: false,
                memory_usage_kib: 0,
                module_size_kib,
                wall_time_us: 0,
            },
        }),
    }
}

/// Maps a Wasmtime trap or runtime error into a canonical RFC 9457 [`WasmProblemDetails`].
#[must_use]
pub fn map_trap_to_rfc9457(
    err: &wasmtime::Error,
    store: &Store<HostStoreState>,
    fuel_budget: u64,
    module_size_kib: u64,
    wall_time: Duration,
    plugin_id: &str,
    doc_id: &str,
) -> WasmProblemDetails {
    let mem_kib = store.data().limiter.peak_kib();
    let oom = store.data().limiter.oom_rejected;
    let revoked =
        store.data().kill_state.load(Ordering::Acquire) == PluginRuntimeState::HardRevoked as u8;
    let remaining = store.get_fuel().unwrap_or(0);
    let approx_used = fuel_budget.saturating_sub(remaining);

    let mk_profile = |used: u64, exact: bool| ExecutionProfile {
        instruction_count: used,
        instruction_count_exact: exact,
        memory_usage_kib: mem_kib,
        module_size_kib,
        wall_time_us: u64::try_from(wall_time.as_micros()).unwrap_or(u64::MAX),
    };

    if revoked {
        return WasmProblemDetails {
            problem_type: "urn:aifina:problem:plugin:incompatible-or-parked",
            code: "aifina.plugin.incompatible_or_parked",
            title: "Plugin Terminated by Kill-Switch",
            status: 503,
            retryable: false,
            detail: format!(
                "Plugin `{plugin_id}` terminated (SECURITY_REVOKED); SAVEPOINT rolled back."
            ),
            hint: "Retry without the revoked plugin or install a patched release from RegHub."
                .to_owned(),
            profile: mk_profile(approx_used, false),
        };
    }

    if oom {
        return WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:memory-limit-exceeded",
            code: "aifina.wasm.memory_limit_exceeded",
            title: "Plugin Memory Limit Exceeded",
            status: 422,
            retryable: false,
            detail: format!("Plugin `{plugin_id}` exceeded linear memory quota (peak {mem_kib} KiB)."),
            hint: "Reduce allocations below 16 MiB (or 64 MiB for BatchPack) and verify with `aifina test`.".to_owned(),
            profile: mk_profile(approx_used, false),
        };
    }

    match err.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:out-of-fuel",
            code: "aifina.wasm.out_of_fuel",
            title: "Plugin Instruction Budget Exhausted",
            status: 422,
            retryable: false,
            detail: format!(
                "Plugin `{plugin_id}` deterministically exhausted {fuel_budget} instructions."
            ),
            hint: format!(
                "Eliminate O(N^2) loops in `{plugin_id}`. Replay locally: `aifina replay {doc_id}`."
            ),
            profile: mk_profile(fuel_budget, true),
        },
        Some(Trap::Interrupt) => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:epoch-timeout",
            code: "aifina.wasm.epoch_timeout",
            title: "Plugin Wall-Clock Deadline Exceeded",
            status: 503,
            retryable: true,
            detail: format!("Plugin `{plugin_id}` hit epoch deadline with ~{remaining} fuel left."),
            hint:
                "Transient CPU contention (INFRA_RETRYABLE). Retry with the same Idempotency-Key."
                    .to_owned(),
            profile: mk_profile(approx_used, false),
        },
        Some(Trap::StackOverflow) => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:stack-overflow",
            code: "aifina.wasm.stack_overflow",
            title: "Plugin Call Stack Exhausted",
            status: 422,
            retryable: false,
            detail: format!("Plugin `{plugin_id}` exhausted 512 KiB WebAssembly call stack."),
            hint: "Replace deep recursion with an iterative algorithm.".to_owned(),
            profile: mk_profile(approx_used, false),
        },
        Some(Trap::MemoryOutOfBounds | Trap::AllocationTooLarge) => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:memory-limit-exceeded",
            code: "aifina.wasm.memory_limit_exceeded",
            title: "Plugin Memory Out of Bounds",
            status: 422,
            retryable: false,
            detail: format!("Plugin `{plugin_id}` trapped on memory bounds (peak {mem_kib} KiB)."),
            hint: format!("Verify buffer bounds and memory cap. Replay: `aifina replay {doc_id}`."),
            profile: mk_profile(approx_used, false),
        },
        _ => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:runtime-trap",
            code: "aifina.wasm.runtime_trap",
            title: "Plugin Runtime Trap",
            status: 422,
            retryable: false,
            detail: format!("Plugin `{plugin_id}` trapped: {err}"),
            hint: format!("Run `aifina replay {doc_id}` to reproduce deterministically."),
            profile: mk_profile(approx_used, false),
        },
    }
}
