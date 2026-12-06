# P12.5 · Материал #28 — Детерминированный VOPR 10k DST (DST-F01..DST-F15), интеграционный Chaos F01..F15 и Mutation Gate >= 90% (.config/mutants.toml)

> **Карточка задачи:** [`P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md`](../../P12.5-vopr-10k-stateful-chaos-f01-f15-and-90pct-mutation-suite.md)
> **Нормативные спеки:** [`00-ARCHITECTURE-OVERRIDE.md`](../../../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/05 Dual-DB, СКД 2.0 & VOPR`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`S05.01 Инварианты`](../../../../specs/safety/01-formal-accounting-and-tax-invariants.md) · [`S05.04 Anti-Decay & Chaos`](../../../../specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Жёсткое правило пространств имён (`v2/05 §6.2`):** **`DST-F01..DST-F15`** — 15 детерминированных инжекторов отказов внутри однопоточного симулятора **`crates/aifina-vopr`**; **`F01..F15`** — 15 end-to-end интеграционных хаос-сценариев на реальных процессах ОС в **`crates/aifina-chaos`** (без in-memory фейков!). Оба контура обязательны.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1 Соответствие `§2 Locked Write Set` карточки `P12.5`

| Файл (`§2 Locked Write Set`) | Действие | Точная зона ответственности |
|---|---|---|
| `crates/aifina-rs/crates/aifina-vopr/Cargo.toml` | Create | Однопоточный DST-симулятор (`#![forbid(unsafe_code)]`, `0` `f32`/`f64`, `0` `HashMap`/`HashSet`, `0` `#[ignore]`). |
| `crates/aifina-rs/crates/aifina-vopr/src/lib.rs` и `src/main.rs` | Create | `VoprSeed` (`vopr1:<16-hex>:<steps>` в `stderr` ДО шага 0), `SwarmWeights`, `BinaryHeap<Reverse<ScheduledEvent>>`, цикл `10 000` трасс × `500` шагов + `Heal Window`. |
| `crates/aifina-rs/crates/aifina-vopr/src/trace_arbitrary.rs` | Create | `SimClock` (`±30 000 ms` skew + HLC), `ChaCha8Rng` (3 потока `set_stream(0..2)`), `FixedPrefixedUlidGenerator`, виртуальная сеть/диск (`fsync`-reordering, power-loss, 1-bit flip), `DstFaultCode` (`DST-F01..DST-F15`), `AccountingCommandStrategy` (`proptest`). |
| `crates/aifina-rs/crates/aifina-vopr/src/dual_dialect_harness.rs` | Create | `VoprDualDialectHarness`: побайтовая сверка `aifina-store-sqlite` (`SQLite 3.54.1 STRICT`) === `aifina-store-pg` (`PG 19.0 FORCE RLS`) по ловушкам `T01..T14`. |
| `crates/aifina-rs/crates/aifina-vopr/src/genesis_and_4laws_oracle.rs` | Create | White-Box `ShadowOracle`: проверка **12 инвариантов `INV-01..INV-12`** на каждом шаге + 4 метаморфических закона (`VOPR-01`, обратимость красного сторно, самостабилизация налоговых шкал, перестановочная инвариантность). |
| `crates/aifina-rs/crates/aifina-vopr/tests/vopr_shrinking_and_determinism.rs` | Create | Тест побайтового детерминизма по `--seed` и shrinking дефекта потери `1` копейки с `500` до `<= 7` шагов. |
| `crates/aifina-rs/crates/aifina-chaos/Cargo.toml`, `src/{lib,main}.rs` | Create | CLI-раннер `aifina-chaos --all` на реальных процессах ОС (`sqlite3mc 2.7.1`, `PG 19 + Odyssey`, `Wasmtime =51.0.1`, `bwrap`). |
| `crates/aifina-rs/crates/aifina-chaos/src/f01_to_f05_ledger_wal.rs` | Create | Интеграционные сценарии `F01..F05` (аванс `62.02`, потолок частичного сторно `fin_storno_ceiling`, `Hard Close` `FOR SHARE`, `SIGKILL` `sqlite3mc` WAL, дефектный `.atcp`). |
| `crates/aifina-rs/crates/aifina-chaos/src/f06_to_f10_pitr_authority_killswitch.rs` | Create | Интеграционные сценарии `F06..F10` (PITR `DF-18` `RuntimeAuthority`, `SMB/NFS` `StorageSafetyGate`, отзыв сотрудника `< 1 s`, обрыв TCP банка/ЭДО, 4-барьерный `KillSwitch < 5 ms` + `PARKED_IN_DOUBT`). |
| `crates/aifina-rs/crates/aifina-chaos/src/f11_to_f15_wasm_migration_seam_xpia.rs` | Create | Интеграционные сценарии `F11..F15` (вредоносный WASM + матрица 3 ОС песочниц, резюм 1С `.epf` на 35k/100k, `OnlineOrgMover <= 4 s`, карантин `billium`, XPIA PDF + `.xlsx` Zip-bomb `128 MiB`). |
| `crates/aifina-rs/crates/aifina-ci/src/mutation_gate.rs` | Create | Оркестратор `cargo-mutants >= 27.1` с `--config .config/mutants.toml`, изолированный worktree, парсер `outcomes.json`, `EXIT 14` при `< 90.0%` (`< 95.0%` на `aifina-authz`). |
| `crates/aifina-rs/crates/aifina-ci/src/h10_coverage_gate.rs` | Create | Фиксация `SHA-256` дерева `src/` до/после `cargo llvm-cov`, `zero-skip` (`EXIT 12`), порог покрытия `>= 90.0%`. |
| `crates/aifina-rs/.config/mutants.toml` + `.cargo/mutants.toml` (симлинк) | Create | Детерминированный профиль мутаций без исключения расчётов денег/НДС/RLS/эпох/подписей. |
| `crates/aifina-rs/Cargo.toml`, `aifina-ci/src/{main,lib}.rs`, `tools/bin/aifina-gate.sh` | Modify | Регистрация `[profile.mutants]`, `aifina-vopr`, `aifina-chaos`, подкоманд `mutation-gate` / `h10-coverage` и шага `[6/6] Full Qualification`. |

### 1.2 Манифест `crates/aifina-rs/crates/aifina-vopr/Cargo.toml`

```toml
[package]
name = "aifina-vopr"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
publish.workspace = true

[lints]
workspace = true

[dependencies]
aifina-core.workspace = true
aifina-ports.workspace = true
aifina-authz.workspace = true
aifina-ledger.workspace = true
aifina-tax.workspace = true
aifina-stock.workspace = true
aifina-analytics.workspace = true
aifina-store-pg.workspace = true
aifina-store-sqlite.workspace = true

rand_chacha.workspace = true               # "0.9" (3 изолированных потока set_stream(0..2))
blake3.workspace = true                    # "1.5"
sha2.workspace = true                      # "0.10"
hex.workspace = true                       # "0.4"
jiff.workspace = true                      # "0.2" (0 chrono!)
serde.workspace = true                     # "1.0"
serde_json.workspace = true                # "1.0"
serde_json_canonicalizer.workspace = true  # "=0.4.1" (RFC 8785 JCS)
proptest = "1.6"                           # Стратегии генерации + автоматический shrinking до <= 7 шагов
thiserror.workspace = true
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Детерминированный фундамент (`trace_arbitrary.rs`): `SimClock`, `ChaCha8Rng` (3 потока), виртуальный диск с power-loss/fsync-reordering и `SwarmWeights`

8 железных правил детерминизма (функция от `(u64_seed, git_commit_sha)`):
1. **0 системных часов:** только `SimClock` (`now_ms()`, `monotonic_ms()`, `skew_ms` в `[-30_000, +30_000]`, монотонный `tick_hlc()`).
2. **3 изолированных потока `ChaCha8Rng`:** `set_stream(0)` — генератор нагрузки, `set_stream(1)` — планировщик чередования/сети/диска, `set_stream(2)` — инъектор `DST-F01..DST-F15`. Включение трассировки не сдвигает ГСЧ.
3. **Однопоточная очередь событий:** `BinaryHeap<Reverse<ScheduledEvent>>` с tie-breaker `seq: u64`.
4. **0 `HashMap` / `HashSet`:** исключительно `BTreeMap` и `BTreeSet` (исключает недетерминизм `RandomState`).
5. **Токен реплея ДО нулевого шага:** `vopr1:<16-hex-seed>:<steps>` печатается в `stderr` до цикла симуляции.
6. **Swarm Testing + Heal Window:** каждый прогон выбирает `3..=12` активных DST-инжекторов с весами `1..=100`, а в конце выключает отказы для проверки Liveness (`TX1 -> TX2` + `rpt_*` сходимость).
7. **Деривация seed трасс и параллелизм:** `trace_seed(i)` = первые 8 байт (LE) `blake3::hash(&[master_seed.to_le_bytes(), u64::from(i).to_le_bytes()].concat())` (`u64::from_le_bytes(<[u8; 8]>::try_from(&h.as_bytes()[..8])?)`); каждая трасса исполняется строго однопоточно со своим `VoprSeed { seed: trace_seed(i), .. }` (токен печатается по каждой трассе), параллельны ТОЛЬКО трассы между собой, а журнал дайджестов собирается в `BTreeMap<u32 /*trace_idx*/, [u8; 32]>` и печатается по возрастанию `trace_idx` (порядок завершения потоков не влияет на вывод).
8. **`proptest` без скрытого состояния:** `TestRunner::new_with_rng(Config { failure_persistence: None, cases: 1, ..Config::default() }, TestRng::from_seed(RngAlgorithm::ChaCha, blake3::hash(&trace_seed.to_le_bytes()).as_bytes()))` — файлы `proptest-regressions/` и env `PROPTEST_*` не влияют на последовательность кейсов (иначе два прогона с одним seed расходятся).

```rust
// crates/aifina-rs/crates/aifina-vopr/src/trace_arbitrary.rs  (#![forbid(unsafe_code)], Zero-Float!)
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{RngCore, SeedableRng};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DstFaultCode {
    DstF01PgDropMidCommit = 0,
    DstF02PgSerializationOrDeadlock = 1,
    DstF03SqliteBusyStorm = 2,
    DstF04DiskEnospcOrEio = 3,
    DstF05ClockSkew30s = 4,
    DstF06CasOneByteBitflip = 5,
    DstF07WasmOomOrOutOfFuel = 6,
    DstF08StaleSealJcsReplay = 7,
    DstF09CrashAfterTx1BeforeTx2 = 8,
    DstF10WaitForLsnTimeout8kBoundary = 9,
    DstF11OdysseyDirtyConnAfterAbort = 10,
    DstF12ZombieLeaseTokenExpiry = 11,
    DstF13PolicyEpochRaceOnRollup = 12,
    DstF14KillSwitchMidBatch = 13,
    DstF15SlotBTornWrite = 14,
}

impl DstFaultCode {
    pub const ALL: [Self; 15] = [
        Self::DstF01PgDropMidCommit,
        Self::DstF02PgSerializationOrDeadlock,
        Self::DstF03SqliteBusyStorm,
        Self::DstF04DiskEnospcOrEio,
        Self::DstF05ClockSkew30s,
        Self::DstF06CasOneByteBitflip,
        Self::DstF07WasmOomOrOutOfFuel,
        Self::DstF08StaleSealJcsReplay,
        Self::DstF09CrashAfterTx1BeforeTx2,
        Self::DstF10WaitForLsnTimeout8kBoundary,
        Self::DstF11OdysseyDirtyConnAfterAbort,
        Self::DstF12ZombieLeaseTokenExpiry,
        Self::DstF13PolicyEpochRaceOnRollup,
        Self::DstF14KillSwitchMidBatch,
        Self::DstF15SlotBTornWrite,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoprSeed {
    pub seed: u64,
    pub steps: usize,
}

impl VoprSeed {
    pub fn parse_token(raw: &str, default_steps: usize) -> Result<Self, String> {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix("vopr1:") {
            let mut parts = rest.split(':');
            let hex_part = parts.next().ok_or_else(|| "missing hex seed".to_owned())?;
            let seed = u64::from_str_radix(hex_part, 16).map_err(|e| format!("bad hex seed: {e}"))?;
            let steps = match parts.next() {
                Some(s) => s.parse::<usize>().map_err(|e| format!("bad steps: {e}"))?,
                None => default_steps,
            };
            return Ok(Self { seed, steps });
        }
        let hex = trimmed.strip_prefix("0x").unwrap_or(trimmed);
        let seed = u64::from_str_radix(hex, 16).map_err(|e| format!("bad hex seed: {e}"))?;
        Ok(Self { seed, steps: default_steps })
    }

    pub fn token(&self) -> String {
        format!("vopr1:{:016x}:{}", self.seed, self.steps)
    }
}

#[derive(Debug, Clone)]
pub struct SimClock {
    monotonic_ms: i64,
    skew_ms: i64, // [-30_000 .. +30_000]
    hlc_last_ms: i64,
}

impl SimClock {
    pub fn new(start_epoch_ms: i64) -> Self {
        Self { monotonic_ms: start_epoch_ms, skew_ms: 0, hlc_last_ms: start_epoch_ms }
    }
    pub fn monotonic_ms(&self) -> i64 { self.monotonic_ms }
    pub fn wall_ms(&self) -> i64 { self.monotonic_ms + self.skew_ms }
    pub fn advance_ms(&mut self, delta: i64) { self.monotonic_ms += delta.max(0); }
    pub fn set_skew_ms(&mut self, skew: i64) { self.skew_ms = skew.clamp(-30_000, 30_000); }
    pub fn tick_hlc(&mut self) -> i64 {
        self.hlc_last_ms = self.hlc_last_ms.max(self.wall_ms()) + 1;
        self.hlc_last_ms
    }
}

/// Детерминированный генератор PrefixedUlid (`^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`)
pub struct FixedPrefixedUlidGenerator {
    rng: ChaCha8Rng,
    counter: u64,
}

impl FixedPrefixedUlidGenerator {
    const CROCKFORD: &'static [u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

    pub fn new(seed: u64) -> Self {
        // Отдельный ключ (домен "ULID_GEN"): иначе при том же seed и stream(0) гамма побайтово совпадёт
        // с генератором нагрузки (корреляция ID с выбором команд искажает покрытие ловушек COLLATE "C").
        let mut rng = ChaCha8Rng::seed_from_u64(seed ^ 0x554C_4944_5F47_454E);
        rng.set_stream(0);
        Self { rng, counter: 1 }
    }

    pub fn next_id(&mut self, prefix: &str, ts_ms: i64) -> String {
        self.counter += 1;
        let ts = (ts_ms.max(0) as u64) & 0xFFFF_FFFF_FFFF;
        let rand_lo = self.rng.next_u64() ^ self.counter;
        let rand_hi = self.rng.next_u32() as u16;
        let mut val: u128 = ((ts as u128) << 80) | ((rand_hi as u128) << 64) | (rand_lo as u128);
        let mut chars = [b'0'; 26];
        for slot in chars.iter_mut().rev() {
            *slot = Self::CROCKFORD[(val & 31) as usize];
            val >>= 5;
        }
        chars[0] = Self::CROCKFORD[((ts >> 45) & 7) as usize]; // строго [0-7]
        let suffix = std::str::from_utf8(&chars).unwrap_or("00000000000000000000000000");
        format!("{prefix}_{suffix}")
    }
}

/// Виртуальный диск с буфером несинхронизированных записей, fsync-reordering и torn write при потере питания.
#[derive(Debug, Default, Clone)]
pub struct SimDisk {
    durable_files: BTreeMap<String, Vec<u8>>,
    unflushed_writes: BTreeMap<String, Vec<Vec<u8>>>,
    pub enospc_armed: bool,
}

impl SimDisk {
    pub fn write_unflushed(&mut self, path: &str, data: Vec<u8>) -> Result<(), &'static str> {
        if self.enospc_armed {
            return Err("ENOSPC");
        }
        self.unflushed_writes.entry(path.to_owned()).or_default().push(data);
        Ok(())
    }

    /// Частичный/переупорядоченный сброс при аварии питания (power-loss + torn write до fsync)
    pub fn simulate_power_loss(&mut self, rng: &mut ChaCha8Rng) {
        let pending = std::mem::take(&mut self.unflushed_writes);
        for (path, mut writes) in pending {
            if writes.is_empty() { continue; }
            let action = rng.next_u32() % 3;
            match action {
                0 => { /* полная потеря несинхронизированной записи */ }
                1 => {
                    // fsync-reordering: применилась произвольная запись из очереди
                    let idx = (rng.next_u32() as usize) % writes.len();
                    self.durable_files.insert(path, writes.swap_remove(idx));
                }
                _ => {
                    // torn write / truncation посреди буфера
                    let mut buf = writes.pop().unwrap_or_default();
                    if buf.len() > 1 {
                        let cut = 1 + ((rng.next_u64() as usize) % (buf.len() - 1));
                        buf.truncate(cut);
                    }
                    self.durable_files.insert(path, buf);
                }
            }
        }
    }

    pub fn fsync_file(&mut self, path: &str) -> Result<(), &'static str> {
        if self.enospc_armed {
            return Err("EIO");
        }
        if let Some(mut queue) = self.unflushed_writes.remove(path) {
            if let Some(latest) = queue.pop() {
                self.durable_files.insert(path.to_owned(), latest);
            }
        }
        Ok(())
    }

    pub fn corrupt_one_byte(&mut self, path: &str, rng: &mut ChaCha8Rng) {
        if let Some(data) = self.durable_files.get_mut(path) {
            if !data.is_empty() {
                let idx = (rng.next_u64() as usize) % data.len();
                let bit = 1u8 << (rng.next_u32() % 8);
                data[idx] ^= bit;
            }
        }
    }

    pub fn read_durable(&self, path: &str) -> Option<&[u8]> {
        self.durable_files.get(path).map(Vec::as_slice)
    }
}

#[derive(Debug, Clone)]
pub struct SwarmWeights {
    pub fault_weights: [u32; 15],
    pub fault_probability_bp: u32, // 150..=2200 (1.5%..22%)
}

impl SwarmWeights {
    pub fn sample(rng: &mut ChaCha8Rng) -> Self {
        let mut fault_weights = [0u32; 15];
        let k_faults = 3 + ((rng.next_u32() as usize) % 10); // 3..=12
        let mut chosen = 0usize;
        for (i, w) in fault_weights.iter_mut().enumerate() {
            let remaining = (15 - i) as u32;
            let needed = k_faults.saturating_sub(chosen) as u32;
            if needed > 0 && (rng.next_u32() % remaining) < needed {
                *w = 1 + (rng.next_u32() % 100);
                chosen += 1;
            }
        }
        Self {
            fault_weights,
            fault_probability_bp: 150 + (rng.next_u32() % 2_051),
        }
    }

    pub fn pick_fault(&self, rng: &mut ChaCha8Rng) -> Option<DstFaultCode> {
        if (rng.next_u32() % 10_000) >= self.fault_probability_bp {
            return None;
        }
        let total: u32 = self.fault_weights.iter().sum();
        if total == 0 { return None; }
        let mut roll = rng.next_u32() % total;
        for (fault, &w) in DstFaultCode::ALL.iter().zip(self.fault_weights.iter()) {
            if roll < w { return Some(*fault); }
            roll -= w;
        }
        Some(DstFaultCode::ALL[0])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledEvent<Op> {
    pub deliver_at_ms: i64,
    pub seq: u64,
    pub op: Op,
}

impl<Op: Eq> PartialOrd for ScheduledEvent<Op> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> { Some(self.cmp(other)) }
}
impl<Op: Eq> Ord for ScheduledEvent<Op> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.deliver_at_ms, self.seq).cmp(&(other.deliver_at_ms, other.seq))
    }
}

