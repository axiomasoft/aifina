# P1.6 · Материал #29 — `crates/aifina-client-bridge` (`FRB v2.13`), Dart Workspace, Windows Skia Opt-Out, WAL Lifecycle, Hardware Tokens и `aifina-launcher` (`TUF Slot A / Slot B`)

> **Карточка задачи:** [`P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md`](../../P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md)
> **Нормативные спеки (АБСОЛЮТНЫЙ ПРИОРИТЕТ):** [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/05`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`v2/07`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Статус:** Самодостаточный механический чертёж для исполнителя `P1.6` (синтез Carbon + Neon `#29`, сведённый по законам `specs/v2`).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Точное соответствие `P1.6 §2 Locked Write Set`

| Слой / Крейт / Пакет | Файлы в `§2 Locked Write Set` | Роль в механике моста и автообновления |
|---|---|---|
| **Корневые конфиги тулчейна** | `rust-toolchain.toml`, `.cargo/config.toml` | Фиксация `rustc = "1.99.1"` (12 триплетов), `rustc-wrapper = "sccache"`, внешний `target-dir = "target/frb-native"` (обход `FRB #3296`), Android 16 КБ ELF |
| **`crates/aifina-rs/crates/aifina-client-bridge/`** | `Cargo.toml`, `src/lib.rs`, `src/api.rs` (+ `src/runtime.rs`) | Единственный владелец `frb_generated.rs` (`crate-type = ["cdylib", "staticlib"]`, `panic = "unwind"`, `strip = "none"`, `0` `chrono`, `0` Web WASM) |
| **`crates/aifina-rs/crates/aifina-store-sqlite/`** | `src/os_secret_store.rs`, `src/standalone_db_opener.rs` | `OsSecretStorePort` (`SLOT_1_OS_VAULT` на 5 ОС), `sqlite3_key_v2` (обход `rusqlite #1923/#1924`), `BEGIN IMMEDIATE`, WAL checkpoint / `suspend_storage` |
| **`crates/aifina-rs/crates/aifina-launcher/`** | `Cargo.toml`, `src/main.rs`, `src/lib.rs`, `src/tuf_aup_bundle_verifier.rs`, `src/slot_ab_coordinator.rs`, `tests/slot_ab_autoupdate_and_rollback.rs` | `0`-зависимостный от Flutter/GTK/DirectX нативный Rust-лаунчер: `tough >= 0.24.0` (4 роли Ed25519 TUF `.aup`) + конечный автомат `Slot A / Slot B` + `15 s` watchdog |
| **`apps/aifina-client/` (Dart Pub Workspace)** | `pubspec.yaml`, `packages/aifina_contracts/`, `packages/aifina_ui/`, `packages/aifina_bridge/{flutter_rust_bridge.yaml,hook/build.dart}`, `windows/runner/main.cpp`, `lib/aifina_client.dart`, `lib/main_desktop.dart`, `lib/src/transport/aifina_transport.dart`, `test/thin_client_transport_test.dart` | Thin Flutter Native Desktop & Mobile ONLY (`0%` логики, `0%` БД, `0%` Flutter Web), обход `#3296` через `prebuilt_lib_dir`, Windows Skia opt-out `< 400 ms`, `window_manager ^0.7.2` |
| **Удаляемое легаси** | `crates/aifina-ffi/src/lib.rs`, `packages/aifina_rust_bridge/` | Удаляются полностью; `storage_safety_gate.rs` переносится в `aifina-store-sqlite`, `pkcs11_bridge.rs` — в `aifina-crypto-gost` |

### 1.2. Зафиксированные пины версий и жёсткие запреты

| Компонент | Нормативный пин (`specs/v2` + `Cargo.workspace.toml`) | Обязательные флаги / запреты |
|---|---|---|
| **Rust Toolchain** | `channel = "1.99.1"` (Edition 2024, `resolver = "3"`) | Запрещены плавающие `stable`/`beta`/`nightly` (блокируются `native_toolchain_rust`) |
| **FRB Runtime & Hooks** | `flutter_rust_bridge = "=2.13.0"`, `flutter_rust_bridge_hooks`, `native_toolchain_rust >= 1.1.1` | `default-features = false`, `features = ["rust-async", "thread-pool", "backtrace", "log"]` (**0 `chrono`!** `RUSTSEC-2026-0543`); `panic = "unwind"` во всех профилях |
| **Flutter / Dart SDK** | Flutter `3.50` / Dart `3.14` (минимум `3.47 / 3.13`) | Депрекация встроенных `material.dart`/`cupertino.dart` → модульные пакеты `material_ui`; **0 Flutter Web** (`dart:js`, `dart:html`, `package:js`, `skwasm`) |
| **Window & Lifecycle** | `window_manager: ^0.7.2` (поверх `nativeapi`) | **`windowManager.destroy()` ЗАПРЕЩЁН** (access violation `0xC0000005` в `flutter_windows.dll`, `#478`); строго `setPreventClose(false)` + `close()` |
| **SQLite + Шифрование** | `rusqlite = "=0.43.0"` + `[patch.crates-io] libsqlite3-sys` (`crates/aifina-libsqlite3-sys`, `sqlite3mc-src = "=207.1.0"`, SQLite `3.54.1`) | Без `bundled`/`bundled-sqlcipher`; ключ строго `libsqlite3_sys::sqlite3_key_v2` (бан `pragma_update("key")` `#1923/#1924`); `fallback-sqlcipher` (`sqlcipher-src = "=421.0.0"`) только по триггеру `v2/05 §1.1` |
| **OS Keyring (`SLOT_1`)** | Win: `windows-sys 0.59` (DPAPI); macOS: `apple-native-keyring-store 1.0.3` + `security-framework 3.7.0`; Linux: `oo7 0.7.0` (`native_crypto`) + `linux-keyutils-keyring-store 1.0.0`; iOS: `security-framework 3.7.0`; Android: `android-native-keyring-store 1.0.0` + `ndk-context =0.1.1` + `jni =0.21.1` | Запрещены `windows-native-keyring-store` (тянет 1 МБ `regex` + лимит CredMan `2 560 B`) и `local_auth` bool для `HumanActorProof` |
| **Hardware Tokens (ЭП)** | Desktop: `cryptoki >= 0.12.1`; iOS: `RtPcsc.framework >= 5.5.0` + `rtpkcs11ecp.framework`; Android: `rtpcsc >= 2.5.0` AAR (16 КБ ELF) + `librtpkcs11ecp.so` | На macOS — изолированный дочерний процесс `aifina-pkcs11-helper` по Unix-сокету (без `disable-library-validation` на главном `.app`) |
| **TUF Auto-Updater** | `tough = ">=0.24.0"` (`ExpirationEnforcement::Safe`) | Закрывает `CVE-2025-2885..2888` и `CVE-2026-6966..6968`; `0` `Litestream` |
| **Запрещённые паттерны FRB** | **`#[frb(opaque)]` / `RustAutoOpaque` / `ZeroCopyBuffer<T>` ЗАПРЕЩЕНЫ** | Строго явный `crate::frb_generated::RustOpaque<T>` (`T: Send + Sync`) и сырой `Vec<u8>` под CST+DCO (`full_dep: true`) |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Конфигурация Workspace, `Cargo.toml`, `rust-toolchain.toml`, `.cargo/config.toml` и обход FRB Issue #3296

```toml
# rust-toolchain.toml (корень монорепозитория — плавающие каналы запрещены native_toolchain_rust)
[toolchain]
channel = "1.99.1"
profile = "minimal"
components = ["rustfmt", "clippy"]
targets = [
  "x86_64-pc-windows-msvc",
  "aarch64-pc-windows-msvc",
  "aarch64-apple-darwin",
  "x86_64-apple-darwin",
  "x86_64-unknown-linux-gnu",
  "aarch64-unknown-linux-gnu",
  "aarch64-apple-ios",
  "aarch64-apple-ios-sim",
  "x86_64-apple-ios",
  "aarch64-linux-android",
  "armv7-linux-androideabi",
  "x86_64-linux-android",
]
```

```toml
# .cargo/config.toml (корень монорепозитория — читается Cargo в обход очистки env в hooks_runner)
[build]
rustc-wrapper = "sccache"
# Внешний target-dir вне дерева Dart-пакета исключает "Files modified during build" (FRB #3296)
target-dir = "target/frb-native"

[target.aarch64-linux-android]
rustflags = ["-C", "link-arg=-Wl,-z,max-page-size=16384", "-C", "link-arg=-Wl,-z,common-page-size=16384"]

[target.x86_64-linux-android]
rustflags = ["-C", "link-arg=-Wl,-z,max-page-size=16384", "-C", "link-arg=-Wl,-z,common-page-size=16384"]
```

```toml
# crates/aifina-rs/crates/aifina-client-bridge/Cargo.toml
[package]
name = "aifina-client-bridge"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[lib]
name = "aifina_client_bridge"
# Оба типа обязательны для native_toolchain_rust (iOS static/XCFramework + Desktop/Android cdylib)
crate-type = ["cdylib", "staticlib"]

[dependencies]
# Тонкий FFI-фасад поверх rlib-крейтов ядра (rlib на 100% кэшируется sccache в CI)
aifina-core.workspace = true
aifina-ports.workspace = true
aifina-store-sqlite.workspace = true
aifina-studio.workspace = true
aifina-analytics.workspace = true
aifina-render.workspace = true
aifina-crypto-gost.workspace = true

flutter_rust_bridge.workspace = true # =2.13.0, default-features = false, ["rust-async","thread-pool","backtrace","log"], 0 chrono!
tokio = { workspace = true, default-features = false, features = ["rt-multi-thread", "sync", "time", "macros"] }
tokio-util.workspace = true
jiff.workspace = true
serde.workspace = true
serde_json.workspace = true
thiserror.workspace = true
log = "0.4"
tracing.workspace = true
zeroize.workspace = true

[features]
default = ["native-c-abi"]
native-c-abi = []
desktop-pkcs11 = ["aifina-crypto-gost/pkcs11-hardware"]
mobile-nfc = []
biometric-proof = []
test-hooks = []

# Узкое разрешение unsafe только для автогенерированного frb_generated.rs
[lints.rust]
unsafe_code = "deny"
```

> **Профили сборки (`crates/aifina-rs/Cargo.toml`):** во всех профилях (`dev`, `release`) строго `panic = "unwind"` (при `abort` процесс Flutter падает до `CatchUnwindWithBacktrace`), в `release` — `strip = "none"` (CI выносит `.pdb`/`.dSYM`/`.debug` для стеков Windows `FRB #2200`). В CI с `sccache` выставляются `CARGO_INCREMENTAL=0` и `SCCACHE_BASEDIRS`.

#### Dart Pub Workspace и `hook/build.dart` (0 вызовов Cargo в `flutter test`)

```yaml
# apps/aifina-client/pubspec.yaml (КОРЕНЬ Dart Pub Workspace И само приложение: lib/aifina_client.dart, lib/main_desktop.dart; hooks.user_defines читается ТОЛЬКО здесь!)
# Каждый член packages/* обязан объявить `resolution: workspace` в своём pubspec.yaml.
name: aifina_client
publish_to: none
environment:
  sdk: ^3.14.0
  flutter: ">=3.47.0 <4.0.0"

dependencies:
  flutter:
    sdk: flutter
  window_manager: ^0.7.2
  aifina_contracts: any   # разрешается из workspace
  aifina_bridge: any      # разрешается из workspace

workspace:
  - packages/aifina_contracts   # Чистые DTO + AifinaTransport (0 build-хуков)
  - packages/aifina_ui          # Все экраны, MDI, AxDataGrid (flutter test < 3 s на моках, 0 Cargo)
  - packages/aifina_bridge      # Единственный пакет с hook/build.dart и frb_generated.io.dart

hooks:
  user_defines:
    aifina_bridge:
      # Указать путь к кэшу готовых .dll/.dylib/.so для мгновенного обхода FRB Issue #3296
      prebuilt_lib_dir: null
      build_mode: release
```

```yaml
# apps/aifina-client/packages/aifina_bridge/flutter_rust_bridge.yaml
rust_input: crate::api
rust_root: ../../../../crates/aifina-rs/crates/aifina-client-bridge/
dart_output: lib/src/rust/
dart_entrypoint_class_name: AifinaRustLib
full_dep: true      # Обязательно для CST+DCO кодека и zero-copy Vec<u8>
web: false          # 0% Flutter Web по контракту AiFina 2.0
stop_on_error: true
dart_collection_deep_equality: true
```

```dart
// apps/aifina-client/packages/aifina_bridge/hook/build.dart
import 'dart:io';
import 'package:code_assets/code_assets.dart';
import 'package:flutter_rust_bridge_hooks/flutter_rust_bridge_hooks.dart';
import 'package:hooks/hooks.dart';

const String _kAssetName = 'src/rust/frb_generated.io.dart';
const String _kCrateName = 'aifina_client_bridge';
const String _kCrateRelPath = '../../../../crates/aifina-rs/crates/aifina-client-bridge';

void main(List<String> args) async {
  await build(args, (BuildInput input, BuildOutputBuilder output) async {
    if (!input.config.buildCodeAssets) return;

    final targetOS = input.config.code.targetOS;
    final targetArch = input.config.code.targetArchitecture;

    // Обход FRB Issue #3296: регистрация предсобранного CodeAsset без вызова Cargo
    final prebuiltRaw = input.userDefines.path('prebuilt_lib_dir');
    if (prebuiltRaw != null) {
      // Uri.resolve() без завершающего '/' ЗАМЕНЯЕТ последний сегмент (кэш искался бы уровнем выше)
      final prebuiltUri = prebuiltRaw.path.endsWith('/')
          ? prebuiltRaw
          : prebuiltRaw.replace(path: '${prebuiltRaw.path}/');
      final libFileName = _dylibFileName(targetOS, _kCrateName);
      final candidate = File.fromUri(
        prebuiltUri.resolve('${targetOS.name}_${targetArch.name}/$libFileName'),
      );
      if (candidate.existsSync()) {
        output.assets.code.add(
          CodeAsset(
            package: input.packageName,
            name: _kAssetName,
            linkMode: DynamicLoadingBundled(),
            file: candidate.uri,
          ),
        );
        // Отслеживаем строго бинарник — исключает ложный рестарт из-за .d (dep-info)
        output.dependencies.add(candidate.uri);
        return;
      }
    }

    final modeStr = input.userDefines['build_mode'] as String?;
    final buildMode = modeStr == 'debug'
        ? FlutterRustBridgeBuildMode.debug
        : FlutterRustBridgeBuildMode.release;

    await FlutterRustBridgeNativeAssetsBuilder(
      assetName: _kAssetName,
      cratePath: _kCrateRelPath,
      buildMode: buildMode,
      features: _platformFeatures(targetOS),
      assetRouting: const <AssetRouting>[ToAppBundle()],
    ).run(input: input, output: output);
  });
}

List<String> _platformFeatures(OS os) => switch (os) {
      OS.iOS || OS.android => const ['mobile-nfc', 'biometric-proof'],
      OS.windows || OS.macOS || OS.linux => const ['desktop-pkcs11'],
      _ => const [],
    };

String _dylibFileName(OS os, String crate) => switch (os) {
      OS.windows => '$crate.dll',
      OS.macOS || OS.iOS => 'lib$crate.dylib',
      _ => 'lib$crate.so',
    };
```

> **Интеграционные тесты на macOS (расхождение `.dylib` vs `.framework` в `flutter test`):** в тестах `apps/aifina-client` путь инжектируется через `await AifinaRustLib.init(externalLibrary: ExternalLibrary.open(cachedLibPath))`; в боевом приложении `await AifinaRustLib.init()` загружает упакованный Native Asset. Каждый фоновый `compute()`-изолят Dart обязан повторно вызвать `AifinaRustLib.init()`.

---

### 2.2. `crates/aifina-client-bridge/src/api.rs`: Кодеки SSE vs CST+DCO, явный `RustOpaque`, `PanicContainment` и WAL-протокол

| Категория функций `api.rs` | Кодек FRB v2 | Точное правило |
|---|---|---|
| `dispatch_command`, `fetch_ui_schema`, `grid_fetch_window`, `form_apply_field_edit`, `init_offline_core` | **`#[frb(serialize)]` (SSE)** | Плотные графы сотен мелких `GridCellDto`/`MoneyDto` пакуются в один буфер с минимальными Dart heap-аллокациями |
| `render_document_pdf_a -> Result<(BinaryDocumentMeta, Vec<u8>), ProblemDetails>`, `load_attachment_bytes -> Result<Vec<u8>, ProblemDetails>` | **CST+DCO по умолчанию (БЕЗ `#[frb(serialize)]`)** | При `full_dep: true` сырой `Vec<u8>` (без устаревшего `ZeroCopyBuffer<T>`) уходит в Dart как `Uint8List` через `Dart_PostCObject` без копирования сериализацией |
| `RustOpaque<AifinaLocalCore>`, `RustOpaque<GridSession>`, `RustOpaque<FormSession>` | Явный `crate::frb_generated::RustOpaque<T>` (`T: Send + Sync`) | Внутренняя синхронизация (`RwLock`/`AtomicBool`), **0 `#[frb(opaque)]` / `RustAutoOpaque`**; детерминированный `.dispose()` в Dart |
| `subscribe_intents(core, sink: StreamSink<IntentEvent>)` | `crate::frb_generated::StreamSink` | Закрывается автоматически при `Drop` или отмене корневого `CancellationToken` (метод `close()` в FRB v2 удалён) |

```rust
// crates/aifina-client-bridge/src/api.rs
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use flutter_rust_bridge::for_generated::{BaseAsyncRuntime, JoinHandle};
use flutter_rust_bridge::frb;
use flutter_rust_bridge::handler::{ErrorListener, HandlerError, SimpleExecutor, SimpleHandler, TaskInfo};
use flutter_rust_bridge::SimpleThreadPool;
use tokio::runtime::{Builder as RuntimeBuilder, Handle as TokioHandle, Runtime as TokioRuntime};
use tokio_util::sync::CancellationToken;

use crate::frb_generated::{RustOpaque, StreamSink};

// ============================================================================
// 1. УПРАВЛЯЕМЫЙ TOKIO RUNTIME (2..=4 ВОРКЕРА) + PANIC CONTAINMENT + ЛОГИ
// ============================================================================

flutter_rust_bridge::enable_frb_rust_to_dart_logging!(
    setup_dart_logging_output = false
);

struct ManagedRuntime {
    runtime: Mutex<Option<TokioRuntime>>,
    handle: RwLock<Option<TokioHandle>>,
    cancel_token: RwLock<CancellationToken>,
    shutting_down: AtomicBool,
}

fn managed_runtime() -> &'static ManagedRuntime {
    static INSTANCE: OnceLock<ManagedRuntime> = OnceLock::new();
    INSTANCE.get_or_init(|| {
        let rt = build_tokio_runtime();
        let handle = rt.as_ref().map(|r| r.handle().clone());
        ManagedRuntime {
            runtime: Mutex::new(rt),
            handle: RwLock::new(handle),
            cancel_token: RwLock::new(CancellationToken::new()),
            shutting_down: AtomicBool::new(false),
        }
    })
}

fn build_tokio_runtime() -> Option<TokioRuntime> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 4))
        .unwrap_or(2);
    RuntimeBuilder::new_multi_thread()
        .worker_threads(workers)
        .thread_name("aifina-tokio-worker")
        .enable_all()
        .build()
        .ok()
}

#[derive(Clone, Copy, Default)]
pub struct AifinaTokioRuntime;

impl BaseAsyncRuntime for AifinaTokioRuntime {
    fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let rt_state = managed_runtime();
        let guard = rt_state.handle.read().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.as_ref() {
            return handle.spawn(future);
        }
        drop(guard);
        // Восстановление после FullTerminate при повторном init_offline_core
        let mut rt_lock = rt_state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let rt = rt_lock.get_or_insert_with(|| {
            build_tokio_runtime().unwrap_or_else(|| {
                // Единственный fail-safe fallback для создания минимального 2-поточного рантайма
                RuntimeBuilder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .unwrap_or_else(|_| std::process::abort())
            })
        });
        let handle = rt.handle().clone();
        *rt_state.handle.write().unwrap_or_else(|e| e.into_inner()) = Some(handle.clone());
        handle.spawn(future)
    }
}

#[derive(Clone, Copy, Default)]
pub struct AifinaPanicContainmentListener;

impl ErrorListener for AifinaPanicContainmentListener {
    fn on_error(&self, error: HandlerError, task_info: TaskInfo) {
        if let HandlerError::Panic(panic_payload) = &error {
            tracing::error!(
                target: "aifina::ffi_panic",
                func = task_info.debug_name,
                mode = ?task_info.mode,
                panic = ?panic_payload,
                "Contained Rust panic at FRB boundary (CatchUnwindWithBacktrace)"
            );
        }
    }
}

pub type AifinaFrbHandler = SimpleHandler<
    SimpleExecutor<AifinaPanicContainmentListener, SimpleThreadPool, AifinaTokioRuntime>,
    AifinaPanicContainmentListener,
>;

/// Не хранит ссылок на конкретный Dart Isolate Port (совместимость с Hot Restart и compute()).
pub static FLUTTER_RUST_BRIDGE_HANDLER: std::sync::LazyLock<AifinaFrbHandler> =
    std::sync::LazyLock::new(|| {
        SimpleHandler::new(
            SimpleExecutor::new(
                AifinaPanicContainmentListener,
                SimpleThreadPool::default(),
                AifinaTokioRuntime,
            ),
            AifinaPanicContainmentListener,
        )
    });

#[frb(init)]
pub fn init_bridge() {
    // Строго setup_backtrace() вместо setup_default_user_utils(), чтобы не перехватить слот `log`
    flutter_rust_bridge::setup_backtrace();
}

// ============================================================================
// 2. КАНОНИЧЕСКИЕ DTO (ИДЕНТИЧНЫ OpenAPI 3.1 `crates/aifina-api`, 0 float)
// ============================================================================

/// Денежный инвариант AiFina 2.0: строго ASCII-строка минорных единиц ISO 4217.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct MoneyDto {
    pub minor: String,    // "-1540250" (|minor| <= 999_999_999_999_999)
    pub currency: String, // "RUB", "AED", "USD"
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct FieldViolationDto {
    pub field_pointer: String, // RFC 6901 JSON Pointer: "/lines/2/amount"
    pub code: String,
    pub message: String,
}

/// RFC 9457 Problem Details + обязательное поле `hint` для ИИ и операторов.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[error("[{status}] {code}: {detail}")]
#[frb(non_opaque)]
pub struct ProblemDetails {
    pub r#type: String,           // "urn:aifina:problem:<domain>:<reason>"
    pub code: String,             // "aifina.<domain>.<snake_reason>"
    pub status: u16,
    pub title: String,
    pub detail: String,
    pub hint: Option<String>,
    pub instance: String,
    pub trace_id: String,
    pub field_errors: Vec<FieldViolationDto>,
}

/// Аппаратно-криптографическое подтверждение субъекта (0 `local_auth` bool!).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct HumanActorProofDto {
    pub challenge_id: String,     // PrefixedUlid
    pub key_id: String,
    pub algorithm: String,        // "ES256_HARDWARE" | "GOST_R3410_2012_256"
    pub digest_hex: String,       // SHA-256 / Streebog-256 канонического JCS документа
    pub signature_b64: String,    // DER ECDSA или откреплённая CMS/PKCS#7
    pub attestation_level: String, // "secure_enclave" | "strongbox" | "tee" | "pkcs11"
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct CommandEnvelope {
    pub cmd_id: String,           // PrefixedUlid: "cmd_01J..."
    pub idempotency_key: String,
    pub org_id: String,           // PrefixedUlid: "org_01J..."
    pub command_type: String,
    pub payload_jcs: String,      // RFC 8785 JCS, деньги строго {"minor":"...","currency":"..."}
    pub expected_version: Option<u64>,
    pub actor_proof: Option<HumanActorProofDto>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct CommandReceipt {
    pub cmd_receipt_id: String,   // "cmd_01J..."
    pub aggregate_id: String,     // "doc_01J..." / "jrn_01J..."
    pub new_version: u64,
    pub idempotency_replayed: bool,
    pub committed_at_utc_ms: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct BinaryDocumentMeta {
    pub mime_type: String,        // "application/pdf"
    pub pdf_standard: String,     // "PDF/A-2u+UA-1" | "PDF/A-3u"
    pub sha256_hex: String,
    pub page_count: u32,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub enum ShutdownMode {
    /// iOS/Android фон: сброс курсоров + wal_checkpoint(TRUNCATE) + ЗАКРЫТИЕ всех FD SQLite (0xdead10cc)
    MobileBackgroundCheckpoint,
    /// Desktop закрытие окна / ротация Slot A/B: cancel + wal_checkpoint(TRUNCATE) + optimize + Tokio shutdown_timeout
    FullTerminate,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct ShutdownReport {
    pub wal_busy: i32,
    pub wal_log_frames: i32,
    pub wal_checkpointed_frames: i32,
    pub open_sqlite_connections: u32,
    pub drained_cleanly: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub enum IntentEvent {
    LedgerInvalidated { org_id: String, affected_accounts: Vec<String>, watermark_seq: u64 },
    SyncStateChanged { pending_outbox_count: u32, is_online: bool, last_synced_utc_ms: Option<i64> },
    HardwareTokenStatus { slot_id: u32, token_label: String, transport: String, connected: bool },
    SecurityVaultLocked { reason: String },
    WalHealthAlert { wal_frames: u32, checkpoint_ok: bool },
}

// ============================================================================
// 3. ЯВНЫЕ RustOpaque<T> СЕССИИ (T: Send + Sync, без auto-opaque)
// ============================================================================

pub struct AifinaLocalCore {
    pub(crate) engine: Arc<crate::core::LocalCoreEngine>,
}

// ============================================================================
// 4. ФУНКЦИИ МОСТА (SSE для DTO, CST+DCO Vec<u8> для PDF/сканов)
// ============================================================================

#[frb(serialize)]
pub async fn open_local_core(
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
) -> Result<RustOpaque<AifinaLocalCore>, ProblemDetails> {
    let rt = managed_runtime();
    rt.shutting_down.store(false, Ordering::SeqCst);
    // После shutdown_graceful токен отменён навсегда: без замены каждый новый subscribe_intents
    // получил бы уже cancelled-токен и мгновенно закрывал StreamSink (Slot-flip / Hot Restart).
    {
        let mut tok = rt.cancel_token.write().unwrap_or_else(|e| e.into_inner());
        if tok.is_cancelled() {
            *tok = CancellationToken::new();
        }
    }
    // Внутри LocalCoreEngine::open: StorageSafetyGate -> 3-slot keystore -> sqlite3_key_v2 -> 3 барьера
    let engine = crate::core::LocalCoreEngine::open(&app_data_dir, &org_id, &os_vault_mode).await?;
    Ok(RustOpaque::new(AifinaLocalCore { engine: Arc::new(engine) }))
}

#[frb(serialize)]
pub async fn dispatch_command(
    core: &RustOpaque<AifinaLocalCore>,
    envelope: CommandEnvelope,
) -> Result<CommandReceipt, ProblemDetails> {
    if managed_runtime().shutting_down.load(Ordering::Acquire) {
        return Err(ProblemDetails {
            r#type: "urn:aifina:problem:runtime:shutting_down".into(),
            code: "aifina.runtime.shutting_down".into(),
            status: 503,
            title: "Core Shutting Down".into(),
            detail: "Локальное ядро сбрасывает WAL и завершает работу.".into(),
            hint: Some("Дождитесь перезапуска клиента и повторите команду с тем же Idempotency-Key.".into()),
            instance: envelope.cmd_id,
            trace_id: "local".into(),
            field_errors: vec![],
        });
    }
    core.engine.dispatch_command(envelope).await
}

/// КРИТИЧНО: БЕЗ `#[frb(serialize)]`! При `full_dep: true` кодек CST+DCO передаёт сырой `Vec<u8>`
/// (PDF/A от Typst 0.15.1 или скан первички) в Dart как `Uint8List` через `Dart_PostCObject` без копирования.
pub async fn render_document_pdf_a(
    core: &RustOpaque<AifinaLocalCore>,
    template_id: String,
    document_id: String,
    standard: String, // "a-2u+ua-1" | "a-3u"
) -> Result<(BinaryDocumentMeta, Vec<u8>), ProblemDetails> {
    core.engine.render_pdf_a(&template_id, &document_id, &standard).await
}

pub async fn load_attachment_bytes(
    core: &RustOpaque<AifinaLocalCore>,
    attachment_id: String,
    max_width_px: Option<u32>,
) -> Result<Vec<u8>, ProblemDetails> {
    core.engine.load_attachment_bytes(&attachment_id, max_width_px).await
}

pub async fn subscribe_intents(
    core: &RustOpaque<AifinaLocalCore>,
    sink: StreamSink<IntentEvent>,
) -> Result<(), ProblemDetails> {
    let cancel = managed_runtime()
        .cancel_token
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    core.engine.register_intent_sink(sink, cancel).await
}

/// Mobile фон (iOS `onHidden` внутри `beginBackgroundTask` / Android `onPause`):
/// закрывает ВСЕ read-курсоры, выполняет `PRAGMA wal_checkpoint(TRUNCATE)` и закрывает ВСЕ FD SQLite (`0xdead10cc`).
#[frb(serialize)]
pub async fn suspend_storage(
    core: &RustOpaque<AifinaLocalCore>,
) -> Result<ShutdownReport, ProblemDetails> {
    core.engine.suspend_storage().await
}

#[frb(serialize)]
pub async fn resume_storage(
    core: &RustOpaque<AifinaLocalCore>,
) -> Result<(), ProblemDetails> {
    core.engine.resume_storage().await
}

/// Desktop закрытие окна / TUF Slot-flip:
/// 1) SHUTTING_DOWN -> 503; 2) cancel CancellationToken; 3) drop read sessions;
/// 4) PRAGMA wal_checkpoint(TRUNCATE) до busy==0 && log==checkpointed + PRAGMA optimize;
/// 5) close pool + tokio_rt.shutdown_timeout(1500 ms).
#[frb(serialize)]
pub async fn shutdown_graceful(
    core: &RustOpaque<AifinaLocalCore>,
    timeout_ms: u32,
) -> Result<ShutdownReport, ProblemDetails> {
    let rt = managed_runtime();
    rt.shutting_down.store(true, Ordering::SeqCst);
    rt.cancel_token
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .cancel();

    let report = core
        .engine
        .shutdown_wal_and_close(Duration::from_millis(u64::from(timeout_ms)))
        .await?;

    // Асинхронный drain + гашение Tokio-рантайма (выносим на OS-поток, чтобы не паниковать изнутри Tokio)
    if let Some(tokio_rt) = rt.runtime.lock().unwrap_or_else(|e| e.into_inner()).take() {
        *rt.handle.write().unwrap_or_else(|e| e.into_inner()) = None;
        std::thread::spawn(move || {
            tokio_rt.shutdown_timeout(Duration::from_millis(1500));
        });
    }
    Ok(report)
}

#[cfg(feature = "test-hooks")]
#[allow(clippy::panic)]
pub async fn debug_trigger_panic(message: String) -> Result<(), ProblemDetails> {
    panic!("intentional_frb_panic: {message}");
}
```

---

### 2.3. Единый контракт `AifinaTransport` (`apps/aifina-client/lib/src/transport/aifina_transport.dart`)

```mermaid
flowchart TB
    UI["apps/aifina-client (Thin Flutter Native UI)<br/>MDI Desktop (Win/macOS/Linux) · Mobile Cockpit (iOS/Android) · pdfrx PDFium"]
    UI --> Contract["AifinaTransport (Unified Contract, 0 if(isOffline) в UI)<br/>CommandEnvelope · QueryRequest · UiSchemaV2 · FormDeltaPatch · GridWindowDto · MoneyDto(String) · RFC 9457"]
    Contract --> Offline
    Contract --> Cloud
    subgraph Offline["Offline Mode: FRB v2.13 Native Assets (CatchUnwindWithBacktrace + Tokio 2..4)"]
        O1["SSE #[frb(serialize)] RPC & GridWindow"] --> O2["Explicit RustOpaque: GridSession / FormSession"]
        O2 --> O3["CST+DCO Zero-Copy Vec<u8> (Typst PDF/A)"]
        O3 --> O4["StreamSink<IntentEvent>"]
    end
    O4 --> SQLite["aifina-store-sqlite (sqlite3mc 2.7.1, sqlite3_key_v2, BEGIN IMMEDIATE, WAL TRUNCATE)"]
    subgraph Cloud["Cloud / On-Prem Mode: HTTPS + WebSocket"]
        C1["HTTPS REST API (OpenAPI 3.1)"] --> C2["Server Keyset Cursors (80..200 rows)"]
        C2 --> C3["HTTP 206 Binary PDF/Scan Stream"]
        C3 --> C4["WS /ws/v1/intents (Ticketed)"]
    end
    C4 --> API["crates/aifina-api (Axum 0.8)"]
```

```dart
// apps/aifina-client/lib/src/transport/aifina_transport.dart
import 'dart:typed_data';
import 'package:aifina_contracts/aifina_contracts.dart';

abstract interface class GridHandle {
  Future<GridWindowDto> fetchWindow({String? cursorKey, required int limit});
  Future<GridWindowDto> applyFilterSort({String? filterJson, String? sortCol, bool descending = false});
  Future<GridWindowDto> toggleTreeNode(String nodeId);
  Future<SelectionSummaryDto> aggregateSelection(GridSelectionRange range);
  String exportMementoJson();
  bool get isDisposed;
  void dispose(); // Offline: RustOpaque<GridSession>.dispose(); Cloud: DELETE /api/v1/analytics/grid-sessions/{id}
}

abstract interface class FormHandle {
  Future<UiSchemaV2> getSchema();
  Future<FormDeltaPatch> applyFieldEdit({
    required int clientOpId,
    required String fieldPointer,
    required String newValueJson,
  });
  Future<FormDeltaPatch> pasteTsvRange({
    required int clientOpId,
    required String anchorCellPointer,
    required String tsvPayload,
  });
  Future<CommandReceipt> commit({
    required String idempotencyKey,
    HumanActorProofDto? actorProof,
  });
  bool get isDisposed;
  void dispose();
}

abstract interface class AifinaTransport {
  Future<CommandReceipt> dispatchCommand(CommandEnvelope envelope);
  Future<UiSchemaV2> fetchUiSchema(QueryRequest query);
  Future<GridHandle> openGridSession(String viewKey, {String? mementoJson});
  Future<FormHandle> openFormSession(String docType, {String? docId});
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  });
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx});
  Stream<IntentEvent> watchIntents();
  Future<ShutdownReport?> suspendStorage();
  Future<void> resumeStorage();
  Future<ShutdownReport?> shutdownGraceful({int timeoutMs = 2500});
}
```

---

### 2.4. Windows Skia Opt-Out (`windows/runner/main.cpp`) и Desktop/Mobile Lifecycle (`main_desktop.dart`)

На Windows во Flutter 3.47–3.50 Impeller использует транслятор OpenGLES → ANGLE (Direct3D 11), что даёт старт `618–1232 ms` (до `2–4 s` на корпоративных GPU, `flutter#191860`) и access violation `0xC0000005` в `StateManager11` при мультиокнах (`flutter#197347`). Поэтому до выхода нативного Vulkan-композитора (`flutter#183495`) применяется **одноокновая архитектура с внутренним MDI** и **явный Skia opt-out** (`134–351 ms` холодный старт):

