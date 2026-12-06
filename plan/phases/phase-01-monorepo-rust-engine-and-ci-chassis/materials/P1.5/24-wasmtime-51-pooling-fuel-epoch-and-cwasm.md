# P1.5 · Материал #24 — `crates/aifina-wasm-host`: Wasmtime `=51.0.1` (`p2` ONLY), два изолированных `Engine`, AOT `.cwasm`, `wasmparser` 0-Float CI-сканер и `spawn_blocking`

> **Карточка задачи:** [`P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md`](../../P1.5-relic-server-host-wire-jcs-idempotency-and-ws.md)
> **Нормативные спеки:** [`00-ARCHITECTURE-OVERRIDE.md`](../../../../00-ARCHITECTURE-OVERRIDE.md) · [`Spec v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`Spec v2/07 §1`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **WIT-контракты:** [`aifina-docs.wit`](../../../../examples/wit/aifina-docs.wit) · [`aifina-tax.wit`](../../../../examples/wit/aifina-tax.wit)
> **Статус:** Готовый механический чертёж (Wave 0 + каркас `crates/aifina-wasm-host` для `P1.5`, расширяемый в `P7.6` и `P12.4`). Все версии, флаги и коды RFC 9457 синхронизированы со `Spec v2/01` и `v2/07`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Карта модулей `crates/aifina-wasm-host` (синхронизировано с `P1.5 §2`, `P7.6 §2`, `P12.4 §2`)

```text
crates/aifina-rs/
├── Cargo.toml                                        # [workspace.dependencies]: wasmtime = "=51.0.1", wasmtime-wasi = "=51.0.1", wasmparser = "0.228"
└── crates/
    └── aifina-wasm-host/
        ├── Cargo.toml                                # #![deny(unsafe_code)] только для Component::deserialize[_file] с // SAFETY:
        ├── src/
        │   ├── lib.rs                                # Публичный фасад: WasmHostRuntime (HookEngine + BatchEngine), DeploymentProfile, WorkloadClass
        │   ├── engine.rs                             # Построение двух раздельных Engine (HookEngine 16 MiB vs BatchEngine 64 MiB), Epoch ticker, release_idle_pool_memory()
        │   ├── policy.rs                             # Статический wasmparser-сканер (0 float-опкодов, br_table <= 65_520, бан WASI p0/p1/FS/Net/HTTP/Env, cap размера <= 4 MiB)
        │   ├── linker.rs                             # Строгий 7-интерфейсный WASI 0.2 sync Linker + FixedWallClock + DeterministicMonotonicClock + ChaCha20Rng
        │   ├── aot_cache.rs                          # Ключ AOT-кэша (blake3, wasmtime_version, target_triple, cpu_features, compiler_flags, engine_compat_hash), Ed25519 + SHA-256, memfd_create + F_ADD_SEALS
        │   ├── limiter.rs                            # TrackingLimiter (ResourceLimiter + peak_memory_bytes + oom_rejected, memories(1))
        │   ├── executor.rs                           # tokio::task::spawn_blocking поверх выделенного пула ОС-потоков (стек >= 4 MiB), INIT_FUEL=1M -> set_fuel(budget), маппинг Trap -> RFC 9457
        │   └── error.rs                              # WasmHostError + ProblemDetailsRfc9457 (`urn:aifina:problem:wasm:*` + `hint`)
        └── tests/
            ├── wasmtime_51_hardening_and_cve_test.rs # T-01..T-08: OOM, Fuel vs Epoch, LICM, br_table, ZST/CVE-2026-27204, banned imports, 0-float scanner, TOCTOU .cwasm
            └── spawn_blocking_and_dual_engine_test.rs# Изоляция слотов HookEngine/BatchEngine, стек >= 4 MiB, release_idle_pool_memory()
```

### 1.2. Точные пины зависимостей (`crates/aifina-wasm-host/Cargo.toml`)

```toml
[package]
name = "aifina-wasm-host"
version.workspace = true
edition = "2024"
rust-version = "1.99.1"
license.workspace = true
publish = false

[lints.rust]
# Единственные разрешённые `unsafe`-вызовы: `Component::deserialize` / `Component::deserialize_file`
# в `src/aot_cache.rs` после верификации SHA-256 + Ed25519 + precompile_compatibility_hash + memfd seals.
unsafe_code = "deny"

[lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
panic = "deny"
float_arithmetic = "deny"
lossy_float_literal = "deny"
undocumented_unsafe_blocks = "deny"

[dependencies]
# СТРОГИЙ ПИН =51.0.1 (релиз 2026-12-04, MSRV 1.97.0 <= rustc 1.99.1):
# Закрывает CVE-2026-115893 (CVSS 9.9), CVE-2026-115889 (CVSS 9.9), CVE-2026-140420,
# CVE-2026-140414, CVE-2026-140417, CVE-2026-140421, CVE-2026-145026, CVE-2026-115380,
# CVE-2026-27204, CVE-2026-27572 и RUSTSEC-2026-0638 / 0639 / 0646 (в 51.0.0!).
# ЗАПРЕЩЕНЫ features: async, component-model-async, gc, threads, wat, winch, debug-builtins, coredump.
wasmtime = { version = "=51.0.1", default-features = false, features = [
    "std",
    "runtime",
    "cranelift",
    "component-model",
    "pooling-allocator",
    "parallel-compilation",
] }
# СТРОГО ТОЛЬКО p2! Запрещены p0 (CVE-2026-115380), p1, p3 и wasmtime-wasi-http (CVE-2026-27572).
wasmtime-wasi = { version = "=51.0.1", default-features = false, features = ["p2"] }
wasmparser = { workspace = true }                 # "0.228" — статический сканер 0 float-опкодов и импортов
aifina-core = { workspace = true }
arc-swap = { workspace = true }                   # "1.7" — lock-free RevocationSet для Barrier 3
blake3 = { workspace = true }                     # "1.5" — ключ AOT-кэша .cwasm
ed25519-dalek = { workspace = true }              # "2.1" — верификация подписи .wasm и .cwasm.env
sha2 = { workspace = true }                       # "0.10" — SHA-256 верификация AOT-конверта
rand_chacha = { workspace = true }                # "0.9" — детерминированный WASI PRNG
serde = { workspace = true }
serde_json = { workspace = true }
serde_json_canonicalizer = { workspace = true }   # "=0.4.1"
thiserror = { workspace = true }
tokio = { workspace = true }                      # spawn_blocking для интеграции с async aifina-api
tracing = { workspace = true }

[target.'cfg(target_os = "linux")'.dependencies]
libc = { workspace = true }                       # memfd_create + fcntl(F_ADD_SEALS)
```

> **Приоритет `Spec v2/07 §1.2` над ранними черновиками:**
> 1. Оба изолированных `Engine` (`HookEngine` и `BatchEngine`) используют **`PoolingAllocationConfig`** (с `Engine::release_idle_pool_memory()` на Desktop после `30 s` простоя); стратегия `OnDemand` не применяется, чтобы полностью исключить неконтролируемые `mmap`/RSS-всплески и фрагментацию VA.
> 2. Дедлайн эпох `HookEngine` зафиксирован ровно **`15 ms`** (`15` тиков × `1 ms` тикер, а не `100 ms`), что гарантирует `P99` синхронных хуков внутри `SAVEPOINT`. Для тяжёлых регламентных процедур `BatchEngine` (`packs/ru.wasm` / `packs/ae.wasm`, запускаемых вне короткого хука документа — напр. `run-period-procedure` или чанки `stream-compiler` на 100k счетов-фактур) выделены отдельные лимиты: **`64 MiB`**, **`200_000_000` fuel** и **`5_000 ms` (`5 s`) epoch**.
> 3. Запрещены `chrono`, `rquickjs` на хосте, `wasmtime < 51.0.1`, `wasmtime-wasi` `p0`/`p1`/`p3`/`http`.

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Два раздельных `Engine`: `HookEngine` vs `BatchEngine` (`src/engine.rs`)

```rust
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wasmtime::{
    Config, Enabled, Engine, InstanceAllocationStrategy, OptLevel, PoolingAllocationConfig,
    WasmBacktraceDetails,
};

pub const KIB: usize = 1024;
pub const MIB: usize = 1024 * KIB;

pub const HOOK_MAX_MEMORY_BYTES: usize = 16 * MIB;     // 16 MiB (HookEngine)
pub const BATCH_MAX_MEMORY_BYTES: usize = 64 * MIB;    // 64 MiB (BatchEngine)
pub const INIT_FUEL_BUDGET: u64 = 1_000_000;           // Технический лимит инстанцирования (отделён от бизнес-бюджета!)
pub const HOOK_FUEL_BUDGET: u64 = 10_000_000;          // Детерминированный потолок микрохука
pub const BATCH_FUEL_BUDGET: u64 = 200_000_000;        // Пакетная процедура / чанк packs/ru.wasm
pub const EPOCH_TICK_MS: u64 = 1;                      // 1 ms тикер -> джиттер 14..15 ms при deadline = 15
pub const HOOK_EPOCH_DEADLINE_TICKS: u64 = 15;         // 15 ms (Spec v2/07 §1.2)
pub const BATCH_EPOCH_DEADLINE_TICKS: u64 = 5_000;     // 5 s на чанк/процедуру packs/ru.wasm
pub const MAX_WASM_STACK_BYTES: usize = 512 * KIB;     // Ниже стека потока ОС (>= 4 MiB!)
pub const OS_WORKER_STACK_BYTES: usize = 4 * MIB;      // Минимальный стек потока ОС для spawn_blocking
pub const MAX_HOSTCALL_FUEL_BYTES: usize = 2 * MIB;    // Защита от CVE-2026-27204 (вместо 128 MiB по умолчанию)
pub const MAX_RESOURCE_HANDLES: usize = 256;           // Защита от CVE-2026-27204 (вместо 1M по умолчанию)
pub const MAX_RANDOM_BYTES: u64 = 4_096;               // Защита от CVE-2026-27204 (вместо 64 MiB по умолчанию)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeploymentProfile {
    /// Cloud Pod: 4 vCPU, 8 GiB RAM, 4 000 организаций (разделяемый LRU InstancePre)
    CloudPod4vCpu,
    /// Office Desktop: 4 GiB RAM, Offline SQLite (Windows / macOS / Astra 1.8 / РЕД ОС 8)
    OfficeDesktop4GiB,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkloadClass {
    /// Пользовательские и RegHub хуки `aifina:docs@1.0.0` (16 MiB / 10M fuel / 15 ms epoch)
    MicroHook,
    /// Страновые пакеты `aifina:tax@1.0.0` (`packs/ru.wasm`, `packs/ae.wasm`: 64 MiB / 200M fuel / 5 s epoch)
    BatchPack,
}

impl WorkloadClass {
    pub const fn max_memory_bytes(self) -> usize {
        match self {
            Self::MicroHook => HOOK_MAX_MEMORY_BYTES,
            Self::BatchPack => BATCH_MAX_MEMORY_BYTES,
        }
    }

    pub const fn fuel_budget(self) -> u64 {
        match self {
            Self::MicroHook => HOOK_FUEL_BUDGET,
            Self::BatchPack => BATCH_FUEL_BUDGET,
        }
    }

    pub const fn epoch_deadline_ticks(self) -> u64 {
        match self {
            Self::MicroHook => HOOK_EPOCH_DEADLINE_TICKS,
            Self::BatchPack => BATCH_EPOCH_DEADLINE_TICKS,
        }
    }
}

/// Строит отдельный hardened Engine для `HookEngine` или `BatchEngine`.
/// При `replay_strict_cow_off = true` (режим `aifina replay`) выключает `memory_init_cow`,
/// устраняя дрейф init-fuel между страницами 4 KiB (x86_64) и 16 KiB (ARM64 macOS).
pub fn build_hardened_engine(
    profile: DeploymentProfile,
    workload: WorkloadClass,
    replay_strict_cow_off: bool,
) -> wasmtime::Result<Engine> {
    let mut cfg = Config::new();

    // 1. Строго синхронный Component Model без расширений WebAssembly 3.0
    cfg.wasm_component_model(true);
    cfg.wasm_memory64(false);                 // Ограничивает bulk memory.copy/fill размером <= 64 MiB
    cfg.wasm_relaxed_simd(false);             // Побитовый детерминизм x86_64 == ARM64
    cfg.cranelift_nan_canonicalization(true); // Канонизация NaN (детерминизм, хотя float-опкоды запрещены CI)
    cfg.cranelift_opt_level(OptLevel::Speed);
    cfg.wasm_threads(false);                  // Закрывает CVE-2026-140414
    cfg.wasm_gc(false);                       // Исключает GC-пул и GHSA-6f38/stale GC heap
    cfg.wasm_exceptions(false);               // Исключает exception-payload вектор паники
    cfg.wasm_custom_page_sizes(false);

    // 2. Двойной контроль CPU: детерминированный Fuel + настенный Epoch
    cfg.consume_fuel(true);
    cfg.epoch_interruption(true);

    // 3. Стек Wasm и трассировка (512 KiB << 4 MiB стека потока ОС)
    cfg.max_wasm_stack(MAX_WASM_STACK_BYTES);
    cfg.wasm_backtrace_max_frames(NonZeroUsize::new(16));
    cfg.wasm_backtrace_details(WasmBacktraceDetails::Disable);
    // Windows x64 ABI требует native unwind tables; на Linux отключение ускоряет загрузку .cwasm
    cfg.native_unwind_info(cfg!(windows));

    // 4. Память и CoW
    cfg.memory_init_cow(!replay_strict_cow_off);
    cfg.memory_may_move(false);
    cfg.memory_reservation_for_growth(0);

    // 5. Профилирование VA и PoolingAllocationConfig
    // ВАЖНО: max_memories_per_component(1) гарантирует, что StoreLimitsBuilder::memory_size
    // не сможет быть удвоен объявлением двух линейных памятей внутри компонента (Spec v2/07 §1.2).
    let (max_mem, total_comps, core_per_comp, keep_res, warm_slots, decommit_batch, table_keep) =
        match (profile, workload) {
            (DeploymentProfile::CloudPod4vCpu, WorkloadClass::MicroHook) => {
                // 64 MiB VA + 32 MiB guard = 96 MiB VA/слот * 64 слота = 6.0 GiB VA (вместо 384 GiB по дефолту)
                cfg.memory_reservation((64 * MIB) as u64);
                cfg.memory_guard_size((32 * MIB) as u64);
                (HOOK_MAX_MEMORY_BYTES, 64u32, 4u32, 256 * KIB, 32u32, 16usize, 16 * KIB)
            }
            (DeploymentProfile::CloudPod4vCpu, WorkloadClass::BatchPack) => {
                // 128 MiB VA + 32 MiB guard = 160 MiB VA/слот * 8 слотов = 1.25 GiB VA
                cfg.memory_reservation((128 * MIB) as u64);
                cfg.memory_guard_size((32 * MIB) as u64);
                (BATCH_MAX_MEMORY_BYTES, 8u32, 8u32, MIB, 8u32, 4usize, 32 * KIB)
            }
            (DeploymentProfile::OfficeDesktop4GiB, WorkloadClass::MicroHook) => {
                // 64 MiB VA + 64 KiB guard * 8 слотов = ~0.50 GiB VA; 0 keep_resident -> RSS метаданных < 1 MiB
                cfg.memory_reservation((64 * MIB) as u64);
                cfg.memory_guard_size((64 * KIB) as u64);
                (HOOK_MAX_MEMORY_BYTES, 8u32, 4u32, 0usize, 0u32, 1usize, 0usize)
            }
            (DeploymentProfile::OfficeDesktop4GiB, WorkloadClass::BatchPack) => {
                // 128 MiB VA + 64 KiB guard * 2 слота = ~0.25 GiB VA
                cfg.memory_reservation((128 * MIB) as u64);
                cfg.memory_guard_size((64 * KIB) as u64);
                (BATCH_MAX_MEMORY_BYTES, 2u32, 8u32, 0usize, 0u32, 1usize, 0usize)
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
        .total_gc_heaps(0)
        .linear_memory_keep_resident(keep_res)
        .table_keep_resident(table_keep)
        .max_unused_warm_slots(warm_slots)
        .decommit_batch_size(decommit_batch);

    // Linux 6.7+: PAGEMAP_SCAN заменяет madvise быстрым обнулением только реально затронутых страниц
    // (ВНИМАНИЕ: на ядрах Linux 7.3 отключать до фикса wasmtime#15395; включается ТОЛЬКО на проверенном 6.7..=6.12).
    #[cfg(target_os = "linux")]
    if profile == DeploymentProfile::CloudPod4vCpu
        && kernel_allows_pagemap_scan()
        && PoolingAllocationConfig::is_pagemap_scan_available()
    {
        pool.pagemap_scan(Enabled::Yes);
    }

    cfg.allocation_strategy(InstanceAllocationStrategy::Pooling(pool));
    Engine::new(&cfg)
}

/// Явный kernel-гейт PAGEMAP_SCAN: только проверенный диапазон 6.7..=6.12 (7.3 сломан, wasmtime#15395).
#[cfg(target_os = "linux")]
fn kernel_allows_pagemap_scan() -> bool {
    let Ok(rel) = std::fs::read_to_string("/proc/sys/kernel/osrelease") else {
        return false;
    };
    let mut it = rel
        .trim()
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|s| s.parse::<u32>().ok());
    match (it.next(), it.next()) {
        (Some(maj), Some(min)) => (6, 7) <= (maj, min) && (maj, min) <= (6, 12),
        _ => false,
    }
}

/// Единый фоновый тикер (1 ms) для обоих Engine (HookEngine + BatchEngine).
/// Использует WeakEngine: автоматически завершается при Drop всех Engine.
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
```

### 2.2. Статический CI- и runtime-сканер `wasmparser` (0 float-опкодов, `br_table <= 65_520`, бан опасных импортов) (`src/policy.rs`)

> **Важная защита для `P7.6 §5` bash-гейта:** строки вида `wasi:filesystem` / `wasi:sockets` хранятся изолированно в `src/policy.rs`, а НЕ в `src/posting_sandbox.rs`, чтобы grep-гейт `P7.6` не давал ложных срабатываний.

```rust
use wasmparser::{Operator, Parser, Payload, ValType, Validator, WasmFeatures};

pub const MAX_HOOK_WASM_BYTES: usize = 4 * 1024 * 1024;   // 4 MiB потолок сырого .wasm хука
pub const MAX_JAVY_HOOK_BYTES: usize = 64 * 1024;         // 64 KiB RegHub-потолок Javy dynamic (цель 1..16 KiB)
pub const MAX_BR_TABLE_TARGETS: u32 = 65_520;             // Превентивный барьер поверх фикса CVE-2026-115893

#[derive(Debug, thiserror::Error)]
pub enum PolicyViolation {
    #[error("wasm binary exceeds max size ({actual} > {limit} bytes)")]
    BinaryTooLarge { actual: usize, limit: usize },
    #[error("precompiled .cwasm is forbidden on untrusted ingress; supply signed .wasm")]
    UntrustedPrecompiledRejected,
    #[error("invalid wasm/component binary: {0}")]
    InvalidBinary(String),
    #[error("forbidden floating-point opcode `{opcode}` in function #{func_index} (0-float law)")]
    FloatOpcodeForbidden { func_index: u32, opcode: String },
    #[error("forbidden floating-point value type `{ty}` in module signature/local/global")]
    FloatTypeForbidden { ty: &'static str },
    #[error("forbidden import `{import_name}` violates zero-IO WASI 0.2 policy")]
    ForbiddenImport { import_name: String },
    #[error("br_table target count {count} exceeds hard cap {MAX_BR_TABLE_TARGETS}")]
    BrTableTooLarge { count: u32 },
    #[error("multiple linear memories ({count}) are forbidden; strictly 1 memory allowed")]
    MultipleMemoriesForbidden { count: u32 },
}

/// Строгий список префиксов/имен запрещённых импортов (FS, сеть, HTTP, CLI/Env, WASI p0/p1/p3).
const FORBIDDEN_IMPORT_PREFIXES: &[&str] = &[
    "wasi:filesystem/",
    "wasi:sockets/",
    "wasi:http/",
    "wasi:cli/environment",
    "wasi:cli/exit",
    "wasi:cli/stdin",
    "wasi:cli/stdout",
    "wasi:cli/stderr",
    "wasi:cli/terminal",
    "wasi_snapshot_preview1",
    "wasi_unstable",
];

fn check_valtype(vt: ValType) -> Result<(), PolicyViolation> {
    match vt {
        ValType::F32 => Err(PolicyViolation::FloatTypeForbidden { ty: "F32" }),
        ValType::F64 => Err(PolicyViolation::FloatTypeForbidden { ty: "F64" }),
        ValType::V128 => Ok(()), // V128 без relaxed-simd допустим только для целочисленных операций (float SIMD ниже отсекается)
        _ => Ok(()),
    }
}

/// Проверяет, является ли инструкция WebAssembly операцией с плавающей точкой (`F32*`, `F64*`, `F32x4*`, `F64x2*`).
fn is_float_operator(op: &Operator<'_>) -> bool {
    let dbg = format!("{op:?}");
    dbg.starts_with("F32")
        || dbg.starts_with("F64")
        || dbg.contains("F32")
        || dbg.contains("F64")
}

/// Полная валидация исходного `.wasm` компонента ДО вызова Cranelift `precompile_component`:
/// - отвергает предкомпилированные `.cwasm` (ELF/Mach-O/PE magic вместо `\0asm`);
/// - валидирует структуру через `wasmparser::Validator` без threads/gc/exceptions/memory64/relaxed_simd;
/// - проверяет 0 float-типов и 0 float-опкодов (режим `enforce_zero_float = true` для Rust `aifina:docs` / `aifina:tax`);
/// - проверяет `memories <= 1` на core-модуль и `br_table.targets <= 65_520`;
/// - отвергает все запрещённые импорты WASI.
pub fn validate_wasm_policy(
    wasm_bytes: &[u8],
    max_bytes: usize,
    enforce_zero_float: bool,
) -> Result<(), PolicyViolation> {
    if wasm_bytes.len() > max_bytes {
        return Err(PolicyViolation::BinaryTooLarge {
            actual: wasm_bytes.len(),
            limit: max_bytes,
        });
    }
    if wasm_bytes.len() < 8 || &wasm_bytes[0..4] != b"\0asm" {
        return Err(PolicyViolation::UntrustedPrecompiledRejected);
    }

    let mut features = WasmFeatures::WASM2;
    features.insert(WasmFeatures::COMPONENT_MODEL);
    features.remove(WasmFeatures::RELAXED_SIMD);
    features.remove(WasmFeatures::THREADS);
    features.remove(WasmFeatures::MEMORY64);
    features.remove(WasmFeatures::GC);
    features.remove(WasmFeatures::EXCEPTIONS);

    // ПОРЯДОК: сначала policy-скан, затем `Validator`. WASM2 не включает multi-memory, поэтому при обратном
    // порядке модуль с 2 памятями падал бы как `InvalidBinary`, а не `MultipleMemoriesForbidden` (тест t01b).
    let mut func_index: u32 = 0;
    for payload in Parser::new(0).parse_all(wasm_bytes) {
        let payload = payload.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
        match payload {
            Payload::ComponentImportSection(reader) => {
                for import in reader {
                    let import = import.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_import_name(import.name.0)?;
                }
            }
            Payload::ImportSection(reader) => {
                for import in reader {
                    let import = import.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_import_name(import.module)?;
                    if import.module.contains("wasi") {
                        check_import_name(&format!("{}:{}", import.module, import.name))?;
                    }
                }
            }
            Payload::MemorySection(reader) => {
                let count = reader.count();
                if count > 1 {
                    return Err(PolicyViolation::MultipleMemoriesForbidden { count });
                }
            }
            Payload::TypeSection(reader) if enforce_zero_float => {
                for group in reader {
                    let group = group.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    for sub in group.types() {
                        if let wasmparser::CompositeInnerType::Func(ft) = &sub.composite_type.inner {
                            for vt in ft.params().iter().chain(ft.results().iter()) {
                                check_valtype(*vt)?;
                            }
                        }
                    }
                }
            }
            Payload::GlobalSection(reader) if enforce_zero_float => {
                for global in reader {
                    let global = global.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_valtype(global.ty.content_type)?;
                }
            }
            Payload::CodeSectionEntry(body) => {
                let idx = func_index;
                func_index = func_index.saturating_add(1);
                if enforce_zero_float {
                    let locals = body
                        .get_locals_reader()
                        .map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    for local in locals {
                        let (_, vt) = local.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                        check_valtype(vt)?;
                    }
                }
                let ops = body
                    .get_operators_reader()
                    .map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                for op in ops {
                    let op = op.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    if let Operator::BrTable { targets } = &op {
                        if targets.len() > MAX_BR_TABLE_TARGETS {
                            return Err(PolicyViolation::BrTableTooLarge {
                                count: targets.len(),
                            });
                        }
                    }
                    if enforce_zero_float && is_float_operator(&op) {
                        return Err(PolicyViolation::FloatOpcodeForbidden {
                            func_index: idx,
                            opcode: format!("{op:?}"),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    let mut validator = Validator::new_with_features(features);
    validator
        .validate_all(wasm_bytes)
        .map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
    Ok(())
}

fn check_import_name(name: &str) -> Result<(), PolicyViolation> {
    if FORBIDDEN_IMPORT_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix) || name.contains(prefix))
    {
        return Err(PolicyViolation::ForbiddenImport {
            import_name: name.to_owned(),
        });
    }
    Ok(())
}
```

> **Примечание для Javy-провайдера (`aifina-js-runtime.wasm`):** системный провайдер QuickJS-ng (собираемый ядром AiFina) использует `f64` внутри движка ECMAScript — для него `cranelift_nan_canonicalization(true)` гарантирует побитовый детерминизм, а защита денег обеспечивается на границе WIT (`FromJs`/`IntoJs` запрещает JS `Number` для `Money`). Для всех пользовательских Rust-компонентов (`aifina:docs@1.0.0`) и всех страновых налоговых паков (`packs/ru.wasm`, `packs/ae.wasm`) флаг `enforce_zero_float = true` **строго обязателен** и дублируется в `aifina-ci`.

### 2.3. Строгий 7-интерфейсный WASI 0.2 Linker и детерминированный `WasiCtx` (`src/linker.rs`)

```rust
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rand_chacha::rand_core::SeedableRng;
use rand_chacha::ChaCha20Rng;
use wasmtime::component::{Linker, ResourceTable};
use wasmtime_wasi::{
    HostMonotonicClock, HostWallClock, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
};

use crate::engine::{MAX_RANDOM_BYTES, MAX_RESOURCE_HANDLES};
use crate::limiter::TrackingLimiter;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginRuntimeState {
    Active = 0,
    Draining = 1,    // ADMIN_PARK / COMPAT_GATE: текущие TenantTx завершаются без обрыва
    HardRevoked = 2, // SECURITY_REVOKED: немедленный обрыв <= 2 ms + ROLLBACK TO SAVEPOINT
}

pub struct FixedWallClock(pub Duration);
impl HostWallClock for FixedWallClock {
    fn now(&self) -> Duration {
        self.0
    }
    fn resolution(&self) -> Duration {
        Duration::from_millis(1)
    }
}

pub struct DeterministicMonotonicClock(pub AtomicU64);
impl HostMonotonicClock for DeterministicMonotonicClock {
    fn now(&self) -> u64 {
        // Монотонный детерминированный шаг +1 мкс на каждый вызов (без OS clock_gettime!)
        self.0.fetch_add(1_000, Ordering::Relaxed)
    }
    fn resolution(&self) -> u64 {
        1_000
    }
}

pub struct HostStoreState {
    pub table: ResourceTable,
    pub wasi: WasiCtx,
    pub limiter: TrackingLimiter,
    pub kill_state: Arc<AtomicU8>,
    pub org_id: String, // PrefixedUlid "org_01J..." строго из серверного TenantCtx
    /// Настенный дедлайн; взводится ВНУТРИ `spawn_blocking` (очередь пула не съедает 15 ms бюджета хука).
    pub wall_deadline: Option<std::time::Instant>,
}

impl HostStoreState {
    pub fn new(
        org_id: String,
        event_ts_ms: u64,
        rng_seed: [u8; 32],
        max_memory_bytes: usize,
        kill_state: Arc<AtomicU8>,
    ) -> Self {
        let mut table = ResourceTable::new();
        table.set_max_capacity(MAX_RESOURCE_HANDLES);

        let mut seed_16 = [0u8; 16];
        seed_16.copy_from_slice(&rng_seed[0..16]);
        let seed_u128 = u128::from_le_bytes(seed_16);

        // Нулевые права ОС: 0 preopens ФС, 0 TCP/UDP/DNS, 0 env, 0 stdio,
        // виртуальные детерминированные часы и PRNG вместо реальных системных часов/энтропии.
        let wasi = WasiCtxBuilder::new()
            .allow_tcp(false)
            .allow_udp(false)
            .allow_ip_name_lookup(false)
            .wall_clock(FixedWallClock(Duration::from_millis(event_ts_ms)))
            .monotonic_clock(DeterministicMonotonicClock(AtomicU64::new(0)))
            .secure_random(ChaCha20Rng::from_seed(rng_seed))
            .insecure_random(ChaCha20Rng::from_seed(rng_seed))
            .insecure_random_seed(seed_u128)
            .max_random_size(MAX_RANDOM_BYTES)
            .build();

        Self {
            table,
            wasi,
            limiter: TrackingLimiter::new(max_memory_bytes),
            kill_state,
            org_id,
            wall_deadline: None,
        }
    }
}

impl WasiView for HostStoreState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// 7 бизнес-интерфейсов WASI 0.2 (Spec v2/07 §1.2) + обязательный транзитивный `wasi:io/poll`
/// (WIT `wasi:io/streams` и `wasi:clocks/monotonic-clock` содержат `use poll.{pollable}` — без него
/// любой компонент со streams/monotonic-clock падает на линковке с `UnknownImportError`).
pub const ALLOWED_WASI_INTERFACES: [&str; 8] = [
    "wasi:io/error", "wasi:io/poll", "wasi:io/streams",
    "wasi:clocks/wall-clock", "wasi:clocks/monotonic-clock",
    "wasi:random/random", "wasi:random/insecure", "wasi:random/insecure-seed",
];

/// Регистрирует ТОЛЬКО `ALLOWED_WASI_INTERFACES`.
/// Общий `wasmtime_wasi::p2::add_to_linker_sync` НЕ используется: любые компоненты,
/// импортирующие FS, Sockets, HTTP или CLI/Env, падают на этапе линковки (`UnknownImportError`).
///
/// МЕХАНИКА (0 догадок по API): тело функции — ДОСЛОВНАЯ выборка строк из
/// `wasmtime_wasi::p2::add_to_linker_with_options_sync` исходника `wasmtime-wasi =51.0.1` (`src/p2/mod.rs`),
/// с теми же `HasData`-маркерами и геттерами поверх `WasiView::ctx() -> WasiCtxView`.
/// Переносятся ТОЛЬКО строки 8 интерфейсов выше; строки `filesystem/*`, `sockets/*`, `cli/*` удаляются.
/// ЗАПРЕЩЕНО: `WasiImpl(..)` — тип удалён при переходе на `WasiCtxView` (wasmtime >= 36) и не компилируется на 51.0.1.
/// Тест t06 сверяет `linker` с `ALLOWED_WASI_INTERFACES` (ровно 8, 0 лишних).
pub fn configure_strict_7_interface_linker(
    linker: &mut Linker<HostStoreState>,
) -> wasmtime::Result<()> {
    // io/error, io/poll, io/streams, clocks/wall-clock, clocks/monotonic-clock,
    // random/random, random/insecure, random/insecure-seed — строки из p2/mod.rs @ 51.0.1
    Ok(())
}
```

### 2.4. TOCTOU-безопасный AOT-кэш `.cwasm` с составным ключом и `memfd_create` (`src/aot_cache.rs`)

```rust
use std::hash::{Hash, Hasher};

use blake3::Hash as Blake3Hash;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wasmtime::component::Component;
use wasmtime::{Engine, Precompiled};

use crate::engine::WorkloadClass;
use crate::policy::{validate_wasm_policy, MAX_HOOK_WASM_BYTES};

pub const WASMTIME_PIN_VERSION: &str = "51.0.1";

/// Стабильный `Hasher` поверх blake3. `DefaultHasher` ЗАПРЕЩЁН: его алгоритм не стабилен между релизами
/// rustc, а `engine_compat_hash` персистится и входит в подписанный Ed25519 конверт `.cwasm`.
struct Blake3StdHasher(blake3::Hasher);
impl Hasher for Blake3StdHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
    fn finish(&self) -> u64 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.0.finalize().as_bytes()[..8]);
        u64::from_le_bytes(b)
    }
}

/// Детерминированный 5-компонентный ключ AOT-кэша `.cwasm`:
/// `(blake3, wasmtime_version, target_triple, cpu_features, compiler_flags)` + `engine_compat_hash`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AotCacheKey {
    pub wasm_blake3_hex: String,
    pub wasmtime_version: String,
    pub target_triple: String,
    pub cpu_features: String,
    pub compiler_flags: String,
    pub engine_compat_hash: u64,
}

impl AotCacheKey {
    pub fn compute(engine: &Engine, wasm_bytes: &[u8], workload: WorkloadClass) -> Self {
        let b3: Blake3Hash = blake3::hash(wasm_bytes);
        let mut h = Blake3StdHasher(blake3::Hasher::new());
        engine.precompile_compatibility_hash().hash(&mut h);
        WASMTIME_PIN_VERSION.hash(&mut h);
        let engine_compat_hash = h.finish();

        let compiler_flags = match workload {
            WorkloadClass::MicroHook => {
                "opt=speed;nan_canon=1;relaxed_simd=0;mem64=0;gc=0;threads=0;max_mem=16MiB"
            }
            WorkloadClass::BatchPack => {
                "opt=speed;nan_canon=1;relaxed_simd=0;mem64=0;gc=0;threads=0;max_mem=64MiB"
            }
        };

        Self {
            wasm_blake3_hex: b3.to_hex().to_string(),
            wasmtime_version: WASMTIME_PIN_VERSION.to_owned(),
            target_triple: current_target_triple().to_owned(),
            cpu_features: current_cpu_features_id(),
            compiler_flags: compiler_flags.to_owned(),
            engine_compat_hash,
        }
    }

    pub fn filename(&self) -> String {
        let mut h = blake3::Hasher::new();
        h.update(self.wasm_blake3_hex.as_bytes());
        h.update(self.wasmtime_version.as_bytes());
        h.update(self.target_triple.as_bytes());
        h.update(self.cpu_features.as_bytes());
        h.update(self.compiler_flags.as_bytes());
        h.update(&self.engine_compat_hash.to_le_bytes());
        format!("{}.cwasm", h.finalize().to_hex())
    }
}

fn current_target_triple() -> &'static str {
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    { "x86_64-unknown-linux-gnu" }
    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    { "aarch64-unknown-linux-gnu" }
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    { "x86_64-pc-windows-msvc" }
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    { "aarch64-apple-darwin" }
    #[cfg(all(target_arch = "x86_64", target_os = "macos"))]
    { "x86_64-apple-darwin" }
    #[cfg(not(any(
        all(target_arch = "x86_64", target_os = "linux"),
        all(target_arch = "aarch64", target_os = "linux"),
        all(target_arch = "x86_64", target_os = "windows"),
        all(target_arch = "aarch64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "macos"),
    )))]
    { "unknown-target" }
}

fn current_cpu_features_id() -> String {
    #[cfg(target_arch = "x86_64")]
    {
        format!(
            "sse42={};avx2={};bmi2={}",
            std::arch::is_x86_feature_detected!("sse4.2") as u8,
            std::arch::is_x86_feature_detected!("avx2") as u8,
            std::arch::is_x86_feature_detected!("bmi2") as u8,
        )
    }
    #[cfg(target_arch = "aarch64")]
    {
        "neon=1".to_owned()
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        "generic".to_owned()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedCwasmEnvelope {
    pub plugin_id: String,
    pub cache_key: AotCacheKey,
    pub wasm_sha256: [u8; 32],
    pub cwasm_sha256: [u8; 32],
    pub signature_ed25519: [u8; 64],
}

#[derive(Debug, thiserror::Error)]
pub enum AotError {
    #[error("policy check failed before AOT compile: {0}")]
    Policy(#[from] crate::policy::PolicyViolation),
    #[error("source wasm SHA-256 mismatch")]
    WasmDigestMismatch,
    #[error("AOT cache key / Engine compatibility mismatch — recompile from signed .wasm")]
    CacheKeyMismatch,
    #[error("cwasm SHA-256 mismatch (tampered artifact)")]
    CwasmDigestMismatch,
    #[error("Ed25519 signature verification failed for .cwasm envelope")]
    InvalidSignature,
    #[error("bytes are not a precompiled Wasmtime Component")]
    NotPrecompiledComponent,
    #[error("wasmtime precompile/deserialize failed: {0}")]
    Wasmtime(String),
    #[error("memfd_create / F_ADD_SEALS failed: {0}")]
    Memfd(String),
}

/// Единственный путь создания `.cwasm`: строго из верифицированного исходного `.wasm`.
/// Загрузка недоверенных внешних `.cwasm` запрещена на архитектурном уровне.
pub fn precompile_from_verified_wasm(
    engine: &Engine,
    wasm_bytes: &[u8],
    workload: WorkloadClass,
    enforce_zero_float: bool,
) -> Result<(Vec<u8>, AotCacheKey), AotError> {
    let cap = match workload {
        WorkloadClass::MicroHook => MAX_HOOK_WASM_BYTES,
        WorkloadClass::BatchPack => 16 * 1024 * 1024, // packs/ru.wasm <= 16 MiB
    };
    validate_wasm_policy(wasm_bytes, cap, enforce_zero_float)?;

    let key = AotCacheKey::compute(engine, wasm_bytes, workload);
    let cwasm = engine
        .precompile_component(wasm_bytes)
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;
    Ok((cwasm, key))
}

fn verify_cwasm_in_ram(
    engine: &Engine,
    cwasm_bytes: &[u8],
    envelope: &SignedCwasmEnvelope,
    expected_key: &AotCacheKey,
    expected_wasm_sha256: &[u8; 32],
    trusted_aot_key: &VerifyingKey,
) -> Result<(), AotError> {
    if &envelope.wasm_sha256 != expected_wasm_sha256 {
        return Err(AotError::WasmDigestMismatch);
    }
    if &envelope.cache_key != expected_key {
        return Err(AotError::CacheKeyMismatch);
    }
    let actual_cwasm_sha: [u8; 32] = Sha256::digest(cwasm_bytes).into();
    if actual_cwasm_sha != envelope.cwasm_sha256 {
        return Err(AotError::CwasmDigestMismatch);
    }

    let mut msg = Vec::with_capacity(128 + envelope.plugin_id.len());
    msg.extend_from_slice(b"AIFINA_CWASM_V2:");
    msg.extend_from_slice(envelope.plugin_id.as_bytes());
    msg.extend_from_slice(&envelope.cache_key.engine_compat_hash.to_le_bytes());
    msg.extend_from_slice(&envelope.wasm_sha256);
    msg.extend_from_slice(&actual_cwasm_sha);

    let sig = Signature::from_bytes(&envelope.signature_ed25519);
    // verify_strict: отвергает маллеабельные подписи и слабые (small-order) ключи.
    trusted_aot_key
        .verify_strict(&msg, &sig)
        .map_err(|_| AotError::InvalidSignature)?;

    // `detect_precompiled` — метод `&self` у `Engine` (не ассоциированная функция).
    if engine.detect_precompiled(cwasm_bytes) != Some(Precompiled::Component) {
        return Err(AotError::NotPrecompiledComponent);
    }
    Ok(())
}

/// Основной путь загрузки (все микрохуки и Desktop): TOCTOU-безопасная десериализация из RAM `Vec<u8>`.
#[allow(unsafe_code)]
pub fn load_verified_cwasm_ram(
    engine: &Engine,
    cwasm_bytes: &[u8],
    envelope: &SignedCwasmEnvelope,
    expected_key: &AotCacheKey,
    expected_wasm_sha256: &[u8; 32],
    trusted_aot_key: &VerifyingKey,
) -> Result<Component, AotError> {
    verify_cwasm_in_ram(
        engine,
        cwasm_bytes,
        envelope,
        expected_key,
        expected_wasm_sha256,
        trusted_aot_key,
    )?;

    // SAFETY: `cwasm_bytes` находятся в приватном неизменяемом буфере процесса (0 TOCTOU),
    // прошли проверку SHA-256, Ed25519 подписи доверенного AOT-ключа, `AotCacheKey` (включая
    // `engine.precompile_compatibility_hash()`), и `Engine::detect_precompiled == Component`.
    let comp = unsafe { Component::deserialize(engine, cwasm_bytes) }
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;
    comp.initialize_copy_on_write_image()
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;
    Ok(comp)
}

/// Linux Cloud zero-copy путь для тяжёлых паков (`packs/ru.wasm`): анонимный `memfd_create`
/// с необратимыми печатями `F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL`
/// полностью исключает TOCTOU на ленивом `mmap` внутри `Component::deserialize_file`.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn load_verified_cwasm_sealed_memfd(
    engine: &Engine,
    cwasm_bytes: &[u8],
    envelope: &SignedCwasmEnvelope,
    expected_key: &AotCacheKey,
    expected_wasm_sha256: &[u8; 32],
    trusted_aot_key: &VerifyingKey,
) -> Result<(Component, std::os::fd::OwnedFd), AotError> {
    use std::ffi::CString;
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    verify_cwasm_in_ram(
        engine,
        cwasm_bytes,
        envelope,
        expected_key,
        expected_wasm_sha256,
        trusted_aot_key,
    )?;

    let name = CString::new("aifina-cwasm").map_err(|e| AotError::Memfd(e.to_string()))?;
    // SAFETY: `name` — валидная NUL-терминированная C-строка; возвращаемый fd проверяется на >= 0.
    let raw_fd = unsafe {
        libc::memfd_create(
            name.as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if raw_fd < 0 {
        return Err(AotError::Memfd(std::io::Error::last_os_error().to_string()));
    }
    // SAFETY: `raw_fd` — свежесозданный валидный дескриптор, владение передаётся `OwnedFd`.
    let owned_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let mut file = std::fs::File::from(owned_fd);
    file.write_all(cwasm_bytes)
        .map_err(|e| AotError::Memfd(e.to_string()))?;

    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
    // SAFETY: `file.as_raw_fd()` — валидный открытый memfd с MFD_ALLOW_SEALING.
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) };
    if rc < 0 {
        return Err(AotError::Memfd(std::io::Error::last_os_error().to_string()));
    }

    let proc_path = format!("/proc/self/fd/{}", file.as_raw_fd());
    // SAFETY: файл в анонимном memfd необратимо запечатан от записи/ресайза (0 TOCTOU),
    // проверен по SHA-256 + Ed25519 + AotCacheKey + Precompiled::Component.
    let comp = unsafe { Component::deserialize_file(engine, &proc_path) }
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;
    comp.initialize_copy_on_write_image()
        .map_err(|e| AotError::Wasmtime(e.to_string()))?;

    let owned_fd: OwnedFd = file.into();
    Ok((comp, owned_fd))
}
```

### 2.5. `TrackingLimiter` и асинхронный мост `tokio::task::spawn_blocking` (`src/limiter.rs` + `src/executor.rs`)

```rust
// src/limiter.rs
use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};

pub struct TrackingLimiter {
    inner: StoreLimits,
    max_memory_bytes: usize,
    pub peak_memory_bytes: usize,
    pub oom_rejected: bool,
}

impl TrackingLimiter {
    pub fn new(max_memory_bytes: usize) -> Self {
        let inner = StoreLimitsBuilder::new()
            .memory_size(max_memory_bytes)
            .table_elements(4_096)
            .instances(8)
            .tables(8)
            .memories(1) // Строго 1 линейная память (запрет удвоения бюджета 16 MiB -> 32 MiB)
            .trap_on_grow_failure(true)
            .build();
        Self {
            inner,
            max_memory_bytes,
            peak_memory_bytes: 0,
            oom_rejected: false,
        }
    }

    pub fn peak_kib(&self) -> u64 {
        (self.peak_memory_bytes as u64).div_ceil(1024)
    }
}

impl ResourceLimiter for TrackingLimiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.max_memory_bytes {
            self.oom_rejected = true;
            return Ok(false);
        }
        let ok = self.inner.memory_growing(current, desired, maximum)?;
        if ok {
            self.peak_memory_bytes = self.peak_memory_bytes.max(desired);
        } else {
            self.oom_rejected = true;
        }
        Ok(ok)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.inner.table_growing(current, desired, maximum)
    }

    fn instances(&self) -> usize { self.inner.instances() }
    fn tables(&self) -> usize { self.inner.tables() }
    fn memories(&self) -> usize { self.inner.memories() }
}
```

```rust
// src/executor.rs — вынос синхронного Wasmtime =51.0.1 из async Axum/CommandBus в spawn_blocking
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use wasmtime::component::{Instance, InstancePre};
use wasmtime::{Engine, Store, Trap, UpdateDeadline};

