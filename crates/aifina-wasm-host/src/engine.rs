//! Hardened dual `Engine` construction (`HookEngine` 16 MiB vs `BatchEngine` 64 MiB),
//! kernel-gated `PAGEMAP_SCAN` (`6.7..=6.12` on `CloudPod4vCpu`), and shared `1 ms` epoch ticker.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wasmtime::{
    Config, Engine, InstanceAllocationStrategy, OptLevel, PoolingAllocationConfig,
    WasmBacktraceDetails,
};

/// 1 KiB in bytes.
pub const KIB: usize = 1024;
/// 1 MiB in bytes.
pub const MIB: usize = 1024 * KIB;

/// Physical linear memory cap for `HookEngine` (`16 MiB`).
pub const HOOK_MAX_MEMORY_BYTES: usize = 16 * MIB;
/// Physical linear memory cap for `BatchEngine` (`64 MiB`).
pub const BATCH_MAX_MEMORY_BYTES: usize = 64 * MIB;
/// Instantiation fuel budget separated from business invocation fuel.
pub const INIT_FUEL_BUDGET: u64 = 1_000_000;
/// Deterministic instruction budget for synchronous micro-hooks.
pub const HOOK_FUEL_BUDGET: u64 = 10_000_000;
/// Deterministic instruction budget for country pack batch procedures.
pub const BATCH_FUEL_BUDGET: u64 = 200_000_000;
/// Shared epoch ticker cadence (`1 ms`).
pub const EPOCH_TICK_MS: u64 = 1;
/// Wall-clock deadline ticks for `HookEngine` (`15 ms`, Spec v2/07 §1.2).
pub const HOOK_EPOCH_DEADLINE_TICKS: u64 = 15;
/// Wall-clock deadline ticks for `BatchEngine` (`5 000 ms`).
pub const BATCH_EPOCH_DEADLINE_TICKS: u64 = 5_000;
/// Maximum Wasm guest call stack (`512 KiB`, well below `4 MiB` OS worker stack).
pub const MAX_WASM_STACK_BYTES: usize = 512 * KIB;
/// Minimum OS worker thread stack size for `spawn_blocking` (`4 MiB`).
pub const OS_WORKER_STACK_BYTES: usize = 4 * MIB;
/// Hostcall fuel cap (`2 MiB`, CVE-2026-27204 mitigation).
pub const MAX_HOSTCALL_FUEL_BYTES: usize = 2 * MIB;
/// ResourceTable handle cap (`256`, CVE-2026-27204 mitigation).
pub const MAX_RESOURCE_HANDLES: usize = 256;
/// Maximum random bytes per WASI call (`4 096`, CVE-2026-27204 mitigation).
pub const MAX_RANDOM_BYTES: u64 = 4_096;

/// Target hardware deployment profile governing pool slot counts and VA reservations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeploymentProfile {
    /// Cloud Pod: 4 vCPU, 8 GiB RAM, shared LRU `InstancePre`.
    CloudPod4vCpu,
    /// Office Desktop: 4 GiB RAM, offline SQLite.
    OfficeDesktop4GiB,
}

/// Isolation class separating synchronous document hooks from country pack batch runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkloadClass {
    /// User/RegHub micro-hooks (`16 MiB` / `10M` fuel / `15 ms` epoch).
    MicroHook,
    /// Country packs `packs/ru.wasm` / `packs/ae.wasm` (`64 MiB` / `200M` fuel / `5 s` epoch).
    BatchPack,
}

impl WorkloadClass {
    /// Maximum physical linear memory bytes for this class.
    #[must_use]
    pub const fn max_memory_bytes(self) -> usize {
        match self {
            Self::MicroHook => HOOK_MAX_MEMORY_BYTES,
            Self::BatchPack => BATCH_MAX_MEMORY_BYTES,
        }
    }

    /// Business invocation fuel budget for this class.
    #[must_use]
    pub const fn fuel_budget(self) -> u64 {
        match self {
            Self::MicroHook => HOOK_FUEL_BUDGET,
            Self::BatchPack => BATCH_FUEL_BUDGET,
        }
    }