pub type DeterministicEventQueue<Op> = BinaryHeap<Reverse<ScheduledEvent<Op>>>;
```

### 2.2 Полная матрица 15 DST-инжекторов (`DST-F01..DST-F15` в `aifina-vopr`) и разведение с `F01..F15` (`aifina-chaos`)

#### Контур 1: Однопоточные DST-инжекторы `DST-F01..DST-F15` (`crates/aifina-vopr`, `v2/05 §6.2`)

| Код DST | Инъецируемый отказ | Точка перехвата (Seam) | Ожидаемая реакция и проверяемые инварианты |
|---|---|---|---|
| **`DST-F01`** | Обрыв соединения PG mid-`COMMIT` / потеря ACK (`ECONNRESET`/`EOF`) | `SimPgPort::commit` | Статус `OutcomeUnknown`; повтор с тем же `Idempotency-Key` возвращает исходный `entry_id`, `0` дублей (`INV-01`, `INV-04`, `INV-07`). |
| **`DST-F02`** | `SQLSTATE 40001` / `40P01` (serialization failure / deadlock) | `SimPgPort::upsert_buckets` | Детерминированный retry с упорядоченным захватом строк бакетов `ORDER BY PK` (`INV-01`, `INV-08`). |
| **`DST-F03`** | Шторм блокировок `SQLITE_BUSY` / `SQLITE_LOCKED` | `SimSqlitePort::begin_immediate` | Ограниченный backoff retry по `busy_timeout = 5000` либо чистый откат без частичных ног (`INV-01`, `INV-02`). |
| **`DST-F04`** | Переполнение диска `ENOSPC` / `EIO` (WAL / CAS / XLSX scratch) | `SimDisk::write_unflushed` / `fsync_file` | Атомарный откат транзакции, удаление `.part` staging-артефакта, `0` битых файлов (`INV-01`, `INV-09`). |
| **`DST-F05`** | Скачок часов `SimClock` `±30 000 ms` между `TX1` и `TX2` | `SimClock::set_skew_ms` | Fencing-токены и монотонный HLC не зависят от wall-clock; `0` дублей нумерации и пробитий закрытого периода (`INV-04`, `INV-06`). |
| **`DST-F06`** | Порча ровно 1 байта (инверсия 1 бита) в CAS или бэкапе | `SimDisk::corrupt_one_byte` | Сверка `BLAKE3` / `SHA-256` жёстко отклоняет чтение (`CasIntegrityError`, `INV-09`). |
| **`DST-F07`** | OOM (`StoreLimits`) или исчерпание `fuel` (`Trap::OutOfFuel`) в WASM | `SimWasmSeam::invoke` | Локализованный trap песочницы, `0` паник хоста, `ROLLBACK TO SAVEPOINT` (`INV-01`). |
| **`DST-F08`** | Подстановка устаревшего клона `seal.jcs` (replay старой эпохи) | `SimSealGuard::verify` | Монотонный `seal_epoch` отвергает откат и переводит узел в `READ_ONLY` (`INV-09`). |
| **`DST-F09`** | Падение воркера строго после `TX1` до старта `TX2` | `SimSagaSeam::after_tx1` | Outbox-восстановитель в `Heal Window` идемпотентно завершает `TX2` ровно 1 раз (`INV-08`, `INV-12`). |
| **`DST-F10`** | Лаг стендбая / таймаут `WAIT FOR LSN` + 8 KiB граница WAL PG 19.0 | `SimStandbySeam::wait_lsn` | Нормализация `wal_insert_end_lsn` (`-24 B` / `-40 B`), `NO_THROW -> 'timeout'` + прозрачный fallback на primary (`INV-08`). |
| **`DST-F11`** | Повторное использование «грязного» соединения Odyssey после `ABORT` | `SimPoolerSeam::checkout` | `FORCE RLS` без 8-GUC пролога возвращает строго `0` строк (`INV-03`). |
| **`DST-F12`** | Истечение `lease_token` у «зомби-воркера» | `SimLeaseSeam::check_fence` | Подъём `fencing_epoch` новым владельцем отклоняет запись опоздавшего воркера (`INV-04`, `INV-07`). |
| **`DST-F13`** | Гонка смены `policy_epoch` при чтении `ROLLUP` счёта с `is_sensitive` | `SimAuthzSeam::bump_epoch` | `RESTRICTIVE` RLS отсекает устаревшую эпоху (`403 StalePolicyEpoch`) + 0 утечек `Residual Disclosure` (`INV-03`). |
| **`DST-F14`** | Активация `KillSwitch` посреди пакета операций | `SimKillSwitchSeam::trip` | Незакоммиченные мутации откатываются атомарно; баланс зафиксированных книг неизменен (`INV-01`, `INV-06`). |
| **`DST-F15`** | Обрыв записи `Slot B` (power-loss torn write / truncation) до `fsync` | `SimDisk::simulate_power_loss` | Несовпадение TUF Ed25519 подписи/хэша `Slot B` оставляет активным рабочий `Slot A` (`INV-09`). |

#### Контур 2: Интеграционный хаос-сьют `F01..F15` на реальных процессах ОС (`crates/aifina-chaos`, `P12.5 §3 Шаг 2`)

| Код Chaos | Файл в `crates/aifina-chaos/src/` | Реальный процесс/ресурс ОС и проверяемый SLO |
|---|---|---|
| `F01` | `f01_to_f05_ledger_wal.rs` | 20 параллельных воркеров против PG 19 на 1 аванс `62.02` (`122 000,00 ₽`) → `lock_ordered_keys()`, `100%` зачёт, `0` минуса и `0` дедлоков. |
| `F02` | `f01_to_f05_ledger_wal.rs` | 10 конкурентных полных `reverse` (ровно `1 Ok / 9 UNIQUE`) + 10 конкурентных частичных сторно против `fin_storno_ceiling` (`FOR UPDATE`, `0` пере-сторно `I3`). |
| `F03` | `f01_to_f05_ledger_wal.rs` | Проведение за `31.03` (`axioma_ledger_guard FOR SHARE`) против `Hard Close` марта (`FOR UPDATE`) → `0` коммитов в закрытый период / `LateDocumentRouter`. |
| `F04` | `f01_to_f05_ledger_wal.rs` | Реальный `kill -9` дочернего процесса на середине записи 8-ногой проводки в `sqlite3mc 2.7.1` WAL → атомарно 8 ног + `fin_entry_seal` или `0` следов. |
| `F05` | `f01_to_f05_ledger_wal.rs` | Инъекция I/O сбоя и битого CEL КС в `TaxEngine::install_pack()` → `ROLLBACK TO SAVEPOINT sp_atcp_golden`, прежние правила активны. |
| `F06` | `f06_to_f10_pitr_authority_killswitch.rs` | PITR-откат БД на 2 часа назад после 18 платёжек и 40 чеков ОФД + DR-клон (`RuntimeAuthority` / `FENCED_RECONCILIATION_MODE` / `409 WRITER_SUPERSEDED_BY_RECOVERY`) → `0` повторных списаний. |
| `F07` | `f06_to_f10_pitr_authority_killswitch.rs` | `StorageSafetyGate`: блок `SMB/NFS` и `.yandexdisk`/`OneDrive` до `sqlite3_open_v2`; клон без KEK сейфа ОС → `CLONED_INSTANCE_READ_ONLY`. |
| `F08` | `f06_to_f10_pitr_authority_killswitch.rs` | Отзыв сотрудника бухфирмы (`staff_epoch + 1`) под 50 RPS по 20 БД → полное отсечение за **`< 1 000 ms`**. |
| `F09` | `f06_to_f10_pitr_authority_killswitch.rs` | Обрыв TCP шлюза банка/ЭДО/ОФД после `POST` → `CircuitBreaker` + ретрай `Idempotency-Key` + `StatementDedup L1..L3` → `0` дублей. |
| `F10` | `f06_to_f10_pitr_authority_killswitch.rs` | 4-барьерный `KillSwitch` (`security-revoked`) + `plg_module_epoch` → отсечение **`< 5 ms`**, прерванные `SENT` → `PARKED_IN_DOUBT`. |
| `F11` | `f11_to_f15_wasm_migration_seam_xpia.rs` | Вредоносный WASM `while(true)` + `1 GiB` alloc в `Wasmtime =51.0.1` → trap за `<= 15 ms` (`10M` fuel / `16 MiB`) + `bwrap --tmpfs /run` (Linux) / fail-closed `ERR_SANDBOX_OS_UNSUPPORTED` (Win/macOS). |
| `F12` | `f11_to_f15_wasm_migration_seam_xpia.rs` | Падение миграции 1С `.epf` на `35 000 / 100 000` строк → `Resume FSM` без дублей до 3-Gate `INV-MIG-3` (`000.* === 0`). |
| `F13` | `f11_to_f15_wasm_migration_seam_xpia.rs` | `OnlineOrgMover` (`5M+` строк): `pg_advisory_xact_lock_shared` vs эксклюзивный cutover + `placement_epoch` CAS + XOR-сверка за **`<= 4 000 ms`**. |
| `F14` | `f11_to_f15_wasm_migration_seam_xpia.rs` | Неизвестная схема `billium.accounting.fact.v2` в батче из 100 фактов → 1 в `finbridge_quarantine`, 99 проведены, `Hard Close` заблокирован. |
| `F15` | `f11_to_f15_wasm_migration_seam_xpia.rs` | Белый текст XPIA в PDF (`SpotlightingEncoder` + `FrozenPlanBounds`) и `.xlsx` Zip-bomb `1 MiB -> 4 GiB` в `calamine >= 0.39` + `bwrap` (стоп на `128 MiB`). |

### 2.3 12 проверяемых инвариантов бухучёта/БД (`INV-01..INV-12`) и 4 метаморфических закона (`genesis_and_4laws_oracle.rs`)

```rust
// crates/aifina-rs/crates/aifina-vopr/src/genesis_and_4laws_oracle.rs (#![forbid(unsafe_code)], Zero-Float!)
use std::collections::{BTreeMap, BTreeSet};
use sha2::{Digest, Sha256};