```cpp
// apps/aifina-client/windows/runner/main.cpp
#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <windows.h>

#include <cstdlib>
#include <string>
#include <vector>

#include "flutter_window.h"
#include "utils.h"

namespace {
void EnforceWindowsSkiaOptOut() {
  // Явный opt-out на Skia до стабилизации Vulkan-композитора Windows (flutter#183495, #191860, #197347).
  // Гарантирует холодный старт < 400 ms (134..351 ms) и исключает crash ANGLE 0xC0000005.
  SetEnvironmentVariableW(L"FLUTTER_ENGINE_SWITCHES", L"1");
  SetEnvironmentVariableW(L"FLUTTER_ENGINE_SWITCH_1", L"enable-impeller=false");
}
}  // namespace

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t* command_line, _In_ int show_command) {
  EnforceWindowsSkiaOptOut();

  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }
  ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

  flutter::DartProject project(L"data");
  std::vector<std::string> command_line_arguments = GetCommandLineArguments();
  // Дублируем флаг в аргументы движка для телеметрии и явной верификации в CI-тесте T01
  command_line_arguments.emplace_back("--no-enable-impeller");
  project.set_dart_entrypoint_arguments(std::move(command_line_arguments));

  FlutterWindow window(project);
  Win32Window::Point origin(10, 10);
  Win32Window::Size size(1366, 860);
  if (!window.Create(L"AiFina", origin, size)) {
    return EXIT_FAILURE;
  }
  window.SetQuitOnClose(true);

  ::MSG msg;
  while (::GetMessage(&msg, nullptr, 0, 0)) {
    ::TranslateMessage(&msg);
    ::DispatchMessage(&msg);
  }
  ::CoUninitialize();
  return EXIT_SUCCESS;
}
```