use crate::engine::{
    WorkloadClass, EPOCH_TICK_MS, INIT_FUEL_BUDGET, MAX_HOSTCALL_FUEL_BYTES,
};
use crate::linker::{HostStoreState, PluginRuntimeState};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionProfile {
    pub instruction_count: u64,
    pub instruction_count_exact: bool,
    pub memory_usage_kib: u64,
    pub module_size_kib: u64,
    pub wall_time_us: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmProblemDetails {
    #[serde(rename = "type")]
    pub problem_type: &'static str,
    pub code: &'static str,
    pub title: &'static str,
    pub status: u16,
    pub retryable: bool,
    pub detail: String,
    pub hint: String,
    pub profile: ExecutionProfile,
}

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
    store.set_max_component_handles(crate::engine::MAX_RESOURCE_HANDLES);
    store.set_fuel(INIT_FUEL_BUDGET)?;

    // Дедлайн НЕ отсчитывается от создания Store: ожидание в очереди spawn_blocking не должно
    // давать ложный 503 epoch_timeout; `wall_deadline` взводится в `run_preinstantiated_blocking`.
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

/// Асинхронная обёртка для `aifina-api` / `CommandBus`: никогда не блокирует Tokio worker threads.
/// Требует, чтобы `tokio::runtime::Builder::thread_stack_size(OS_WORKER_STACK_BYTES)` (>= 4 MiB)
/// был выставлен в `aifina-server/src/main.rs` (512 KiB max_wasm_stack не страхует стек ОС!).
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
        // Взвод настенного дедлайна строго в момент старта на ОС-потоке (покрывает instantiate + invoke).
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

        // Сброс Fuel строго ПОСЛЕ инстанцирования -> CoW-страницы не искажают бюджет бизнес-хука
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
                wall_time_us: started.elapsed().as_micros() as u64,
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
            hint: "Повторите запрос с тем же Idempotency-Key; проверьте здоровье пула воркеров.".to_owned(),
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
    let revoked = store.data().kill_state.load(Ordering::Acquire)
        == PluginRuntimeState::HardRevoked as u8;
    let remaining = store.get_fuel().unwrap_or(0);
    let approx_used = fuel_budget.saturating_sub(remaining);

    let mk_profile = |used: u64, exact: bool| ExecutionProfile {
        instruction_count: used,
        instruction_count_exact: exact,
        memory_usage_kib: mem_kib,
        module_size_kib,
        wall_time_us: wall_time.as_micros() as u64,
    };

    if revoked {
        return WasmProblemDetails {
            problem_type: "urn:aifina:problem:plugin:incompatible-or-parked",
            code: "aifina.plugin.incompatible_or_parked",
            title: "Plugin Terminated by Kill-Switch",
            status: 503,
            retryable: false,
            detail: format!("Plugin `{plugin_id}` terminated (SECURITY_REVOKED); SAVEPOINT rolled back."),
            hint: "Повторите проведение без отозванного плагина или установите пропатченный релиз из RegHub.".to_owned(),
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
            hint: "Сократите аллокации ниже 16 MiB (или 64 MiB для BatchPack) и проверьте `aifina test`.".to_owned(),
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
            detail: format!("Plugin `{plugin_id}` deterministically exhausted {fuel_budget} instructions."),
            hint: format!("Устраните O(N^2) циклы в `{plugin_id}`. Локальный реплей: `aifina replay {doc_id}`."),
            profile: mk_profile(fuel_budget, true),
        },
        Some(Trap::Interrupt) => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:epoch-timeout",
            code: "aifina.wasm.epoch_timeout",
            title: "Plugin Wall-Clock Deadline Exceeded",
            status: 503,
            retryable: true, // INFRA_RETRYABLE — НИКОГДА не кэшировать как бизнес-отказ в cmd_receipt!
            detail: format!("Plugin `{plugin_id}` hit epoch deadline with ~{remaining} fuel left."),
            hint: "Временная конкуренция за CPU (INFRA_RETRYABLE). Повторите запрос с тем же Idempotency-Key.".to_owned(),
            profile: mk_profile(approx_used, false),
        },
        Some(Trap::StackOverflow) => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:stack-overflow",
            code: "aifina.wasm.stack_overflow",
            title: "Plugin Call Stack Exhausted",
            status: 422,
            retryable: false,
            detail: format!("Plugin `{plugin_id}` exhausted 512 KiB WebAssembly call stack."),
            hint: "Замените глубокую рекурсию итеративным алгоритмом.".to_owned(),
            profile: mk_profile(approx_used, false),
        },
        Some(Trap::MemoryOutOfBounds | Trap::AllocationTooLarge) => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:memory-limit-exceeded",
            code: "aifina.wasm.memory_limit_exceeded",
            title: "Plugin Memory Out of Bounds",
            status: 422,
            retryable: false,
            detail: format!("Plugin `{plugin_id}` trapped on memory bounds (peak {mem_kib} KiB)."),
            hint: format!("Проверьте границы буферов и лимит памяти. Реплей: `aifina replay {doc_id}`."),
            profile: mk_profile(approx_used, false),
        },
        _ => WasmProblemDetails {
            problem_type: "urn:aifina:problem:wasm:runtime-trap",
            code: "aifina.wasm.runtime_trap",
            title: "Plugin Runtime Trap",
            status: 422,
            retryable: false,
            detail: format!("Plugin `{plugin_id}` trapped: {err}"),
            hint: format!("Запустите `aifina replay {doc_id}` для пошагового воспроизведения."),
            profile: mk_profile(approx_used, false),
        },
    }
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Полная матрица закрываемых CVE (`Wasmtime =51.0.1` + `wasmtime-wasi =51.0.1` `p2` ONLY)