pub type OrgKey = String;     // PrefixedUlid org_01J...
pub type BookKey = String;    // RSBU | MGMT | MGMT_ELIM
pub type AccountKey = String; // account_version_id
pub type Currency = [u8; 3];  // RUB, USD, CNY, JPY, KWD

#[derive(Debug, Clone)]
pub struct OracleEntry {
    pub org: OrgKey,
    pub entry_id: String,
    pub book: BookKey,
    pub day: i32,
    /// Календарный период `YYYYMM` (через `jiff::civil::Date` при вставке): тот же ключ, что у `rpt_*` в SUT.
    pub period_yyyymm: i32,
    pub cur: Currency,
    pub is_red_storno: bool,
    pub reversed_entry_id: Option<String>,
    /// (account, debit_minor, credit_minor, is_sensitive, contributor_id)
    pub lines: Vec<(AccountKey, i64, i64, bool, Option<String>)>,
}

#[derive(Debug, Default)]
pub struct ShadowOracle {
    pub entries: BTreeMap<(OrgKey, String), OracleEntry>,
    pub rpt_buckets: BTreeMap<(OrgKey, BookKey, AccountKey, i32, Currency), (i128, i128)>,
    pub closed_through: BTreeMap<OrgKey, i32>,
    pub closed_digests: BTreeMap<OrgKey, [u8; 32]>,
    pub doc_numbers: BTreeSet<(OrgKey, String, i32, String)>,
    pub idem_results: BTreeMap<(OrgKey, String), ([u8; 32], String)>,
    pub advance_vat_remaining: BTreeMap<(OrgKey, String), i64>,  // INV-05: зачёт <= начисление
    pub invoice_paid: BTreeMap<(OrgKey, String), (i64, i64)>,    // INV-05: 0 <= paid <= total
    pub stock_lots: BTreeMap<(OrgKey, String), (i64, i64)>,      // INV-10 (ZQC-01): (qty_micro, cost_minor)
    pub storno_ceiling: BTreeMap<(OrgKey, String), (i128, i128)>,// INV-11 (I3): (orig_abs, storno_abs)
    pub rls_or_sensitive_leaks: u64,
    pub duplicate_doc_number_events: u64,
    pub idempotency_violations: u64,
    pub integrity_violations: u64,
    pub genesis_or_dual_db_mismatches: u64,
}