> [!WARNING]
> `FLUTTER_ENGINE_SWITCHES` читается Windows-embedder'ом только в non-product (debug/profile) сборках, а `--no-enable-impeller` в `set_dart_entrypoint_arguments` уходит в Dart `main(args)`, а не в движок. Поэтому `T01 cold_start_under_400ms` обязан запускаться на артефакте `flutter build windows --release` и fail-closed ассертить фактический рендерер Skia по телеметрии движка (релиз блокируется, если в release активен Impeller).

> **Apple (`Info.plist`) / Linux / Android:** на macOS (Metal), Linux (Vulkan), iOS (Metal) и Android API 29+ (Vulkan) **Impeller включён по умолчанию** (`FLTEnableImpeller` не отключается).

```dart
// apps/aifina-client/lib/main_desktop.dart — Desktop & Mobile WAL Lifecycle Controller
import 'dart:async';
import 'dart:io';
import 'dart:ui';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:window_manager/window_manager.dart';
import 'src/transport/aifina_transport.dart';

final class AifinaLifecycleCoordinator with WindowListener {
  final AifinaTransport _transport;
  static const MethodChannel _iosBgChannel = MethodChannel('ru.aifina.client/bg_task');
  AppLifecycleListener? _appLifecycle;
  bool _closing = false;
  // Мемоизация: onExitRequested (Cmd+Q) и onWindowClose могут сработать оба — второй shutdown_graceful
  // пересоздал бы уже погашенный Tokio-рантайм через AifinaTokioRuntime::spawn.
  Future<void>? _shutdownOnce;
  // Строгая сериализация suspend/resume (быстрый onPause -> onResume без гонки).
  Future<void> _storageChain = Future<void>.value();

  Future<void> _serialStorage(Future<Object?> Function() op) =>
      _storageChain = _storageChain.then((_) => op()).catchError((Object _) => null);

  AifinaLifecycleCoordinator(this._transport);

  Future<void> attach() async {
    if (Platform.isWindows || Platform.isMacOS || Platform.isLinux) {
      await windowManager.ensureInitialized();
      await windowManager.setPreventClose(true);
      windowManager.addListener(this);
    }

    _appLifecycle = AppLifecycleListener(
      // macOS Cmd+Q и системный выход из трея (крестик окна на macOS перехватывается onWindowClose из-за flutter#134255)
      onExitRequested: () async {
        await _gracefulDesktopShutdown();
        return AppExitResponse.exit;
      },
      // iOS: onHidden -> UIApplication.beginBackgroundTask("aifina_wal_suspend") -> suspendStorage (0 FD -> нет 0xdead10cc)
      onHide: () {
        if (Platform.isIOS) {
          unawaited(_suspendIosWithBgTask());
        }
      },
      // Android: onExitRequested не приходит (flutter#141185) -> сброс строго на onPause
      onPause: () {
        if (Platform.isAndroid) {
          unawaited(_serialStorage(_transport.suspendStorage));
        }
      },
      onResume: () {
        if (Platform.isIOS || Platform.isAndroid) {
          unawaited(_serialStorage(_transport.resumeStorage));
        }
      },
    );
  }

  @override
  Future<void> onWindowClose() async {
    if (_closing) return;
    _closing = true;
    await _gracefulDesktopShutdown();
    // КРИТИЧНО: метод destroy у windowManager ЗАПРЕЩЁН (0xC0000005 в flutter_windows.dll, issue #478)!
    await windowManager.setPreventClose(false);
    await windowManager.close();
  }

  Future<void> _gracefulDesktopShutdown() => _shutdownOnce ??= () async {
        try {
          await _transport.shutdownGraceful(timeoutMs: 2500);
        } catch (_) {
          // Факт сбоя зафиксирован в локальном crash-journal Rust; окно не должно зависать навечно
        }
      }();

  Future<void> _suspendIosWithBgTask() => _serialStorage(() async {
        final int? taskId =
            await _iosBgChannel.invokeMethod<int>('beginBackgroundTask', 'aifina_wal_suspend');
        try {
          await _transport.suspendStorage();
        } finally {
          if (taskId != null) {
            await _iosBgChannel.invokeMethod<void>('endBackgroundTask', taskId);
          }
        }
      });

  void dispose() {
    if (Platform.isWindows || Platform.isMacOS || Platform.isLinux) {
      windowManager.removeListener(this);
    }
    _appLifecycle?.dispose();
  }
}
```