    /// Epoch deadline tick count for this class (`1 ms` per tick).
    #[must_use]
    pub const fn epoch_deadline_ticks(self) -> u64 {
        match self {
            Self::MicroHook => HOOK_EPOCH_DEADLINE_TICKS,
            Self::BatchPack => BATCH_EPOCH_DEADLINE_TICKS,
        }
    }
}

/// Locked Wasmtime `51.0.1` determinism & pooling profile enforced on every engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmtimeDeterminismFlags {
    /// Cranelift NaN canonicalization (`true`).
    pub cranelift_nan_canonicalization: bool,
    /// Instruction fuel accounting (`true`).
    pub consume_fuel: bool,
    /// Relaxed SIMD disabled (`false`).
    pub wasm_relaxed_simd: bool,
    /// Copy-on-write linear memory initialization disabled (`false`).
    pub memory_init_cow: bool,
    /// Pooling allocator active (`true`).
    pub pooling_allocator: bool,
}

/// Normative Wasmtime `51.0.1` determinism flags locked by [`build_hardened_engine`].
pub const LOCKED_DETERMINISM_FLAGS: WasmtimeDeterminismFlags = WasmtimeDeterminismFlags {
    cranelift_nan_canonicalization: true,
    consume_fuel: true,
    wasm_relaxed_simd: false,
    memory_init_cow: false,
    pooling_allocator: true,
};

/// Builds a hardened `wasmtime::Engine` for `HookEngine` or `BatchEngine` using `PoolingAllocationConfig`.
///
/// Determinism flags are unconditionally locked to [`LOCKED_DETERMINISM_FLAGS`]
/// (`memory_init_cow(false)` regardless of the legacy `_replay_strict_cow_off` parameter).
pub fn build_hardened_engine(
    profile: DeploymentProfile,
    workload: WorkloadClass,
    _replay_strict_cow_off: bool,
) -> wasmtime::Result<Engine> {
    let mut cfg = Config::new();

    cfg.wasm_component_model(true);
    cfg.wasm_memory64(false);
    cfg.wasm_relaxed_simd(false);
    cfg.cranelift_nan_canonicalization(true);
    cfg.cranelift_opt_level(OptLevel::Speed);
    cfg.wasm_gc(false);
    cfg.wasm_custom_page_sizes(false);

    cfg.consume_fuel(true);
    cfg.epoch_interruption(true);

    cfg.max_wasm_stack(MAX_WASM_STACK_BYTES);
    cfg.wasm_backtrace_max_frames(NonZeroUsize::new(16));
    cfg.wasm_backtrace_details(WasmBacktraceDetails::Disable);
    cfg.native_unwind_info(cfg!(windows));

    cfg.memory_init_cow(LOCKED_DETERMINISM_FLAGS.memory_init_cow);
    cfg.memory_may_move(false);
    cfg.memory_reservation_for_growth(0);

    let (max_mem, total_comps, core_per_comp, keep_res, warm_slots, decommit_batch, table_keep) =
        match (profile, workload) {
            (DeploymentProfile::CloudPod4vCpu, WorkloadClass::MicroHook) => {
                cfg.memory_reservation((64 * MIB) as u64);
                cfg.memory_guard_size((32 * MIB) as u64);
                (
                    HOOK_MAX_MEMORY_BYTES,
                    64u32,
                    4u32,
                    256 * KIB,
                    32u32,
                    16usize,
                    16 * KIB,
                )
            }
            (DeploymentProfile::CloudPod4vCpu, WorkloadClass::BatchPack) => {
                cfg.memory_reservation((128 * MIB) as u64);
                cfg.memory_guard_size((32 * MIB) as u64);
                (
                    BATCH_MAX_MEMORY_BYTES,
                    8u32,
                    8u32,
                    MIB,
                    8u32,
                    4usize,
                    32 * KIB,
                )
            }
            (DeploymentProfile::OfficeDesktop4GiB, WorkloadClass::MicroHook) => {
                cfg.memory_reservation((64 * MIB) as u64);
                cfg.memory_guard_size((64 * KIB) as u64);
                (
                    HOOK_MAX_MEMORY_BYTES,
                    8u32,
                    4u32,
                    0usize,
                    0u32,
                    1usize,
                    0usize,
                )
            }
            (DeploymentProfile::OfficeDesktop4GiB, WorkloadClass::BatchPack) => {
                cfg.memory_reservation((128 * MIB) as u64);
                cfg.memory_guard_size((64 * KIB) as u64);
                (
                    BATCH_MAX_MEMORY_BYTES,
                    2u32,
                    8u32,
                    0usize,
                    0u32,
                    1usize,
                    0usize,
                )
            }
        };

    let mut pool = PoolingAllocationConfig::new();
    pool.total_component_instances(total_comps)
        .total_core_instances(total_comps * core_per_comp)
        .total_memories(total_comps)
        .total_tables(total_comps * 4)
        .max_memories_per_component(1)
        .max_memories_per_module(1)
        .max_tables_per_component(4)
        .max_tables_per_module(2)
        .max_core_instances_per_component(core_per_comp)
        .max_memory_size(max_mem)
        .table_elements(4_096)
        .max_component_instance_size(128 * KIB)
        .max_core_instance_size(64 * KIB)
        .total_stacks(0)
        .linear_memory_keep_resident(keep_res)
        .table_keep_resident(table_keep)
        .max_unused_warm_slots(warm_slots)
        .decommit_batch_size(decommit_batch);

    #[cfg(target_os = "linux")]
    if profile == DeploymentProfile::CloudPod4vCpu
        && kernel_allows_pagemap_scan()
        && PoolingAllocationConfig::is_pagemap_scan_available()
    {
        pool.pagemap_scan(wasmtime::Enabled::Yes);
    }

    cfg.allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
    Engine::new(&cfg)
}