impl ShadowOracle {
    /// Точный расчёт налога по рациональной ставке (rate_num / rate_den) без float (HalfUp).
    pub fn calc_tax_half_up(base_minor: i64, rate_num: i64, rate_den: i64) -> i64 {
        let num = i128::from(base_minor) * i128::from(rate_num);
        let den = i128::from(rate_den);
        let half = den / 2;
        let q = if num >= 0 { (num + half) / den } else { (num - half) / den };
        q as i64
    }

    pub fn compute_closed_digest(&self, org: &str, close_day: i32) -> [u8; 32] {
        let mut h = Sha256::new();
        for ((o, eid), e) in &self.entries {
            if o == org && e.day <= close_day {
                h.update(eid.as_bytes());
                h.update(e.cur);
                for (acc, dt, kt, _, _) in &e.lines {
                    h.update(acc.as_bytes());
                    h.update(dt.to_le_bytes());
                    h.update(kt.to_le_bytes());
                }
            }
        }
        h.finalize().into()
    }

    /// Проверяет ВСЕ 12 инвариантов на каждом шаге симуляции.
    pub fn assert_all_12_invariants(&self, step: usize, outbox_drained: bool) -> Result<(), String> {
        // INV-03: 0 пробитий FORCE RLS и двуногой защиты is_sensitive (k>=3 & <=50% + Residual Disclosure)
        if self.rls_or_sensitive_leaks > 0 {
            return Err(format!("step {step} INV-03 VIOLATION: {} RLS/sensitive leaks", self.rls_or_sensitive_leaks));
        }
        // INV-04: 0 дублей нумерации документов
        if self.duplicate_doc_number_events > 0 {
            return Err(format!("step {step} INV-04 VIOLATION: {} duplicate doc numbers", self.duplicate_doc_number_events));
        }
        // INV-07: однократность Idempotency-Key + 409 при мутации пейлоада
        if self.idempotency_violations > 0 {
            return Err(format!("step {step} INV-07 VIOLATION: {} idempotency breaches", self.idempotency_violations));
        }
        // INV-09: целостность CAS (BLAKE3/SHA-256), монотонного seal.jcs и Slot A/B
        if self.integrity_violations > 0 {
            return Err(format!("step {step} INV-09 VIOLATION: {} CAS/seal/SlotB breaches", self.integrity_violations));
        }

        let mut book_totals: BTreeMap<(OrgKey, BookKey, Currency), (i128, i128)> = BTreeMap::new();
        let mut recomputed_buckets: BTreeMap<(OrgKey, BookKey, AccountKey, i32, Currency), (i128, i128)> = BTreeMap::new();

        for ((org, eid), e) in &self.entries {
            let (mut e_dt, mut e_kt) = (0i128, 0i128);
            for (acc, dt, kt, _, _) in &e.lines {
                e_dt += i128::from(*dt);
                e_kt += i128::from(*kt);
                let b = recomputed_buckets.entry((org.clone(), e.book.clone(), acc.clone(), e.period_yyyymm, e.cur)).or_default();
                b.0 += i128::from(*dt);
                b.1 += i128::from(*kt);
            }
            // INV-02: баланс каждой отдельной проводки (I1a)
            if e_dt != e_kt {
                return Err(format!("step {step} INV-02 VIOLATION: entry ({org},{eid}) dt={e_dt} != kt={e_kt}"));
            }
            let bt = book_totals.entry((org.clone(), e.book.clone(), e.cur)).or_default();
            bt.0 += e_dt;
            bt.1 += e_kt;
        }

        // INV-01: глобальный баланс Σ Dt == Σ Kt в i128 по (org, book, currency)
        for ((org, book, cur), (dt, kt)) in book_totals {
            if dt != kt {
                return Err(format!("step {step} INV-01 VIOLATION: org={org} book={book} cur={cur:?} dt={dt} != kt={kt}"));
            }
        }
        // INV-05: 0 потерянных копеек и баланс авансового НДС (зачёт <= начисление)
        for ((org, cid), &rem) in &self.advance_vat_remaining {
            if rem < 0 {
                return Err(format!("step {step} INV-05 VIOLATION: over-offset advance VAT org={org} contract={cid} rem={rem}"));
            }
        }
        for ((org, inv), &(total, paid)) in &self.invoice_paid {
            if paid < 0 || paid > total {
                return Err(format!("step {step} INV-05 VIOLATION: payment overflow org={org} inv={inv} {paid}/{total}"));
            }
        }
        // INV-06: иммутабельность SHA-256 дайджеста закрытого периода
        for (org, &cday) in &self.closed_through {
            let expected = self.closed_digests.get(org).copied().unwrap_or_default();
            if self.compute_closed_digest(org, cday) != expected {
                return Err(format!("step {step} INV-06 VIOLATION: closed period mutated org={org} <= day {cday}"));
            }
        }
        // INV-08: тождественность 16-stripe бакетов rpt_* исходному fin_journal_line после дренажа TX2
        if outbox_drained && self.rpt_buckets != recomputed_buckets {
            return Err(format!("step {step} INV-08 VIOLATION: rpt_* buckets drifted from fin_journal_line"));
        }
        // INV-10 (ZQC-01): 0 остатка количества <=> 0 остатка себестоимости в складских партиях FIFO/AVCO
        for ((org, lot), &(qty_micro, cost_minor)) in &self.stock_lots {
            if qty_micro < 0 || (qty_micro == 0 && cost_minor != 0) {
                return Err(format!("step {step} INV-10 (ZQC-01) VIOLATION: org={org} lot={lot} qty={qty_micro} cost={cost_minor}"));
            }
        }
        // INV-11 (I3 / INV-SETTLE-ZERO): потолок частичного/полного Красного сторно
        for ((org, orig_eid), &(orig_abs, storno_abs)) in &self.storno_ceiling {
            if storno_abs > orig_abs {
                return Err(format!("step {step} INV-11 (I3) VIOLATION: over-storno org={org} entry={orig_eid} {storno_abs}>{orig_abs}"));
            }
        }
        // INV-12 (VOPR-01): BLAKE3(JCS(online_projection)) == BLAKE3(JCS(rebuild_from_genesis)) && SQLite === PG19
        if self.genesis_or_dual_db_mismatches > 0 {
            return Err(format!("step {step} INV-12 (VOPR-01) VIOLATION: {} genesis/dual-db mismatches", self.genesis_or_dual_db_mismatches));
        }
        Ok(())
    }
}
```

**4 метаморфических закона (проверяются в конце каждой из `10 000` трасс):**
1. **`VOPR-01` (Закон генезиса проекций и Dual-DB паритета):** `BLAKE3(jcs(online_projection)) == BLAKE3(jcs(rebuild_from_genesis(journal_and_doc_log)))` по всем 7 проекциям (`BalanceProjection`, `rpt_rollup*`, `tax_threshold_state`, `fin_open_item`, `stock_cost_lot_state`, `tax_usn_lot_settlement`, `grp_vgo_elimination`) + `SemanticQuery(use_rollup=true) == SemanticQuery(use_rollup=false)` + `SQLite 3.54 STRICT === PG 19 FORCE RLS` (`T01..T14`).
2. **Групповой закон обратимости красного сторно:** `[c_1..c_k, post(d), reverse_red(d)] ≡ [c_1..c_k]` по ГК, открытым позициям, `FIFO`, `tax_ledger_entry`.
3. **Закон самостабилизации налоговых шкал:** сумма инкрементальных дельт по 5 ступеням НДФЛ и 2D-шкале взносов МСП (`1.5 МРОТ × ЕПБ`) при произвольном дроблении выплат и возвратов равна расчёту `Schedule(SUM(b_j))`.
4. **Закон перестановочной инвариантности:** все перестановки коммутирующих событий решётки УСН 15% (`USN-MON-04`) и клиринга `60/62` дают побайтово тождественный JCS-дайджест.

### 2.4 Shrinking контрпримера по `seed` (`500` шагов -> `<= 7` шагов)

При любом падении `VoprRunner` вызывает детерминированный `shrink_failing_trace`:
1. Проверяет, что исходная трасса `T[0..N]` воспроизводит ровно ту же ошибку `err_tag`.
2. Выполняет первичный shrinking `proptest` `ValueTree` (правило 8 §2.1, `failure_persistence: None`), затем двоичное дельта-сжатие post-pass (ddmin: чанки `len/2, len/4, ... -> 1`), удаляя независимые команды и сохраняя только префикс/зависимые операции, при которых `run_trace(candidate) == Err(err_tag)`.
3. Фиксирует минимальный контрпример (`<= 7` команд) и печатает баннер воспроизведения:
   `AIFINA_VOPR_SEED=vopr1:<16-hex-seed>:<steps> cargo test -p aifina-vopr -- --nocapture`.

### 2.5 Готовый конфиг `crates/aifina-rs/.config/mutants.toml`, `[profile.mutants]` и `aifina-ci` гейты

> **Критическая особенность `cargo-mutants >= 27.1.0`:** инструмент по умолчанию читает `.cargo/mutants.toml` и **игнорирует** `.config/mutants.toml` без явного флага `--config`. Поэтому создаётся канонический `crates/aifina-rs/.config/mutants.toml` + симлинк `crates/aifina-rs/.cargo/mutants.toml -> ../.config/mutants.toml`, а все команды CI явно передают `--config .config/mutants.toml`.

**`crates/aifina-rs/.config/mutants.toml`** (`Config` в `cargo-mutants` десериализуется с `deny_unknown_fields`: любой лишний ключ = фатальная ошибка конфига; флаги вывода вроде таймингов — только CLI):

```toml
# crates/aifina-rs/.config/mutants.toml (cargo-mutants >= 27.1.0)
# Локальный симлинк: ln -s ../.config/mutants.toml crates/aifina-rs/.cargo/mutants.toml
# В CI обязательно: cargo mutants --config .config/mutants.toml ...