---

### 2.5. Аппаратные токены (`macOS aifina-pkcs11-helper`, `iOS RtPcsc >= 5.5.0`, `Android rtpcsc >= 2.5.0`) и `OsSecretStorePort`

1. **Выделенный OS-поток-актор PKCS#11 (`aifina-crypto-gost`, `cryptoki >= 0.12.1`):**
   - Блокирующие PKCS#11 вызовы никогда не исполняются в UI-потоке или пуле Tokio.
   - Обязательные проверки атрибутов ключа: `CKA_SENSITIVE == true`, `CKA_NEVER_EXTRACTABLE == true`; при `CKA_ALWAYS_AUTHENTICATE == true` перед каждой подписью выполняется `C_Login(CKU_CONTEXT_SPECIFIC)`.
   - ГОСТ-механизмы: `CKM_GOSTR3410 (0x00001201)` и `CKM_GOSTR3410_WITH_GOSTR3411` через `cryptoki::mechanism::vendor_defined`.
   - **Windows:** загрузка `%WINDIR%\System32\rtPKCS11ECP.dll` с флагом `LOAD_WITH_ALTERED_SEARCH_PATH`.
   - **macOS Hardened Runtime:** загрузка стороннего `librtpkcs11ecp.dylib` внутри главного `.app` блокируется Library Validation. Запрещено добавлять `com.apple.security.cs.disable-library-validation` в главный `AiFina.app` — PKCS#11 выносится в отдельный дочерний бинарник **`aifina-pkcs11-helper`** (подписанный тем же Team ID, взаимодействующий по локальному Unix-сокету с правами `0600` и проверкой `LOCAL_PEERPID`/`SecCodeCopyGuestWithAttributes`).