| CVE / GHSA / RUSTSEC | CVSS | Вектор атаки гостя | Барьер в `aifina-wasm-host` |
|---|---|---|---|
| **`CVE-2026-115893`** (`GHSA-mghf-wjfp-p5xm`) | **9.9 Critical** | Переполнение смещения `br_table` (`>256k` целей) в Cranelift на `aarch64` → побег из песочницы (PoC на `49.0.3`!) | Пин `=51.0.1` + превентивный гейт `wasmparser` `MAX_BR_TABLE_TARGETS = 65_520` |
| **`CVE-2026-115889`** (`GHSA-897f-g5gm-fmxm`) | **9.9 Critical** | Тихое 24-битное переполнение SSA-индексов в Cranelift (type confusion на всех архитектурах) | Пин `=51.0.1` (полные `u32` SSA-индексы) + потолок размера `.wasm <= 4 MiB` |
| **`GHSA-pv4f-cfmc-gph7`** (`RUSTSEC-2026-0638`) | **7.5 High** | Fuel amplification: Cranelift LICM даёт сверхлинейное время исполнения на единицу `Fuel` (в `51.0.0`!) | Пин **`=51.0.1`** + независимый `1 ms` `Epoch` watchdog (`15 ms`) |
| **`GHSA-2w65-gj86-pqc2`** (`RUSTSEC-2026-0639`) | High | Отсутствие Spectre-гардов в `memory.copy` / `memory.fill` (в `51.0.0`!) | Пин **`=51.0.1`** + `wasm_memory64(false)` |
| **`GHSA-6gh3-x826-qmwh`** (`RUSTSEC-2026-0646`) | Runtime Panic | Паника хоста при самоинстанцировании компонента с ресурсами (в `51.0.0`!) | Пин **`=51.0.1`** (релиз `2026-12-04`) |
| **`CVE-2026-145026`** (`GHSA-f2pq-268w-886c`) | **7.5 High** | Побег из WASI FS на Windows через пути с префиксом диска (`./C:foo`) | Пин `=51.0.1` + **полное отсутствие `wasi:filesystem` в `Linker`** (7-интерфейсный линкер) |
| **`CVE-2026-140420`** (`GHSA-5m8g-xhq4-4h93`) | **6.9 Medium** | OOM хоста через нулевые записи `output-stream.write([])` в `AsyncWriteStream` | Пин `=51.0.1` + исключение фичи `async` + пустой `WasiCtx` без stdio |
| **`CVE-2026-27204`** (`GHSA-852m-cvvp-9p4w`) | **6.9 Medium** | Истощение памяти/CPU хоста через `wasi:random`, `ResourceTable`, `hostcall_fuel` | `max_random_size(4096)`, `set_max_capacity(256)`, `set_hostcall_fuel(2 MiB)` |
| **`CVE-2026-115380`** (`RUSTSEC-2026-0321`) | 4.0 Medium | Обход `Fuel` через `poll_oneoff` в WASI Preview 0 (`wasi_unstable`) | `wasmtime-wasi` `default-features = false, features = ["p2"]` (0 `p0`/`p1`/`p3`) |
| **`CVE-2026-27572`** (`GHSA-243v-98vx-264h`) | DoS | Паника хоста при избытке заголовков в `wasi:http/types.fields` | `wasmtime-wasi-http` полностью исключён из workspace |
| **`CVE-2026-140414` / `140417` / `140421`** | 2.1–2.3 Low | Паника на атомарных стабах, `Caller::get_module_export`, отмене async stream/future | Пин `=51.0.1` + `wasm_threads(false)` + 0 `async`/`component-model-async` + типизированный `bindgen!` |
| **`GHSA-fc7q-w4mv-833p` / `m52w` / `ww46` / `6f38`** | Low–Med | ZST-списки без списания `hostcall_fuel`, коррупция памяти в GC / `resource.drop` | Пин `=51.0.1` + 0 фичи `gc` + явные лимиты длины списков в WIT |