test_tool = "nextest"
profile = "mutants"

# Защита валидных мутантов от ложного Unviable при RUSTFLAGS="-D warnings"
cap_lints = true
gitignore = true

timeout_multiplier = 3.0
minimum_test_timeout = 60.0
build_timeout_multiplier = 2.0
test_workspace = false

# Критические финансово-налоговые и security-крейты AiFina 2.0 (порог >= 90.0%, authz >= 95.0%)
examine_globs = [
    "crates/aifina-core/src/**/*.rs",
    "crates/aifina-ledger/src/**/*.rs",
    "crates/aifina-tax/src/**/*.rs",
    "crates/aifina-authz/src/**/*.rs",
    "crates/aifina-stock/src/**/*.rs",
    "crates/aifina-reghub/src/mor_billing.rs",
    "crates/aifina-reghub/src/npd_reconciler.rs",
]

exclude_globs = [
    "**/tests/**",
    "**/benches/**",
    "**/examples/**",
    "**/build.rs",
    "**/*_generated.rs",
    "**/*_gen.rs",
]

# Запрещено исключать расчёт денег, НДС, RoundingMode, ZQC-01, RLS, policy_epoch и подписи!
# Регулярки матчатся по ИМЕНИ мутанта (`src/x.rs:10:5: replace <impl Display for Foo>::fmt -> ...`), а НЕ по сигнатуре fn.
exclude_re = [
    "<impl (std::fmt::|core::fmt::|fmt::)?(Display|Debug) for ",
    "<impl (std::error::|core::error::)?Error for .*>::(source|description)",
]