2. **iOS 15+ / iPadOS 16.2+ (`RtPcsc.framework >= 5.5.0` + `rtpkcs11ecp.framework`):**
   - `Entitlements.plist`: `com.apple.developer.nfc.readersession.formats = ["TAG"]`.
   - `Info.plist`: `NFCReaderUsageDescription` + `com.apple.developer.nfc.readersession.iso7816.select-identifiers = ["F0000000005275746F6B656E", "A00000039742544659"]`.
   - **Защита от 20-секундного лимита CoreNFC (`RUTOKEN_NFC_STOP_REASON_TIMEOUT`):** скорость хэширования на чипе NFC всего `7.7–16.6 Кбит/с`, поэтому хэш ГОСТ Р 34.11-2012 (32 байта) вычисляется в Rust (`streebog >= 0.11`) **СТРОГО ДО** старта NFC-сессии. Затем вызывается современный SCard API (устаревшие `startNFC`/`stopNFC` запрещены):
     `SCardListReaders("Device Internal NFC-Reader")` → `SCardGetStatusChange` → `SCardConnect(SCARD_SHARE_DIRECT)` → `SCardControl(RUTOKEN_CONTROL_CODE_START_NFC, "wait\0work\0\0")` → PKCS#11 подпись готового 32-байтного дайджеста (`< 3 s`) → `SCardControl(RUTOKEN_CONTROL_CODE_STOP_NFC)` → проверка `RUTOKEN_CONTROL_CODE_LAST_NFC_STOP_REASON` → `SCardDisconnect`.