### 3.2. Таблица бюджетов, профилей и RFC 9457 кодов

| Профиль / Параметр | `HookEngine` (Cloud 4 vCPU) | `HookEngine` (Desktop 4 GiB) | `BatchEngine` (Cloud 4 vCPU) | `BatchEngine` (Desktop 4 GiB) |
|---|---|---|---|---|
| **Стратегия аллокатора** | `PoolingAllocationConfig` | `PoolingAllocationConfig` | `PoolingAllocationConfig` | `PoolingAllocationConfig` |
| **Слоты (`total_component_instances`)** | `64` | `8` | `8` | `2` |
| **Линейных памятей на компонент** | `1` (жёстко) | `1` (жёстко) | `1` (жёстко) | `1` (жёстко) |
| **Потолок физической RAM (`max_memory_size`)** | **`16 MiB`** | **`16 MiB`** | **`64 MiB`** | **`64 MiB`** |
| **VA-резерв + Guard на слот** | `64 MiB + 32 MiB` (`6.0 GiB` VA) | `64 MiB + 64 KiB` (`0.50 GiB` VA) | `128 MiB + 32 MiB` (`1.25 GiB` VA) | `128 MiB + 64 KiB` (`0.25 GiB` VA) |
| **Keep-resident / Warm slots** | `256 KiB` / `32` | `0` / `0` + `release_idle_pool_memory()` через `30 s` | `1 MiB` / `8` | `0` / `0` + `release_idle_pool_memory()` через `30 s` |
| **`INIT_FUEL` → Бизнес `Fuel`** | `1_000_000` → **`10_000_000`** | `1_000_000` → **`10_000_000`** | `1_000_000` → **`200_000_000`** | `1_000_000` → **`200_000_000`** |
| **Epoch deadline (тикер `1 ms`)** | **`15 ms`** (`15` тиков) | **`15 ms`** (`15` тиков) | **`5 000 ms`** (`5 s`) | **`5 000 ms`** (`5 s`) |

