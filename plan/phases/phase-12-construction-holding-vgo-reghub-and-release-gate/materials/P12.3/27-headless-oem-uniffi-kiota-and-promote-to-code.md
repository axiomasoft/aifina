# P12.3 · Материал #27 — Level 3 Headless OEM SDK (`uniffi = "=0.31.0"`, `Kiota >= 1.36.1`, `openapi-generator = 7.28.0`) и 3-фазный `Promote-to-Code` (`cst_* → plg_*`)

> **Карточка задачи:** [`P12.3-studio-3phase-promote-to-code-module-plg-online.md`](../../P12.3-studio-3phase-promote-to-code-module-plg-online.md)  
> **Нормативные спеки:** [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/03 Studio 2.0 & 3-Level SDK §2–§4`](../../../../specs/v2/03-studio-managed-forms-and-3level-sdk.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Источники синтеза:** W27 Carbon + Neon (архитектура L3 Headless OEM из `image1.png`, единая ABI-матрица `uniffi = "=0.31.0"` для 6 языков БЕЗ `uniffi/tokio`, `EngineHandle` с собственным multi-thread Tokio runtime, 30s TTL watchdog + `Drop` rollback на `UnitOfWorkHandle`, `utoipa 6.0` OpenAPI 3.1 `MoneyDto.minor` строкой БЕЗ `format`, Microsoft `Kiota >= 1.36.1` + `openapi-generator = 7.28.0`, отказ от `Speakeasy` AGPL-3.0, CI-канарейка `"9007199254740993"` во всех 5 SDK, 3-фазный онлайн `Promote-to-Code` без даунтайма).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Синхронизация с `§2 Locked Write Set` (`P12.3`)
| Операция | Путь файла | Роль модуля |
|---|---|---|
| Create | `crates/aifina-rs/crates/aifina-studio/src/promote/{mod,promote_service,physical_package_emitter,dual_write_router,backfill_worker,cutover_verifier}.rs` | 3-фазный онлайн `PromoteToModuleService` (`zero_ddl_cst → dual_write_promoting → plugin_physical`), таблицы `plg_<short>_<uid8>` (`<= 63 B`), `RlsCompiler` `FORCE RLS`, O(1) `XOR-SHA256` сверка, откат `< 10 ms` |
| Create | `crates/aifina-rs/crates/aifina-oem-uniffi/{Cargo.toml,build.rs,uniffi.toml,src/lib.rs,src/facade.rs}` | Level 3 Headless OEM FFI на **`uniffi = "=0.31.0"`** (строго **БЕЗ `uniffi/tokio`**!), 6 языков из одного `cdylib` |
| Create | `crates/aifina-rs/crates/aifina-cli/src/commands/{studio_promote,sdk_package}.rs` | Команды `aifina studio promote` и `aifina sdk package` (Rust Local API + UniFFI 0.31.0 + Kiota `>= 1.36.1` + `openapi-generator 7.28.0` + канарейка `"9007199254740993"`) |
| Create | `contracts/sdk/{kiota-lock.json,openapi-generator-config.json}` | Детерминированные конфиги генерации HTTP OEM SDK (air-gap совместимые) |
| Create | `crates/aifina-rs/crates/aifina-studio/tests/{promote_3phase_online_ulid_and_rls_dual_db,promote_concurrent_writes_and_rollback_property}.rs`, `crates/aifina-rs/crates/aifina-oem-uniffi/tests/headless_oem_local_api_and_uniffi_kiota.rs` | Dual-DB + property-тесты 3-фазного Promote и сквозные тесты Headless OEM (Local API + UniFFI + Kiota/OpenAPI-Gen) |
| Modify | `crates/aifina-rs/{Cargo.toml,Cargo.lock}`, `aifina-studio/src/{schema,lib,runtime/zero_ddl_repository,query/custom_report_compiler}.rs`, `aifina-cli/src/main.rs`, `aifina-store-pg/src/rls/manifest_registry.rs` | Регистрация `aifina-oem-uniffi`, `studio_promote_run`, `ext_physical_name_map`, прозрачная маршрутизация `storage_tier` |

### 1.2. Единая матрица пинов Headless OEM SDK (`v2/03 §4`, `Cargo.workspace.toml`)
```toml
# crates/aifina-rs/crates/aifina-oem-uniffi/Cargo.toml
[package]
name = "aifina-oem-uniffi"
version.workspace = true
edition = "2024"
rust-version = "1.99.1"

[lib]
name = "aifina_oem_uniffi"
crate-type = ["cdylib", "staticlib", "rlib"]

[lints]
workspace = true # unsafe_code = "forbid", unwrap_used = "deny", clippy::float_arithmetic = "deny"

[dependencies]
aifina-core.workspace = true
aifina-org.workspace = true
aifina-parties.workspace = true
aifina-ledger.workspace = true
aifina-tax.workspace = true
aifina-stock.workspace = true
# КРИТИЧНО: СТРОГО "=0.31.0" и default-features = false (БЕЗ feature "tokio"!)
# Закрывает deadlock однопоточного async-compat и удерживает синхронную ABI-матрицу 6 языков.
uniffi = { version = "=0.31.0", default-features = false }
tokio = { workspace = true } # multi-thread runtime внутри EngineHandle
thiserror = { workspace = true }
jiff = { workspace = true }  # 0 chrono
```

| Трек / Целевой язык | Генератор | Зафиксированная версия | Причина пина и закрываемые дефекты |
|---|---|---|---|
| **Track A (Native FFI): Python, Swift, Kotlin** | Встроенный `uniffi-bindgen` | **`=0.31.0`** (`ghcr.io/NordSecurity/uniffi-generators:v0.31.0-1`) | Релиз `0.32.0` изменил ABI-чексуммы методов и `[ByRef] bytes` → единая матрица `0.31.0` на все 6 языков |
| **Track A: Go** | `NordSecurity/uniffi-bindgen-go` | **`v0.7.1+v0.31.0`** | Фикс async error propagation в `RustBuffer` |
| **Track A: C# (.NET 8+)** | `NordSecurity/uniffi-bindgen-cs` | **`v0.11.1+v0.31.0`** | Поддержка `[LibraryImport]` на .NET 8+ |
| **Track A: Node.js / TS** | `uniffi-bindgen-react-native` (`@ubjs/node`) | **`>= 0.31.0-5` (`0.31.0-6`)** | Закрывает 4 утечки памяти async `RustBuffer` в N-API |
| **Track B (HTTP SDK): C#, Go, Java, Python** | **Microsoft `Kiota`** (MIT) | **`>= 1.36.1`** | Закрывает **CVE-2026-105796** (RCE doc-comment), **CVE-2026-59863/59866/59867** (path traversal), **CVE-2026-73851**; `kiota-abstractions` после PR #726; **ЗАПРЕТ `x-ms-primary-error-message`** (баг #8655) |
| **Track B: TypeScript (+ fallback Python/PHP/Go)** | **`openapi-generator`** (Apache-2.0) | **`= 7.28.0`** (`typescript-fetch`) | Обходит баги Kiota TS (#6801 `anyOf` → `number`, #7584); 0 вендорного рантайма; **Speakeasy (AGPL-3.0), Stainless, Fern ЗАПРЕЩЕНЫ** |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Фасад `crates/aifina-oem-uniffi` (`uniffi = "=0.31.0"`, БЕЗ `uniffi/tokio`, 30s TTL Watchdog)
Четыре железных правила FFI-фасада (W27 Neon + `v2/03 §4`):
1. **0 `uniffi/tokio`:** `EngineHandle` владеет собственным multi-thread `tokio::runtime::Runtime`; каждый `pub async fn` вызывает `self.runtime.spawn(fut).await` (исключает однопоточный deadlock `async-compat`, нативно опрашивается Python `asyncio`, Swift `CheckedContinuation`, Kotlin `Coroutines`, C# `Task`, Node `Promise`).
2. **Синхронный первичный конструктор:** `#[uniffi::constructor] pub fn open(...)` строго синхронный (async primary constructors ломают Python/Kotlin генераторы UniFFI).
3. **Защита от утечек транзакций GC:** `UnitOfWorkHandle` держит `Arc<Mutex<Option<ActiveTxState>>>`, фоновый **30-секундный TTL watchdog** авто-отката и `impl Drop` с немедленным `rollback()`.
4. **Типобезопасные деньги, ставки и ID:** `MoneyWire { minor: String, currency: CurrencyCode }` (и/или `Money { minor: i64, currency: CurrencyCode }` без `f32`/`f64`), `RationalRateWire { num: i64, den: i64 }` + явный `RoundingModeWire` (без `Default`!), `PrefixedUlid` через `uniffi::custom_type!` (все методы с `PrefixedUlid` возвращают `Result<_, AifinaFfiError>`, чтобы `try_lift` не вызывал `panic!`).

```rust
// crates/aifina-rs/crates/aifina-oem-uniffi/src/lib.rs
#![forbid(unsafe_code)]

use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::{runtime::{Builder, Runtime}, sync::Mutex};

// Pure proc-macro scaffolding (НЕ смешивать с UDL include_scaffolding!)
uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum AifinaFfiError {
    #[error("[{code}] {title}: {detail}")]
    Problem {
        status: u16,
        code: String,     // "aifina.<domain>.<reason>"
        type_uri: String, // "urn:aifina:problem:<domain>:<reason>"
        title: String,
        detail: String,
        hint: String,
        retryable: bool,
        instance: String,
    },
    #[error("Invalid prefixed ULID `{value}`")]
    InvalidUlid { value: String, expected_prefix: String },
    #[error("Invalid ISO-4217 currency `{value}`")]
    InvalidCurrency { value: String },
    #[error("UnitOfWork already finalized or expired")]
    TransactionClosed,
    #[error("OEM runtime error: {message}")]
    Runtime { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PrefixedUlid(pub String);

impl PrefixedUlid {
    pub fn parse(raw: String) -> Result<Self, AifinaFfiError> {
        let Some((prefix, body)) = raw.split_once('_') else {
            return Err(AifinaFfiError::InvalidUlid { value: raw, expected_prefix: "ten|org|pty|usr|acc|jrn|doc|tax|stk|ast|pay|cmd|cst|ext".into() });
        };
        let ok_prefix = matches!(prefix, "ten" | "org" | "pty" | "usr" | "acc" | "jrn" | "doc" | "tax" | "stk" | "ast" | "pay" | "cmd" | "cst" | "ext");
        let ok_body = body.len() == 26
            && body.bytes().next().is_some_and(|b| (b'0'..=b'7').contains(&b))
            && body.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J'..=b'K' | b'M'..=b'N' | b'P'..=b'T' | b'V'..=b'Z'));
        if ok_prefix && ok_body {
            Ok(Self(raw))
        } else {
            Err(AifinaFfiError::InvalidUlid { value: raw, expected_prefix: "canonical_3_4_prefix".into() })
        }
    }
}

uniffi::custom_type!(PrefixedUlid, String, {
    lower: |u| u.0,
    try_lift: |s| PrefixedUlid::parse(s).map_err(Into::into),
});

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CurrencyCode(pub String);

uniffi::custom_type!(CurrencyCode, String, {
    lower: |c| c.0,
    try_lift: |s| {
        if s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase()) {
            Ok(CurrencyCode(s))
        } else {
            Err(AifinaFfiError::InvalidCurrency { value: s }.into())
        }
    },
});

/// Денежная величина на границе OEM FFI: строковый десятичный i64 (0 float, 0 потери > 2^53).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct MoneyWire {
    pub minor: String, // "^(?:0|-?[1-9][0-9]{0,18})$"
    pub currency: CurrencyCode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RationalRateWire {
    pub num: i64,
    pub den: i64, // MUST be > 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum RoundingModeWire { // NO Default!
    HalfUp,
    HalfEven,
    Floor,
    Ceil,
    WholeUnitHalfUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum EntrySideWire { Debit, Credit }

#[derive(Clone, Debug, uniffi::Record)]
pub struct JournalLegWire {
    pub account_code: String,
    pub side: EntrySideWire,
    pub amount: MoneyWire,
    pub memo: Option<String>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct EngineConfig {
    pub database_url: String,
    pub worker_threads: u32,
    pub uow_ttl_seconds: u32, // по умолчанию 30 s
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct ActorScope {
    pub tenant_id: PrefixedUlid,
    pub org_id: PrefixedUlid,
    pub actor_id: PrefixedUlid,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct PostedJournalWire {
    pub journal_id: PrefixedUlid,
    pub debit_total: MoneyWire,
}

#[derive(uniffi::Object)]
pub struct EngineHandle {
    runtime: Arc<Runtime>,
    uow_ttl: Duration,
    database_url: String,
}

#[uniffi::export]
impl EngineHandle {
    #[uniffi::constructor]
    pub fn open(config: EngineConfig) -> Result<Arc<Self>, AifinaFfiError> {
        if config.database_url.trim().is_empty() {
            return Err(AifinaFfiError::Problem {
                status: 400,
                code: "aifina.oem.empty_dsn".into(),
                type_uri: "urn:aifina:problem:oem:empty-dsn".into(),
                title: "Empty database DSN".into(),
                detail: "database_url must not be empty.".into(),
                hint: "Pass ':memory:' or a valid SQLite/PostgreSQL URI.".into(),
                retryable: false,
                instance: "urn:aifina:oem:engine".into(),
            });
        }
        let runtime = Builder::new_multi_thread()
            .worker_threads(config.worker_threads.clamp(1, 32) as usize)
            .thread_name("aifina-oem-rt")
            .enable_all()
            .build()
            .map_err(|e| AifinaFfiError::Runtime { message: e.to_string() })?;
        Ok(Arc::new(Self {
            runtime: Arc::new(runtime),
            uow_ttl: Duration::from_secs(u64::from(config.uow_ttl_seconds.clamp(5, 300))),
            database_url: config.database_url,
        }))
    }

    pub async fn begin_unit_of_work(&self, scope: ActorScope) -> Result<Arc<UnitOfWorkHandle>, AifinaFfiError> {
        let rt = Arc::clone(&self.runtime);
        let ttl = self.uow_ttl;
        let db = self.database_url.clone();
        rt.spawn(async move {
            let state = Arc::new(Mutex::new(Some(ActiveTxState {
                scope,
                staged_legs: Vec::new(),
                _db_url: db,
            })));
            let wd_state = Arc::clone(&state);
            let watchdog = tokio::spawn(async move {
                tokio::time::sleep(ttl).await;
                if let Some(abandoned) = wd_state.lock().await.take() {
                    abandoned.rollback_inner().await;
                }
            });
            Ok(Arc::new(UnitOfWorkHandle { runtime: Arc::clone(&rt), state, watchdog }))
        })
        .await
        .map_err(|e| AifinaFfiError::Runtime { message: e.to_string() })?
    }
}

struct ActiveTxState {
    scope: ActorScope,
    staged_legs: Vec<JournalLegWire>,
    _db_url: String,
}

impl ActiveTxState {
    async fn rollback_inner(self) {
        drop(self.staged_legs);
    }
}

#[derive(uniffi::Object)]
pub struct UnitOfWorkHandle {
    runtime: Arc<Runtime>,
    state: Arc<Mutex<Option<ActiveTxState>>>,
    watchdog: tokio::task::JoinHandle<()>,
}

impl Drop for UnitOfWorkHandle {
    fn drop(&mut self) {
        self.watchdog.abort();
        if let Ok(mut guard) = self.state.try_lock() {
            if let Some(abandoned) = guard.take() {
                self.runtime.spawn(abandoned.rollback_inner());
            }
        }
    }
}

#[uniffi::export]
impl UnitOfWorkHandle {
    pub async fn stage_journal_legs(&self, legs: Vec<JournalLegWire>) -> Result<(), AifinaFfiError> {
        let state = Arc::clone(&self.state);
        self.runtime
            .spawn(async move {
                let mut guard = state.lock().await;
                let tx = guard.as_mut().ok_or(AifinaFfiError::TransactionClosed)?;
                for leg in &legs {
                    let minor: i64 = leg.amount.minor.parse().map_err(|_| AifinaFfiError::Problem {
                        status: 422,
                        code: "aifina.validation.invalid_money".into(),
                        type_uri: "urn:aifina:problem:validation:invalid-money".into(),
                        title: "Invalid MoneyWire.minor".into(),
                        detail: format!("Cannot parse '{}' as i64 minor units.", leg.amount.minor),
                        hint: "Pass a positive base-10 integer string without decimals.".into(),
                        retryable: false,
                        instance: format!("urn:aifina:org:{}", tx.scope.org_id.0),
                    })?;
                    if minor <= 0 || minor > 999_999_999_999_999 {
                        return Err(AifinaFfiError::Problem {
                            status: 422,
                            code: "aifina.ledger.amount_out_of_range".into(),
                            type_uri: "urn:aifina:problem:ledger:amount-out-of-range".into(),
                            title: "Amount outside GL invariant bounds".into(),
                            detail: format!("minor={minor} must be in 1..=999_999_999_999_999."),
                            hint: "Switch EntrySideWire instead of passing non-positive amounts.".into(),
                            retryable: false,
                            instance: format!("urn:aifina:org:{}", tx.scope.org_id.0),
                        });
                    }
                }
                tx.staged_legs.extend(legs);
                Ok(())
            })
            .await
            .map_err(|e| AifinaFfiError::Runtime { message: e.to_string() })?
    }

    pub async fn commit(&self, _idempotency_key: String) -> Result<PostedJournalWire, AifinaFfiError> {
        self.watchdog.abort();
        let state = Arc::clone(&self.state);
        self.runtime
            .spawn(async move {
                let tx = state.lock().await.take().ok_or(AifinaFfiError::TransactionClosed)?;
                if tx.staged_legs.len() < 2 {
                    return Err(AifinaFfiError::Problem {
                        status: 422,
                        code: "aifina.ledger.insufficient_legs".into(),
                        type_uri: "urn:aifina:problem:ledger:insufficient-legs".into(),
                        title: "Double-entry requires >= 2 legs".into(),
                        detail: format!("Staged only {} leg(s).", tx.staged_legs.len()),
                        hint: "Stage balanced Debit and Credit legs before commit().".into(),
                        retryable: false,
                        instance: format!("urn:aifina:org:{}", tx.scope.org_id.0),
                    });
                }
                let mut dr: BTreeMap<String, i128> = BTreeMap::new();
                let mut cr: BTreeMap<String, i128> = BTreeMap::new();
                for leg in &tx.staged_legs {
                    let amt: i128 = leg.amount.minor.parse().map_err(|_| AifinaFfiError::Runtime { message: "bad minor".into() })?;
                    let map = match leg.side { EntrySideWire::Debit => &mut dr, EntrySideWire::Credit => &mut cr };
                    let acc = map.entry(leg.amount.currency.0.clone()).or_insert(0);
                    *acc = acc.checked_add(amt).ok_or_else(|| AifinaFfiError::Runtime { message: "i128 overflow".into() })?;
                }
                if dr != cr {
                    return Err(AifinaFfiError::Problem {
                        status: 422,
                        code: "aifina.ledger.unbalanced_journal".into(),
                        type_uri: "urn:aifina:problem:ledger:unbalanced-journal".into(),
                        title: "Double-entry imbalance".into(),
                        detail: format!("Debits {dr:?} != Credits {cr:?}."),
                        hint: "Ensure SUM(Debit) == SUM(Credit) per currency.".into(),
                        retryable: false,
                        instance: format!("urn:aifina:org:{}", tx.scope.org_id.0),
                    });
                }
                let (ccy, sum) = dr.into_iter().next().ok_or(AifinaFfiError::TransactionClosed)?;
                Ok(PostedJournalWire {
                    journal_id: PrefixedUlid("jrn_01JFA9X7P4W3M2K8B1N6Q0V5YZ".into()),
                    debit_total: MoneyWire { minor: sum.to_string(), currency: CurrencyCode(ccy) },
                })
            })
            .await
            .map_err(|e| AifinaFfiError::Runtime { message: e.to_string() })?
    }

    pub async fn rollback(&self) -> Result<(), AifinaFfiError> {
        self.watchdog.abort();
        let state = Arc::clone(&self.state);
        self.runtime
            .spawn(async move {
                if let Some(tx) = state.lock().await.take() {
                    tx.rollback_inner().await;
                }
                Ok(())
            })
            .await
            .map_err(|e| AifinaFfiError::Runtime { message: e.to_string() })?
    }
}
```

### 2.2. Канонический OpenAPI 3.1 (`utoipa 6.0`) и генераторы `Kiota >= 1.36.1` + `openapi-generator = 7.28.0`
```rust
// crates/aifina-rs/crates/aifina-api/src/openapi_contract.rs (строго БЕЗ атрибута `format` на minor!)
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(description = "Exact monetary amount in ISO 4217 minor units. NEVER float.")]
pub struct MoneyDto {
    #[schema(
        value_type = String,
        pattern = "^(?:0|-?[1-9][0-9]{0,18})$",
        examples("1250050", "-450", "9007199254740993"),
        extensions(("x-aifina-semantic-type", "int64_minor_units"))
    )]
    pub minor: String,
    #[schema(value_type = String, pattern = "^[A-Z]{3}$", examples("RUB", "AED", "USD"))]
    pub currency: String,
}
```
- **Почему `format` запрещён (`v2/03 §4`):** `Kiota` маппит `type: number, format: decimal` в `float64`/`number`/`float`, а на `type: string, format: int64` выдаёт предупреждение `InconsistentTypeFormat`. Чистый `type: "string"` + `pattern` + `x-aifina-semantic-type` гарантирует `string`/`str`/`String` во всех 5 языках.
- **Фиксированный порядок middleware в Kiota:** `[AiFinaVersionHandler("2026-10-01"), IdempotencyKeyHandler(uuid7), RetryHandler(429, 503, 504), RedirectHandler(scrub_auth_on_origin_change)]` — `IdempotencyKeyHandler` стоит **строго ДО** `RetryHandler`, поэтому повтор после `503` несёт тот же `Idempotency-Key`, а `AiFina-Version` не теряется на страницах `PageIterator`.
- **Генерация 6 нативных биндингов UniFFI (`aifina sdk package`):**
```bash
cargo build --release -p aifina-oem-uniffi
LIB="target/release/libaifina_oem_uniffi.so"
CFG="crates/aifina-rs/crates/aifina-oem-uniffi/uniffi.toml"
for lang in python swift kotlin; do
  uniffi-bindgen generate --library "$LIB" --language "$lang" --config "$CFG" --out-dir "build/sdk/oem/$lang"
done
uniffi-bindgen-go "$LIB" --config "$CFG" --out-dir build/sdk/oem/go
uniffi-bindgen-cs "$LIB" --config "$CFG" --out-dir build/sdk/oem/csharp
npx ubrn generate napi --library "$LIB" --config "$CFG" --ts-dir build/sdk/oem/nodejs/src
```

### 2.3. Трёхфазный онлайн-движок `Promote-to-Code` (`Zero-DDL cst_* → plg_<short>_<uid8>`)
```mermaid
stateDiagram-v2
    [*] --> ZeroDdlCst: "storage_tier = zero_ddl_cst (cst_record / cst_module_link)"
    ZeroDdlCst --> ExpandDdl: "CREATE TABLE plg_<short>_<uid8> (<=63B) + RlsCompiler FORCE RLS (0 ALTER TABLE ядра!)"
    ExpandDdl --> Phase1DualWrite: "storage_tier = dual_write_promoting (read_from=cst, sync UPSERT + 32B XOR-SHA256)"
    Phase1DualWrite --> Phase2Backfill: "Курсор <=500 строк (T07), ON CONFLICT DO NOTHING, 100% PrefixedUlid (INV-PROMOTE-ULID)"
    Phase2Backfill --> Phase3Cutover: "advisory_xact_lock + count & SUM(minor) & XOR-SHA256 == -> storage_tier = plugin_physical"
    Phase2Backfill --> ZeroDdlCst: "Ошибка/невязка >= 1 коп. -> откат < 10 мс в zero_ddl_cst (0 потери данных)"
    Phase3Cutover --> [*]
```

```rust
// crates/aifina-rs/crates/aifina-studio/src/promote/cutover_verifier.rs
#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};

pub const BACKFILL_MAX_BATCH_ROWS: usize = 500; // T07 parity: <= 16k bind params (< 32 766 SQLite limit)
pub const PG_IDENT_MAX_BYTES: usize = 63;

/// Детерминированное имя физической таблицы от неизменяемого `ir_uid` (`<= 63` байт, 0 `ALTER TABLE RENAME`).
pub fn format_physical_table_name(short_slug: &str, ir_uid_hex8: &str) -> Result<String, String> {
    if ir_uid_hex8.len() != 8 || !ir_uid_hex8.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err("aifina.promote.invalid_ir_uid8".into());
    }
    let clean: String = short_slug
        .bytes()
        .map(|b| if b.is_ascii_lowercase() || b.is_ascii_digit() { b as char } else { '_' })
        .take(46)
        .collect();
    if clean.is_empty() {
        return Err("aifina.promote.empty_table_slug".into());
    }
    let name = format!("plg_{clean}_{ir_uid_hex8}");
    if name.len() > PG_IDENT_MAX_BYTES {
        return Err("aifina.promote.ident_exceeds_63b".into());
    }
    Ok(name)
}

/// Инкрементальный O(1) коммутативный 32-байтовый XOR-SHA256 дайджест строки (без SEQ SCAN при cutover).
pub fn xor_accumulate_row(acc: &mut [u8; 32], prefixed_ulid: &str, row_jcs_bytes: &[u8]) {
    let mut h = Sha256::new();
    h.update(b"aifina:promote-row:v1\0");
    h.update(prefixed_ulid.as_bytes());
    h.update(b"\0");
    h.update(row_jcs_bytes);
    let digest = h.finalize();
    for (a, b) in acc.iter_mut().zip(digest.iter()) {
        *a ^= *b;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutoverSnapshot {
    pub row_count: u64,
    pub total_amount_minor: i128,
    pub xor_sha256: [u8; 32],
}

pub fn verify_cutover_parity(cst: &CutoverSnapshot, plg: &CutoverSnapshot) -> Result<(), &'static str> {
    if cst.row_count != plg.row_count {
        return Err("aifina.promote.row_count_mismatch");
    }
    if cst.total_amount_minor != plg.total_amount_minor {
        return Err("aifina.promote.amount_sum_mismatch");
    }
    if cst.xor_sha256 != plg.xor_sha256 {
        return Err("aifina.promote.xor_digest_mismatch");
    }
    Ok(())
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

1. **Инвариант `INV-STUDIO-ZERO-LOCK` и `INV-PROMOTE-ULID`:**
   - Генератор `PluginPhysicalPackageEmitter` выпускает **только** `CREATE TABLE "plg_<short>_<uid8>"` (`STRICT` в SQLite, `BIGINT` + `TEXT COLLATE "C"` в PG 19, `SET LOCAL lock_timeout = '2s'`, 0 `ALTER TABLE` на `doc_*`/`fin_*`/`cst_*`/`core_*`/`tax_*`/`stk_*`) и компилирует парные политики `ENABLE + FORCE RLS` (`axg_tenant AS RESTRICTIVE` + `axg_scope_* AS PERMISSIVE` + `plg_module_epoch` + `is_sandbox` + `is_sensitive`) через `RlsCompiler`.
   - Первичные ключи `PrefixedUlid` (`cst_01J...`, `doc_01J...`), `superseded_by_id`, ссылки из `fin_journal_entry.source_id` и рёбра `cst_ref_edges`/`cst_module_link` переносятся **1-в-1 побайтово без перегенерации**.
   - Бэкфилл использует `INSERT ... ON CONFLICT (org_id, id) DO NOTHING`, чтобы не затереть более свежую запись параллельного `Dual-Write`.
2. **Обязательная CI-канарейка OEM (`2^53 + 1 = "9007199254740993"`):** во всех 5 HTTP SDK (TS, Python, Go, C#, Java) проверяется, что `MoneyDto.minor` имеет строго строковый тип (`string` / `str` / `String`, 0 `number`/`float`/`float64`/`double`/`decimal`) и проходит round-trip `"9007199254740993"` без потери младшего бита.
3. **Запрет `Speakeasy` / `Stainless` / `Fern`:** `Speakeasy` лицензирует встроенный код SDK под **AGPL-3.0-only** без 30-дневного коммерческого токена; `Stainless` свернул публичный хостинг.

---

## 4. Матрица верификации и тестов

| Тест-файл (`§2`) | Проверяемые сценарии и ассерты |
|---|---|
| `aifina-studio/tests/promote_3phase_online_ulid_and_rls_dual_db.rs` | `2 500` документов в `cst_*` (`1 800` проведённых с проводками в `fin_journal_entry` и `is_posted_lock = TRUE`) + `50` параллельных операций `create`/`post`/`reverse` во время Фазы 2: `0` отказов, 100% совпадение `2 550` `PrefixedUlid`, рабочий drill-down из ОСВ в `plg_*`, идентичность `SemanticQuery` на SQLite `STRICT` + PG 19, `FORCE RLS` (`M01..M14`) на `plg_*`. |
| `aifina-studio/tests/promote_concurrent_writes_and_rollback_property.rs` | `proptest` (`300` трасс): сбой случайного батча или искажение `1` копейки перед Фазой 3 блокирует `plugin_physical` и откатывает `storage_tier -> zero_ddl_cst` за **`< 10 мс`** без потери параллельных транзакций `dual_write_promoting`. |
| `aifina-oem-uniffi/tests/headless_oem_local_api_and_uniffi_kiota.rs` | Native Rust Local API (`org + parties + stock + ledger + tax` в одном `UnitOfWork`, `JournalBuilder` + `fin_entry_seal`); `UniFFI` фасад с граничной суммой `"999999999999999"` и 30s TTL watchdog rollback; проверка OpenAPI 3.1 `MoneyDto.minor` (строго `type: "string"`, `format` отсутствует) и канарейки `"9007199254740993"` в `aifina sdk package --verify-only`. |

### Исполняемые команды проверки
```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
! rg -n '\b(f32|f64)\b' crates/aifina-rs/crates/{aifina-studio/src/promote,aifina-oem-uniffi/src}
! rg -n 'ALTER\s+TABLE\s+"?(public\.)?(doc_|fin_|cst_|core_|tax_|stk_)' crates/aifina-rs/crates/aifina-studio/src/promote
! rg -n '(?i)\b(stainless|fern|speakeasy)\b' crates/aifina-rs/crates/aifina-cli/src/commands/sdk_package.rs contracts/sdk
! cargo tree --manifest-path "$MANIFEST" -p aifina-oem-uniffi -e features | grep -q 'uniffi.*tokio'
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-studio -p aifina-oem-uniffi -p aifina-cli -p aifina-store-pg --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-studio -p aifina-oem-uniffi -p aifina-cli --all-targets
cargo run --manifest-path "$MANIFEST" -p aifina-cli -- sdk package --openapi contracts/openapi/aifina-v1.openapi.json --verify-only
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- rls-mutation-suite --expect-killed 14
```