3. **Android API 29+ (`rtpcsc >= 2.5.0` AAR с 16 КБ ELF + `librtpkcs11ecp.so`):**
   - Автономная схема (0 внешних приложений «Панель управления Рутокен»): `rtpcsc-2.5.0.aar` в `app/libs/` + `jniLibs/{arm64-v8a,armeabi-v7a}/{librtpkcs11ecp.so, librtpcsc.so}` (сборка с 16 КБ выравниванием `Align == 0x4000`).
   - В `MainActivity.onCreate()` / `Application.onCreate()`: обязательный вызов `initializeNdkContext(applicationContext)` (для `android-native-keyring-store`) и `RtPcsc.setAppContext(applicationContext)` **ДО** первого обращения из Rust.
   - ProGuard: `-keep class ru.rutoken.** { *; }` и `-keepclassmembers class ru.rutoken.** { *; }`. `android:allowBackup="false"` в `AndroidManifest.xml`.

---

### 2.6. Конечный автомат `crates/aifina-launcher` (`tough >= 0.24.0`, 4-ролевой TUF `.aup`, `Slot A / Slot B`, `409 Busy`, Watchdog `15 s`)

```mermaid
flowchart TB
    S0["0. Pre-Check: 409 Busy Gate (active CommandBus / WAL lock check)"]
    S1["1. TUF Verification (tough >= 0.24.0, ExpirationEnforcement::Safe)<br/>root (2-of-3 Ed25519) -> timestamp (<=24h) -> snapshot -> targets (.aup SHA-256 + sizeBytes)<br/>+ Anti-Downgrade + Anti-Zip-Slip BEFORE extract"]
    S2["2. Stage Inactive Slot B + Pre-Migration .aifina-backup<br/>Extract binary & libs -> Verify OS Signature (Authenticode / codesign / bsign)"]
    S3W["Windows (%LOCALAPPDATA%\\Programs\\AiFina)<br/>FlushFileBuffers + std::fs::rename (MoveFileExW REPLACE_EXISTING, safe std)<br/>Launcher self-update: .exe -> .exe.old"]
    S3M["macOS (Same APFS Volume)<br/>codesign --verify --deep --strict -> renameat_with(EXCHANGE) = renamex_np(RENAME_SWAP)<br/>Immutable CFBundleIdentifier + Designated Requirement"]
    S3L["Linux (User vs Astra ZPS)<br/>User: symlink tmp + POSIX rename<br/>Astra ZPS (update_mode='managed' / /opt/aifina RO): skip self-update"]
    S4{"4. Spawn Slot B --health-pipe <ipc_token><br/>Watchdog Timer (15 s) + dry-run DB migrate"}
    OK["HEALTH_OK -> Commit active_slot = slot_b (trial_attempts = 0)"]
    RB["Crash / Timeout (trial_attempts >= 2) / Migration Error<br/>SIGKILL / TerminateProcess -> quarantine_versions -> Rollback Slot A + Restore .aifina-backup"]

    S0 -->|"Idle"| S1
    S0 -->|"Active commands"| BUSY["Return 409 Busy (aifina.launcher.core_busy)"]
    S1 -->|"Fail-closed"| RB
    S1 --> S2
    S2 -->|"Signature / Backup fail"| RB
    S2 --> S3W --> S4
    S2 --> S3M --> S4
    S2 --> S3L --> S4
    S4 -->|"HEALTH_OK <= 15s"| OK
    S4 -->|"Crash / Timeout"| RB
```

```rust
// crates/aifina-rs/crates/aifina-launcher/src/tuf_aup_bundle_verifier.rs
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use tough::{ExpirationEnforcement, RepositoryLoader, TargetName};
use url::Url;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VerifiedAupBundle {
    pub target_name: String,
    pub target_version: String,
    pub sha256_hex: String,
    pub size_bytes: u64,
    pub bundle_path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum TufVerifyError {
    #[error("aifina.tuf.metadata_invalid: {0}")]
    MetadataInvalid(String),
    #[error("aifina.tuf.downgrade_rejected: current={current}, candidate={candidate}")]
    DowngradeRejected { current: String, candidate: String },
    #[error("aifina.tuf.zip_slip_detected: entry={0}")]
    ZipSlipDetected(String),
    #[error("aifina.tuf.size_mismatch: expected={expected}, actual={actual}")]
    SizeMismatch { expected: u64, actual: u64 },
}

/// Верифицирует 4-ролевой TUF (root >= 2-of-3 Ed25519, timestamp <= 24h online / monotonic Air-Gap,
/// snapshot, targets) через `tough >= 0.24.0` (закрывает CVE-2025-2885..2888 и CVE-2026-6966..6968)
/// СТРОГО ДО распаковки архива `.aup` в неактивный слот.
pub async fn verify_and_fetch_aup(
    embedded_root_json: &[u8],
    metadata_base_url: Url,
    targets_base_url: Url,
    target_rel_path: &str,
    current_semver: &semver::Version,
    candidate_semver: &semver::Version,
    staging_file: &Path,
) -> Result<VerifiedAupBundle, TufVerifyError> {
    if candidate_semver <= current_semver {
        return Err(TufVerifyError::DowngradeRejected {
            current: current_semver.to_string(),
            candidate: candidate_semver.to_string(),
        });
    }

    let repo = RepositoryLoader::new(&embedded_root_json, metadata_base_url, targets_base_url)
        .expiration_enforcement(ExpirationEnforcement::Safe)
        .load()
        .await
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;

    let target_name = TargetName::new(target_rel_path)
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;

    let signed_target = repo
        .targets()
        .signed
        .targets
        .get(&target_name)
        .ok_or_else(|| TufVerifyError::MetadataInvalid("target missing in signed targets".into()))?;
    let expected_len = signed_target.length;
    // Анти-downgrade строго по ПОДПИСАННОЙ версии (`targets.custom.version`), а не по неаутентифицированному
    // `candidate_semver` вызывающей стороны (иначе старый подписанный .aup под новой версией = downgrade).
    let signed_version = signed_target
        .custom
        .get("version")
        .and_then(|v| v.as_str())
        .and_then(|s| semver::Version::parse(s).ok())
        .ok_or_else(|| TufVerifyError::MetadataInvalid("signed targets.custom.version missing".into()))?;
    if &signed_version != candidate_semver || signed_version <= *current_semver {
        return Err(TufVerifyError::DowngradeRejected {
            current: current_semver.to_string(),
            candidate: signed_version.to_string(),
        });
    }

    let stream = repo
        .read_target(&target_name)
        .await
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?
        .ok_or_else(|| TufVerifyError::MetadataInvalid("target stream empty".into()))?;
    let mut stream = std::pin::pin!(stream);

    // Пишем во временный staging-файл (create_new: запрет перезаписи подставленного симлинка/файла),
    // параллельно считая SHA-256 и точный размер; любая ошибка потока удаляет частичный файл.
    let _ = std::fs::remove_file(staging_file);
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(staging_file)
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    let mut hasher = sha2::Sha256::new();
    let mut written: u64 = 0;
    use futures_util::StreamExt;
    use sha2::Digest;
    use std::io::Write;
    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => {
                let _ = std::fs::remove_file(staging_file);
                return Err(TufVerifyError::MetadataInvalid(e.to_string()));
            }
        };
        hasher.update(&bytes);
        out.write_all(&bytes)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        written = written.saturating_add(bytes.len() as u64);
    }
    out.sync_all()
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;

    if written != expected_len {
        let _ = std::fs::remove_file(staging_file);
        return Err(TufVerifyError::SizeMismatch {
            expected: expected_len,
            actual: written,
        });
    }

    // Анти-Zip-Slip аудит всех записей архива СТРОГО ДО распаковки в Slot B
    audit_archive_paths_no_zip_slip(staging_file)?;

    Ok(VerifiedAupBundle {
        target_name: target_rel_path.to_owned(),
        target_version: candidate_semver.to_string(),
        sha256_hex: hex::encode(hasher.finalize()),
        size_bytes: written,
        bundle_path: staging_file.to_path_buf(),
    })
}

pub fn audit_archive_paths_no_zip_slip(archive_path: &Path) -> Result<(), TufVerifyError> {
    let file = std::fs::File::open(archive_path)
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        let raw_name = entry.name().to_owned();
        // `\\` и NUL отклоняются явно: на POSIX `..\\evil` — один Normal-компонент, но на Windows — traversal.
        if entry.is_symlink()
            || entry.enclosed_name().is_none()
            || raw_name.contains('\\')
            || raw_name.contains('\0')
        {
            return Err(TufVerifyError::ZipSlipDetected(raw_name));
        }
        let p = Path::new(&raw_name);
        if p.is_absolute()
            || p.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(TufVerifyError::ZipSlipDetected(raw_name));
        }
    }
    Ok(())
}
```