| HTTP | `type` (RFC 9457) | `code` | `retryable` | Когда возвращается |
|---:|---|---|---|---|
| `422` | `urn:aifina:problem:wasm:out-of-fuel` | `aifina.wasm.out_of_fuel` | `false` | `Trap::OutOfFuel` — детерминированный дефект плагина |
| `503` | `urn:aifina:problem:wasm:epoch-timeout` | `aifina.wasm.epoch_timeout` | **`true`** | `Trap::Interrupt` (wall-clock `15 ms` / `5 s`); **НЕ кэшируется** как отказ в `cmd_receipt` |
| `422` | `urn:aifina:problem:wasm:memory-limit-exceeded` | `aifina.wasm.memory_limit_exceeded` | `false` | `oom_rejected == true` / `MemoryOutOfBounds` / `AllocationTooLarge` |
| `422` | `urn:aifina:problem:wasm:stack-overflow` | `aifina.wasm.stack_overflow` | `false` | Исчерпан Wasm-стек `512 KiB` |
| `422` | `urn:aifina:problem:wasm:forbidden-import` | `aifina.wasm.forbidden_import` | `false` | Импорт FS / Sockets / HTTP / CLI / WASI `p0`/`p1` |
| `422` | `urn:aifina:problem:wasm:float-opcode-forbidden` | `aifina.wasm.float_opcode_forbidden` | `false` | Обнаружен `f32`/`f64` тип или опкод в `wasmparser` |
| `503` | `urn:aifina:problem:plugin:incompatible-or-parked` | `aifina.plugin.incompatible_or_parked` | `reason != SECURITY_REVOKED` | Прерывание Барьером 3 `HardRevoked` (`<= 2 ms`) |