/// Parses a Linux kernel release string and checks whether it is in the verified `6.7..=6.12` window.
#[must_use]
pub fn kernel_release_allows_pagemap_scan(release: &str) -> bool {
    let mut it = release
        .trim()
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| s.parse::<u32>().ok());
    match (it.next(), it.next()) {
        (Some(maj), Some(min)) => (6, 7) <= (maj, min) && (maj, min) <= (6, 12),
        _ => false,
    }
}

/// Explicit Linux kernel gate for `PAGEMAP_SCAN`: strictly `6.7..=6.12` (disabled on 7.x).
#[cfg(target_os = "linux")]
#[must_use]
pub fn kernel_allows_pagemap_scan() -> bool {
    let Ok(rel) = std::fs::read_to_string("/proc/sys/kernel/osrelease") else {
        return false;
    };
    kernel_release_allows_pagemap_scan(&rel)
}

/// Spawns a single shared `1 ms` background epoch ticker driving both `HookEngine` and `BatchEngine`.
pub fn spawn_shared_epoch_ticker(
    hook_engine: &Engine,
    batch_engine: &Engine,
    stop: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    let hook_weak = hook_engine.weak();
    let batch_weak = batch_engine.weak();

    std::thread::Builder::new()
        .name("af-wasm-epoch".to_owned())
        .spawn(move || {
            let step = Duration::from_millis(EPOCH_TICK_MS);
            let mut next_tick = Instant::now() + step;
            while !stop.load(Ordering::Relaxed) {
                let now = Instant::now();
                if now < next_tick {
                    std::thread::sleep(next_tick - now);
                }
                next_tick += step;
                if Instant::now() > next_tick + Duration::from_millis(5) {
                    next_tick = Instant::now() + step;
                }
                let mut alive = false;
                if let Some(eng) = hook_weak.upgrade() {
                    eng.increment_epoch();
                    alive = true;
                }
                if let Some(eng) = batch_weak.upgrade() {
                    eng.increment_epoch();
                    alive = true;
                }
                if !alive {
                    break;
                }
            }
        })
}