```rust
// crates/aifina-rs/crates/aifina-launcher/src/slot_ab_coordinator.rs
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const WATCHDOG_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_TRIAL_ATTEMPTS: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotId {
    SlotA,
    SlotB,
}

impl SlotId {
    pub fn inactive(self) -> Self {
        match self {
            Self::SlotA => Self::SlotB,
            Self::SlotB => Self::SlotA,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SlotState {
    pub active_slot: SlotId,
    pub active_version: String,
    pub trial_slot: Option<SlotId>,
    pub trial_version: Option<String>,
    pub trial_attempts: u8,
    pub pre_migration_backup_path: Option<PathBuf>,
    pub quarantine_versions: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherUpdateMode {
    /// Пользовательский Slot A / Slot B (%LOCALAPPDATA%, APFS renamex_np, ~/.local/share/aifina)
    SelfManagedSlots,
    /// Корпоративный режим (Astra Linux ZPS `/etc/aifina/policy.toml` `update_mode = "managed"`,
    /// `/opt/aifina` RO или Windows GPO MSI): самообновление отключено, запуск системного бинарника
    ManagedOsPackage,
}

/// Атомарная запись `slot_state.json` (fsync tmp + rename + fsync родительского каталога на POSIX).
/// `aifina-launcher` НЕ входит в whitelist `unsafe_code = "deny"` (`Cargo.workspace.toml`) -> только safe API:
/// Windows `std::fs::rename` (MoveFileExW/FileRenameInfoEx с REPLACE_EXISTING), macOS — `rustix`.
pub fn commit_slot_state_atomic(state_path: &Path, state: &SlotState) -> std::io::Result<()> {
    let tmp_path = state_path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp_path)?;
        f.write_all(&bytes)?;
        f.sync_all()?; // FlushFileBuffers на Windows / fsync на POSIX
    }
    atomic_replace_file(&tmp_path, state_path)
}

#[cfg(target_os = "windows")]
fn atomic_replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    // std::fs::rename на Windows заменяет существующий файл атомарно (REPLACE_EXISTING); tmp уже sync_all().
    std::fs::rename(src, dst)
}

#[cfg(not(target_os = "windows"))]
fn atomic_replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::rename(src, dst)?;
    // Без fsync каталога rename может быть потерян при потере питания -> откат на устаревший active_slot.
    if let Some(parent) = dst.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// macOS APFS: атомарная подмена бандлов `AiFina.app` <-> `.AiFina.app.next` на одном томе
/// с сохранением неизменного CFBundleIdentifier, Designated Requirement, Keychain и TCC грантов.
/// Safe-обёртка `rustix` (`renameatx_np(RENAME_SWAP)` на Apple; зависимость `rustix = { features = ["fs"] }`).
#[cfg(target_os = "macos")]
pub fn macos_apfs_swap_bundles(active_app: &Path, next_app: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, active_app, CWD, next_app, RenameFlags::EXCHANGE)
        .map_err(std::io::Error::from)
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Таблица кодов ошибок RFC 9457 (`urn:aifina:problem:*` + `hint`)

| HTTP | `type` (`urn:aifina:problem:...`) | `code` | Причина и действие (`hint`) |
|---:|---|---|---|
| `409` | `urn:aifina:problem:launcher:core_busy` | `aifina.launcher.core_busy` | Активные команды `CommandBus` или открытый WAL-лок при попытке старта апдейта; повторить после `shutdown_graceful` |
| `422` | `urn:aifina:problem:tuf:downgrade_rejected` | `aifina.tuf.downgrade_rejected` | Попытка установки версии `<= active_version`; отклоняется до распаковки |
| `422` | `urn:aifina:problem:tuf:zip_slip_detected` | `aifina.tuf.zip_slip_detected` | Обнаружен `..`, абсолютный путь или симлинк в `.aup`; архив удаляется до распаковки |
| `422` | `urn:aifina:problem:tuf:signature_invalid` | `aifina.tuf.signature_invalid` | Провал `tough >= 0.24.0` (`< 2-of-3 root`, просроченный `timestamp > 24h`, 1-байтовая порча, неверный `sizeBytes`) |
| `403` | `urn:aifina:problem:auth:actor_proof_invalid` | `aifina.auth.actor_proof_invalid` | Невалидная подпись ECDSA P-256 / ГОСТ, повтор `challenge_id` или попытка передать незаверенный флаг вместо `HumanActorProof` |
| `503` | `urn:aifina:problem:auth:os-vault-unavailable` | `aifina.auth.os_vault_unavailable` | D-Bus / `oo7` таймаут `> 1500 ms` (Astra Fly DE / headless) или сброс DPAPI → переключение на `SLOT_2_MASTER_PASSWORD` (единый код с материалом #23 §3.2) |
| `503` | `urn:aifina:problem:runtime:shutting_down` | `aifina.runtime.shutting_down` | Ядро находится в фазе `shutdown_graceful`; клиент повторяет команду с тем же `Idempotency-Key` после старта |
| `500` | `urn:aifina:problem:ffi:rust_panic_contained` | `aifina.ffi.rust_panic_contained` | Перехваченная `CatchUnwindWithBacktrace` паника Rust (`PanicException` в Dart); процесс жив, событие в crash-journal |

### 3.2. Реестр закрываемых CVE, багов и платформенных ловушек

| Идентификатор | Суть дефекта | Инженерный обход в `P1.6` |
|---|---|---|
| **FRB Issue #3296** | `flutter test` запускает build hook на каждый тест + `"Files modified during build"` + очистка `RUSTC_WRAPPER` в `hooks_runner` | Dart Pub Workspace (`aifina_ui` без хука) + внешний `target-dir = "target/frb-native"` + `rustc-wrapper = "sccache"` в `.cargo/config.toml` + `hooks.user_defines.aifina_bridge.prebuilt_lib_dir` в корневом `pubspec.yaml` + `native_toolchain_rust >= 1.1.1` |
| **FRB Issue #2200** | Неполные Rust-бэктрейсы на Windows внутри Flutter | `panic = "unwind"` + `strip = "none"` (внешние `.pdb`) + `AifinaPanicContainmentListener` в локальный crash-journal |
| **`flutter#183495` / `#191860` / `#197347`** | Windows Impeller (ANGLE D3D11): холодный старт `618–1232 ms` и краш `0xC0000005` в `StateManager11` при мультиокнах | Явный Skia opt-out в `windows/runner/main.cpp` (`134–351 ms`) + одноокновая архитектура с внутренним MDI |
| **`window_manager#478`** | `windowManager.destroy()` зависает и падает с `0xC0000005` в `flutter_windows.dll` | Жёсткий CI-бан `windowManager.destroy(`; строго `setPreventClose(false)` + `close()` |
| **`flutter#134255` & `#141185`** | На macOS крестик окна не вызывает `onExitRequested`; на Android `onExitRequested` не приходит вовсе | На Desktop комбинируются `WindowListener.onWindowClose` и `AppLifecycleListener.onExitRequested`; на Android `suspendStorage` висит на `onPause` |
| **`iOS RUNNINGBOARD 0xdead10cc`** | Удержание файлового лока SQLite WAL при переходе в фон убивает процесс `SIGKILL` | Запрет хранения БД в App Group Container; в `onHidden` открывается `beginBackgroundTask` → `suspend_storage()` (`wal_checkpoint(TRUNCATE)` + закрытие всех FD, `open_sqlite_connections == 0`) |
| **`rusqlite #1923/#1924`** | `conn.pragma_update(None, "key", ...)` ломается в `rusqlite >= 0.41` | Строго `libsqlite3_sys::sqlite3_key_v2` с `raw:hex:<64_hex>` + `Zeroizing<[u8; 32]>` |
| **`tough CVE-2025-2885..2888` & `CVE-2026-6966..6968`** | Обход версий `root`, срока действия, хэшей и делегированных ролей в `tough < 0.22.0` | Пин `tough >= 0.24.0` + `ExpirationEnforcement::Safe` + проверка `cargo audit` |
| **`RUSTSEC-2026-0543` (`chrono`)** | Уязвимая цепочка `chrono` | `flutter_rust_bridge` с `default-features = false` (без `chrono`), повсеместно `jiff = "0.2"` |