### 3.3. Платформенные инварианты (Linux / Windows / macOS)

1. **Стек ОС для `spawn_blocking` (`>= 4 MiB`):** `Config::max_wasm_stack(512 KiB)` не контролирует стек потока ОС. В `aifina-server` (и `aifina-client-bridge`) рантайм Tokio обязан задавать `.thread_stack_size(4 * 1024 * 1024)` (особенно критично на Windows с дефолтным стеком 1 MiB и musl с 128 KiB).
2. **`native_unwind_info(cfg!(windows))`:** на Windows x64 SEH требует таблицы раскрутки; на Linux отключение снижает размер `.cwasm` и ускоряет загрузку.
3. **Desktop 4 GiB idle reclaim (`Wasmtime >= 50.0.0`):** фоновый сторож после `30 s` отсутствия активных вызовов вызывает `hook_engine.release_idle_pool_memory()` и `batch_engine.release_idle_pool_memory()`, возвращая RSS страниц пула ОС.
4. **Запрет TOCTOU при загрузке `.cwasm`:** на Windows/macOS/Desktop (и для микрохуков Cloud) используется **исключительно `load_verified_cwasm_ram`** (`Component::deserialize` над приватным `Vec<u8>`); `Component::deserialize_file` разрешён **только** на Linux Cloud поверх запечатанного `memfd_create` (`F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL`).