skip_calls_defaults = true
skip_calls = [
    "trace", "debug", "info", "warn", "error",
    "event", "span", "instrument", "tracing::instrument",
    "println", "eprintln",
    "with_capacity", "reserve", "reserve_exact",
]
```

**Профиль в `crates/aifina-rs/Cargo.toml` (синхронизировано с [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)):**

```toml
[profile.mutants]
inherits = "test"
debug = "none"
incremental = false
```

**Оркестратор `crates/aifina-rs/crates/aifina-ci/src/mutation_gate.rs` (`EXIT 14`):**

```rust
#![forbid(unsafe_code)]
use serde::Deserialize;
use std::path::Path;

pub const EXIT_MUTATION_GATE_FAILED: i32 = 14;
pub const AUTHZ_MIN_SCORE_BPS: u64 = 9_500; // 95.00% для aifina-authz

#[derive(Debug, Deserialize)]
pub struct OutcomesFile {
    pub outcomes: Vec<OutcomeEntry>,
}

#[derive(Debug, Deserialize)]
pub struct OutcomeEntry {
    pub scenario: serde_json::Value,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MutationScoreReport {
    pub tested: u64,
    pub caught: u64,
    pub missed: u64,
    pub timeout: u64,
    pub unviable: u64,
    pub failures: u64,
    pub score_bps: u64,       // 9000 == 90.00% (целые базисные пункты, 0 float)
    pub authz_score_bps: u64,
}

/// Парсинг одного или нескольких (шардированных) `outcomes.json` схемы `cargo-mutants 27.x`
/// с блокировкой false-green при OOM `"Failure"`, неполном прогоне или `viable == 0` в nightly.
pub fn evaluate_outcomes(
    paths: &[&Path],
    expected_listed: u64,
    min_score_bps: u64,
    is_pr_diff_mode: bool,
) -> Result<MutationScoreReport, (i32, String)> {
    let (mut tested, mut caught, mut missed, mut timeout, mut unviable, mut failures) = (0u64, 0, 0, 0, 0, 0);
    let (mut authz_caught, mut authz_viable) = (0u64, 0u64);

    for path in paths {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| (EXIT_MUTATION_GATE_FAILED, format!("cannot read {}: {e}", path.display())))?;
        let parsed: OutcomesFile = serde_json::from_str(&raw)
            .map_err(|e| (EXIT_MUTATION_GATE_FAILED, format!("invalid outcomes.json: {e}")))?;

        for entry in parsed.outcomes {
            if entry.scenario.as_str().is_some_and(|s| s.eq_ignore_ascii_case("baseline")) {
                continue;
            }
            tested += 1;
            let file_path = entry
                .scenario
                .pointer("/Mutant/file")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let is_authz = file_path.contains("aifina-authz");

            match entry.summary.as_str() {
                "CaughtMutant" => {
                    caught += 1;
                    if is_authz { authz_caught += 1; authz_viable += 1; }
                }
                "MissedMutant" => {
                    missed += 1;
                    if is_authz { authz_viable += 1; }
                }
                "Timeout" => {
                    timeout += 1;
                    if is_authz { authz_viable += 1; }
                }
                "Unviable" => { unviable += 1; }
                "Failure" => { failures += 1; }
                _ => { failures += 1; }
            }
        }
    }