### 3.3. Платформенная матрица лимитов

| Параметр | Windows 10/11 | macOS 12+ | Linux (Astra SE 1.7/1.8, РЕД ОС 7.3/8) | iOS 15+ | Android API 29+ |
|---|---|---|---|---|---|
| **Рендерер** | **Skia (opt-out)** | Impeller (Metal) | Impeller (Vulkan) | Impeller (Metal) | Impeller (Vulkan) |
| **SQLite `cache_size`** | `-64000` (64 MiB) | `-64000` (64 MiB) | `-64000` (64 MiB) | `-16000` (16 MiB) | `-16000` (16 MiB) |
| **Холодный старт** | `< 400 ms` (`134–351 ms`) | `< 400 ms` | `< 400 ms` | `< 400 ms` | `< 400 ms` |
| **Слоты обновления** | `%LOCALAPPDATA%\Programs\AiFina\slots\{slot_a,slot_b}` | APFS `renamex_np(RENAME_SWAP)` | `~/.local/share/aifina/slots/` или ZPS Managed `/opt/aifina` | App Store | Google Play (16 КБ ELF) |
| **Watchdog таймаут / откаты** | `15 s` / `trial_attempts >= 2` | `15 s` / `trial_attempts >= 2` | `15 s` / `trial_attempts >= 2` | N/A | N/A |

---

## 4. Матрица верификации и тестов

### 4.1. Обязательные тестовые сценарии и имена тест-функций

| Файл / ID теста | Тест-функция / сценарий | Входные векторы и ожидаемый инвариант |
|---|---|---|
| `crates/aifina-launcher/tests/slot_ab_autoupdate_and_rollback.rs` | `tuf_4role_valid_upgrade_v100_to_v110` | Валидный `.aup` (2-of-3 root Ed25519, `timestamp <= 24h`) → `Slot A -> Slot B` + `HEALTH_OK` → `active_slot == SlotB`, `trial_attempts == 0` |
| `slot_ab_autoupdate_and_rollback.rs` | `tuf_rejects_1of3_corrupt_expired_downgrade_zipslip` | (a) `1-of-3 root`, (b) 1-байтовая порча `.aup`, (c) неверный `sizeBytes`, (d) просроченный `timestamp`, (e) downgrade `v1.0.0`, (f) Zip-Slip `../evil` → fail-closed **до распаковки** в `Slot B` |
| `slot_ab_autoupdate_and_rollback.rs` | `slot_ab_409_busy_migration_fail_and_15s_watchdog_rollback` | (a) Активная транзакция → `409 Busy`; (b) зависший/падающий `Slot B` (`trial_attempts == 2`) → `SIGKILL`/`TerminateProcess`, добавление в `quarantine_versions`, автооткат `Slot A` + восстановление предмиграционного `.aifina-backup`; (c) `update_mode = "managed"` (Astra ZPS) → `0` записей в слоты |
| `crates/aifina-store-sqlite/tests/standalone_sqlite3mc_keystore_and_clone_guard.rs` | `sqlite3mc_key_v2_3barriers_and_os_vault_linux_fallback` | Первые 16 байт != `"SQLite format 3\0"`, `PRAGMA cipher; == 'chacha20'`, `json_valid('{"ok":true}', 1) == 1`, `foreign_keys == 1`; Linux с `DBUS_SESSION_BUS_ADDRESS=""` → `OsVaultUnavailable` за `< 1500 ms` + переход на `SLOT_2_MASTER_PASSWORD` |
| `apps/aifina-client/test/thin_client_transport_test.dart` | `transport_parity_money_dto_rfc9457_and_panic_containment` | Round-trip `MoneyDto("-999999999999999", "RUB")` без `double`, идентичный `ProblemDetails` между `FrbNativeTransport` и `HttpWsTransport`, вызов `debugTriggerPanic` (с `--features test-hooks`) → перехват `PanicException` с живым процессом |
| Integration `T01` / `T02` / `T03` / `T12` / `T14` | `cold_start_under_400ms`, `graceful_wal_truncate`, `ios_0xdead10cc_guard`, `rutoken_nfc_prehash_under_3s`, `issue_3296_zero_cargo_in_ui_tests` | `timeToFirstFrameRasterizedMicros < 400_000`; `.db-wal == 0 B`, `busy == 0 && log == checkpointed`, выход `< 1500 ms`; `open_sqlite_connections == 0` в фоне iOS; NFC-сессия `< 3 s` (при лимите `20 s`); `flutter test` в `packages/aifina_ui` `< 3 s` (`0` запусков `cargo`) |

### 4.2. Исполняемые команды проверки (`P1.6 §5`)

```bash
#!/usr/bin/env bash
set -euo pipefail
REPO_DIR="${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$REPO_DIR/crates/aifina-rs/Cargo.toml"

# 1. Запрет Flutter Web, прямых БД, Litestream, windowManager.destroy(), #[frb(opaque)], ZeroCopyBuffer и pragma_update("key")
! grep -rnE '(dart:js\b|dart:html\b|package:js/|package:sqlite3|package:drift|package:postgres|litestream|windowManager\.destroy\()' "$REPO_DIR/apps/aifina-client/lib"
! grep -rnE '(#\[frb\(opaque\)\]|ZeroCopyBuffer|pragma_update\([^)]*"key")' \
  "$REPO_DIR/crates/aifina-rs/crates/aifina-client-bridge/src" \
  "$REPO_DIR/crates/aifina-rs/crates/aifina-store-sqlite/src"

# 2. Обязательные маркеры sqlite3_key_v2, барьера PRAGMA cipher; и Windows Skia opt-out
grep -F "sqlite3_key_v2" "$REPO_DIR/crates/aifina-rs/crates/aifina-store-sqlite/src/standalone_db_opener.rs" >/dev/null
grep -F "PRAGMA cipher;" "$REPO_DIR/crates/aifina-rs/crates/aifina-store-sqlite/src/standalone_db_opener.rs" >/dev/null
grep -F "enable-impeller=false" "$REPO_DIR/apps/aifina-client/windows/runner/main.cpp" >/dev/null

# 3. Rust fmt, clippy и тесты (libsqlite3-sys, aifina-store-sqlite, aifina-launcher, aifina-client-bridge)
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p libsqlite3-sys -p aifina-store-sqlite -p aifina-launcher -p aifina-client-bridge --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p libsqlite3-sys -p aifina-store-sqlite -p aifina-launcher -p aifina-client-bridge

# 4. Thin Flutter Native (быстрый тест без пересборки Cargo в aifina_ui) + Thin React 19 Web
(cd "$REPO_DIR/apps/aifina-client" && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd "$REPO_DIR/apps/aifina-web" && npx tsc --noEmit)
```