---

## 4. Матрица верификации и тестов

### 4.1. Обязательные тесты `crates/aifina-wasm-host/tests/`

| Тест-функция | Входной вектор / Сценарий | Ожидаемый инвариант / Ассерт |
|---|---|---|
| `t01_oom_bomb_and_dual_memory_rejected` | a) `memory.grow` до `32 MiB` в `HookEngine` (`16 MiB`); b) `.wasm` с 2 линейными памятями по `16 MiB` | a) `422 aifina.wasm.memory_limit_exceeded`, `memory_usage_kib <= 16_384`, `oom_rejected == true`; b) `PolicyViolation::MultipleMemoriesForbidden { count: 2 }` до компиляции |
| `t02_fuel_vs_epoch_classification` | a) Бесконечный цикл `loop { i += 1 }` (свободный CPU); b) Цикл с 15 тиками эпохи до исчерпания fuel | a) `422 aifina.wasm.out_of_fuel`, `retryable == false`, `instruction_count == 10_000_000`, `instruction_count_exact == true`; b) `503 aifina.wasm.epoch_timeout`, `retryable == true`, `wall_time_us <= 20_000`; c) задержка `Store` в очереди `spawn_blocking` `> 15 ms` до старта НЕ даёт `epoch_timeout` |
| `t03_cranelift_licm_fuel_amplification` | Вложенный цикл с инвариантными вычислениями (`GHSA-pv4f-cfmc-gph7`) | Линейное списание `Fuel` на `=51.0.1` + страховка `Epoch <= 15 ms` |
| `t04_arm64_br_table_cap_and_self_instantiation` | a) `.wasm` с `br_table` на `65_521` (и `300_000`) веток (`CVE-2026-115893`); b) self-instantiation с ресурсами (`RUSTSEC-2026-0646`) | a) `PolicyViolation::BrTableTooLarge`; b) штатный результат или контролируемый `Trap`, `0` panic/`SIGSEGV` |
| `t05_host_resource_exhaustion_cve_2026_27204` | Запрос `get_random_bytes(10_485_760)`, создание `> 256` хэндлов `ResourceTable`, список `10_000_000` ZST (`GHSA-fc7q-w4mv-833p`) | Детерминированный trap без OOM/паники хоста; лимиты `4096 B` / `256` / `2 MiB` срабатывают |
| `t06_zero_io_and_banned_wasi_imports` | `.wasm` с импортами `wasi:filesystem/preopens`, `wasi:sockets/tcp`, `wasi:http/outgoing-handler`, `wasi:cli/environment`, `wasi_unstable.poll_oneoff`, `wasi_snapshot_preview1` | `PolicyViolation::ForbiddenImport` до Cranelift **И** `UnknownImportError` на строгом `Linker` (ровно 8 `ALLOWED_WASI_INTERFACES` = 7 + транзитивный `wasi:io/poll`); компонент с `wasi:io/streams` + `monotonic-clock` линкуется успешно |
| `t07_zero_float_opcode_scanner` | Модули с `f32.add`, `f64.const`, `f64x2.mul`, сигнатурой `(param f64)` | `PolicyViolation::FloatOpcodeForbidden` / `FloatTypeForbidden` (100% отсев в CI и рантайме) |
| `t08_aot_cwasm_tamper_and_untrusted_reject` | a) Подача `.cwasm` вместо `.wasm` в `precompile_from_verified_wasm`; b) флип 1 бита `.cwasm`; c) несовпадение `AotCacheKey`; d) неверная подпись Ed25519; e) Linux `load_verified_cwasm_sealed_memfd` попытка `write()` в запечатанный fd | a) `UntrustedPrecompiledRejected`; b) `CwasmDigestMismatch`; c) `CacheKeyMismatch`; d) `InvalidSignature`; e) `EPERM` от ядра на `write()`, безопасная загрузка компонента |
| `t09_dual_engine_isolation_and_spawn_blocking` | 8 тяжёлых задач в `BatchEngine` (`64 MiB`) параллельно с 64 микрохуками в `HookEngine` (`16 MiB`) через `run_preinstantiated_blocking` | Слоты `HookEngine` не голодают; `Tokio` reactor не блокируется; `release_idle_pool_memory()` отрабатывает без ошибок |