    if failures > 0 {
        return Err((EXIT_MUTATION_GATE_FAILED, format!("{failures} unattributed Failure outcomes (OOM/crash)")));
    }
    if expected_listed > 0 && tested < expected_listed {
        return Err((EXIT_MUTATION_GATE_FAILED, format!("incomplete shard run: tested {tested} < listed {expected_listed}")));
    }

    let viable = caught + missed + timeout;
    if viable == 0 {
        if is_pr_diff_mode {
            return Ok(MutationScoreReport {
                tested, caught, missed, timeout, unviable, failures,
                score_bps: 10_000, authz_score_bps: 10_000,
            });
        }
        return Err((EXIT_MUTATION_GATE_FAILED, "0 viable mutants in full/nightly mode — false-green blocked".into()));
    }

    let score_bps = (caught.saturating_mul(10_000)) / viable;
    let authz_score_bps = if authz_viable > 0 {
        (authz_caught.saturating_mul(10_000)) / authz_viable
    } else {
        10_000
    };

    if authz_score_bps < AUTHZ_MIN_SCORE_BPS {
        return Err((
            EXIT_MUTATION_GATE_FAILED,
            format!("aifina-authz mutation score {}.{:02}% < 95.00%", authz_score_bps / 100, authz_score_bps % 100),
        ));
    }
    if score_bps < min_score_bps {
        return Err((
            EXIT_MUTATION_GATE_FAILED,
            format!(
                "mutation score {}.{:02}% < {}.{:02}% (caught={caught}, missed={missed}, timeout={timeout})",
                score_bps / 100, score_bps % 100, min_score_bps / 100, min_score_bps % 100
            ),
        ));
    }
    Ok(MutationScoreReport { tested, caught, missed, timeout, unviable, failures, score_bps, authz_score_bps })
}
```

**Страж покрытия `H10` (`crates/aifina-ci/src/h10_coverage_gate.rs`):**
1. Рекурсивно вычисляет канонический `SHA-256` дерева всех `crates/*/src/**/*.rs` (отсортированных лексикографически по относительному пути) **до** прогона тестов.
2. Запускает `aifina-ci zero-skip` (любой `#[ignore]` или `skipped > 0` → немедленный **`EXIT 12`**) и `cargo llvm-cov nextest --lcov --output-path target/lcov.info --fail-under-lines 90`.
3. Повторно вычисляет `SHA-256` дерева `src/` **после** прогона и роняет сборку при малейшем расхождении (защита от `Premortem К5` — временного ослабления проверок или подмены исходников).

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Машина состояний кампании `VOPR 10k`

```mermaid
stateDiagram-v2
    [*] --> PrintSeedBanner : VoprSeed::token() в stderr ДО шага 0
    PrintSeedBanner --> SampleSwarm : ChaCha8Rng stream(2) -> 3..=12 DST-отказов
    SampleSwarm --> SimStep : step = 0..500 (x 10 000 трасс)
    SimStep --> InjectDstFault : SimClock skew / SimDisk power-loss / DST-F01..F15
    InjectDstFault --> ExecuteWorkload : Post / Storno / Close / VAT / Stock / RLS Probe
    ExecuteWorkload --> Check12SafetyOracles : assert_all_12_invariants(step, outbox_drained)
    Check12SafetyOracles --> ShrinkAndFail : Нарушение -> ddmin <= 7 команд + repro command
    Check12SafetyOracles --> SimStep : step + 1 < steps
    Check12SafetyOracles --> HealWindow : step == steps (отключаем DST-отказы)
    HealWindow --> DrainQueues : Дренаж event_queue, pending TX2, standby LSN
    DrainQueues --> Check4MetamorphicLaws : VOPR-01 genesis + Storno + Tax + Permute + SQLite===PG19
    Check4MetamorphicLaws --> ShrinkAndFail : Расхождение BLAKE3(JCS)
    Check4MetamorphicLaws --> [*] : PASS (trace digest recorded)
```

### 3.2 Ограничения CI, коды возврата `cargo-mutants` и защита от ложно-зелёных прогонов