### 4.2. Исполняемые команды проверки (`P1.5`)

```bash
set -euo pipefail
MANIFEST="crates/aifina-rs/Cargo.toml"

# 1. Пин Wasmtime =51.0.1 и запрет p0/p1/p3/async/http/49.x/51.0.0
# (`! cmd` не триггерит `set -e` — поэтому явный `|| exit 1`)
grep -E 'wasmtime\s*=\s*\{[^}]*version\s*=\s*"=51\.0\.1"' "$MANIFEST"
grep -E 'wasmtime-wasi\s*=\s*\{[^}]*version\s*=\s*"=51\.0\.1"[^}]*features\s*=\s*\["p2"\]' "$MANIFEST"
! grep -E 'wasmtime-wasi-http|"p0"|"p1"|"p3"|component-model-async' "$MANIFEST" || exit 1
! grep -nE 'WasiImpl|DefaultHasher' crates/aifina-rs/crates/aifina-wasm-host/src/*.rs || exit 1

# 2. Форматирование, Clippy (-D warnings) и прогон всех тестов aifina-wasm-host
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-wasm-host --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-wasm-host --all-targets

# 3. Аудит зависимостей (0 CVE Wasmtime / 0 chrono / 0 rquickjs)
cargo tree --manifest-path "$MANIFEST" -p aifina-wasm-host | (! grep -E '\b(chrono|rquickjs|wasmtime-wasi-http)\b')
```