| Инструмент / Ловушка | Симптом | Жёсткий обход в AiFina 2.0 |
|---|---|---|
| **`cargo-mutants 27.1` путь конфига** | Молча игнорирует `.config/mutants.toml`, читая только `.cargo/mutants.toml`. | Всегда передавать `--config .config/mutants.toml` + симлинк `.cargo/mutants.toml -> ../.config/mutants.toml`. |
| **`dtolnay/rust-toolchain` в GitHub Actions** | Выставляет `CARGO_INCREMENTAL=0`, замедляя прогон мутантов в ~4 раза (~55s vs ~14s/mutant). | В CI workflow при включении инкрементального кэша явно задавать `CARGO_INCREMENTAL: "1"` в `job.env`, линкер `RUSTFLAGS="-C link-arg=-fuse-ld=mold"` и `TMPDIR=/dev/shm` (**строго для сборки мутантов в CI, НИКОГДА для рантайма XLSX!**). |
| **Несовместимость `--baseline=skip` и `--timeout-multiplier`** | При `--baseline=skip` `cargo-mutants` не знает baseline-время и требует явный `--timeout`. | В `pr` и `nightly` после `cargo llvm-cov nextest` передавать `--baseline=skip --timeout 60 --no-shuffle`. |
| **Коды возврата `cargo-mutants`** | `0` = all caught, `2` = missed mutants, `3` = timeouts; `1`, `4`, `5`, `6`, `70` = фатальные ошибки сборки/baseline/конфига. | Передавать в парсер `outcomes.json` **только** коды `0`, `2`, `3`; любые иные немедленно валят шаг CI. |
| **OOM-киллер на шарде (`"Failure"`)** | Убитый OOM мутант может занизить знаменатель `viable` и дать ложно-зелёный процент. | `evaluate_outcomes` проверяет `failures == 0` и `tested >= expected_listed` (`cargo mutants --list`). |
| **Аннотация эквивалентных мутантов** | `#[mutants::skip]` требует крейт `mutants = "0.0.5"` в `[dependencies]` (не `[dev-dependencies]`). | Предпочитать `exclude_re` в `.config/mutants.toml`; при точечном подавлении — `#[cfg_attr(test, mutants::skip)]` с обязательным комментарием-обоснованием в PR. |
| **Изоляция рабочего дерева** | `--in-place` меняет файлы на диске и при `SIGKILL` оставляет грязный checkout. | `aifina-ci mutation-gate` создаёт изолированный временный `git worktree` (удаляемый в `Drop`), не пачкая основное рабочее дерево. |

### 3.3 Таблица кодов выхода `aifina-ci` (Anti-Decay & Qualification Gates)

| Код выхода | Подкоманда `aifina-ci` | Причина отказа |
|---:|---|---|
| `11` | `canary` | Негативная канарейка `L01..L17` не поймала эталонное нарушение. |
| `12` | `zero-skip` / `h10-coverage` | Обнаружен `#[ignore]` или `skipped > 0` в любом сьюте. |
| `14` | `mutation-gate` | `kill_score < 90.0%` (или `< 95.0%` на `aifina-authz`), `failures > 0`, `tested < listed` или `viable == 0` в nightly. |
| `15` | `h10-coverage` | Изменился `SHA-256` дерева `src/` во время прогона или покрытие строк ядра `< 90.0%`. |

---

## 4. Матрица верификации и тестов

### 4.1 Обязательные тест-сьюты (`P12.5 §4`)

| Тестовый контур / Файл | Тест-функции / Режим запуска | Ожидаемые ассерты и целевые SLA |
|---|---|---|
| `aifina-vopr/tests/vopr_shrinking_and_determinism.rs` | `two_runs_same_seed_produce_identical_blake3_digest`, `shrinks_synthetic_1kopeck_fx_advance_bug_to_le_7_steps`, `all_15_dst_faults_reachable_under_swarm` | Два независимых прогона `--traces=200 --seed=0xA1F1AA2026` дают побайтово равный `BLAKE3` журнал; преднамеренный дефект потери `1` коп. на 3-м частичном зачёте аванса сжимается с `500` до `<= 7` шагов; все `DST-F01..DST-F15` активируются под `SwarmWeights`. |
| `aifina-vopr` Full Qualification | `aifina-vopr --traces 10000 --steps 500` | `10 000 / 10 000` трасс PASS: `0` нарушений `INV-01..INV-12`, `100%` совпадение `VOPR-01` `online_projection === rebuild_from_genesis`, `0` расхождений `SQLite 3.54 STRICT === PG 19 FORCE RLS`. |
| `aifina-chaos` Full Qualification | `aifina-chaos --all` (`F01..F15`) | `15 / 15` PASS на реальных процессах ОС (`0` in-memory фейков); JSON-отчёт подтверждает `cutover_ms <= 4000` (`F13`), `killswitch_ms < 5` (`F10`), `staff_revoke_ms < 1000` (`F08`), `wasm_trap_ms <= 15` (`F11`). |
| `aifina-ci mutation-gate` | PR: `git diff origin/main...HEAD > target/mutants.diff` + `--in-diff target/mutants.diff` (флаг принимает ФАЙЛ диффа, не git-ref); Nightly: 8 шардов `--shard K/8 --baseline=skip` | `kill_score >= 90.0%` на ядре (`>= 95.0%` на `aifina-authz`), `failures == 0`, `tested == listed`. |
| `aifina-ci h10-coverage` | `cargo llvm-cov nextest` + `zero-skip` | `src/` `SHA-256` неизменен до/после, `skipped == 0`, `ignored == 0`, line coverage `>= 90.0%`. |

### 4.2 Команды приёмки (синхронизировано с `P12.5 §5`)

```bash
set -euo pipefail
MANIFEST="crates/aifina-rs/Cargo.toml"

# 1. Канарейка, замок корпуса, запрет #[ignore] и f32/f64 в aifina-vopr/src
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- canary --expect-file tools/ci_canary_fixtures/expected_canary_hits.json
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- verify-corpus-lock --manifest tools/statutory_harness/vectors.lock.json
# `! cmd` НЕ роняет скрипт под `set -e` (bash игнорирует errexit для инвертированных команд) -> явный `exit 1`.
# rg: 0 = найдено (FAIL), 1 = не найдено (OK), >1 = ошибка поиска (FAIL).
forbid() { local rc=0; rg -n -- "$1" "${@:2}" || rc=$?; [[ "$rc" -eq 1 ]] || { echo "FORBIDDEN/SEARCH ERROR: $1" >&2; exit 1; }; }
forbid '^\s*#\[ignore' crates/aifina-rs/crates configs packs
forbid '\b(f32|f64)\b' crates/aifina-rs/crates/aifina-vopr/src
# Детерминизм VOPR: 0 HashMap/HashSet/RandomState, 0 системных часов и энтропии ОС
forbid '\b(HashMap|HashSet|RandomState|SystemTime|Instant::now|thread_rng|OsRng|from_entropy)\b' crates/aifina-rs/crates/aifina-vopr/src

# 2. Форматирование, Clippy (-D warnings), самотест детерминизма/shrinking и свежесть aifina-ctx
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-vopr -p aifina-chaos -p aifina-ci --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-vopr --test vopr_shrinking_and_determinism
cargo run --manifest-path "$MANIFEST" -p aifina-ctx -- verify-freshness

# 3. Полная квалификация VOPR 10k, Chaos F01..F15, Mutation >= 90%, H10 >= 90% и Full Gate
cargo run --release --manifest-path "$MANIFEST" -p aifina-vopr -- --traces 10000 --steps 500
cargo run --release --manifest-path "$MANIFEST" -p aifina-chaos -- --all
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- mutation-gate --min-score 0.90
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- h10-coverage --min-coverage 0.90
bash tools/bin/aifina-gate.sh full
```
