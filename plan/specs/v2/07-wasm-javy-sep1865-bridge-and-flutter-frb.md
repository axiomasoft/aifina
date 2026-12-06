# Спецификация V2.07 — WASM (`Wasmtime 51.0.1` + Javy), `af-app-bridge` (SEP-1865), `RegHub` Kill-Switch и Flutter FRB v2 Native (120 FPS + `aifina-launcher`)

> **Статус:** Нормативная спецификация AiFina 2.0 (синтез Deep Research `#24` и `#29`; обязательна для `P1.5`, `P1.6`, `P7.3`, `P7.4`, `P7.6`, `P12.4`, `P12.6`).
> **Иерархия:** Подчиняется [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) и [`v2/01`](./01-rust-erp-sdk-structure-naming-and-pins.md).
> **Запрещённые технологии (жёстко отброшены):** `wasmtime 49.0.3` (CVSS 9.9 `CVE-2026-115893`), `wasmtime 51.0.0` (`RUSTSEC-2026-0638/0639/0646`), `wasmtime-wasi` `p0`/`p1`/`p3`/`http`, `rquickjs` на хосте (`CVE-2026-63762`), `webview_cef` (150 МБ форк), `iframe sandbox="allow-scripts allow-same-origin"`, `local_auth` bool для `HumanActorProof`, `windowManager.destroy()` на Windows, `Flutter Web`/`skwasm`, `panic = "abort"` в `aifina-client-bridge`.

---

## 1. Песочница `crates/aifina-wasm-host` (`Wasmtime =51.0.1` + Javy Dynamic JS)

### 1.1. Зафиксированные пины и закрытые критические CVE

- **Единственный разрешённый пин:**
  ```toml
  wasmtime = { version = "=51.0.1", default-features = false, features = [
    "std", "runtime", "cranelift", "component-model", "pooling-allocator", "parallel-compilation"
  ] }
  wasmtime-wasi = { version = "=51.0.1", default-features = false, features = ["p2"] }
  ```
  - Закрывает **CVE-2026-115893** (CVSS 9.9 ARM64 `br_table` побег из песочницы в 49.x), **CVE-2026-140420**, **GHSA-6gh3-x826-qmwh** (`RUSTSEC-2026-0646`), **GHSA-pv4f-cfmc-gph7** (`RUSTSEC-2026-0638`, fuel amplification LICM) и **GHSA-2w65-gj86-pqc2** (`RUSTSEC-2026-0639`, Spectre guards).
  - **Запрещённые features:** `p0`, `p1`, `p3`, `async`, `component-model-async`, `gc`, `threads`, `wat`, `wasmtime-wasi-http`.

### 1.2. Два изолированных `Engine`, 7-интерфейсный WASI Linker и детерминизм

1. **Два отдельных `wasmtime::Engine` с Pooling Allocator:**
   - `HookEngine` (пользовательские и RegHub хуки `aifina:docs@1.0.0`): лимит памяти **`16 MiB`**, строго `1` линейная память на компонент (`max_memories_per_component(1)` + `StoreLimitsBuilder::memories(1)`).
   - `BatchEngine` (страновые паки `packs/ru.wasm`, `packs/ae.wasm`): лимит памяти **`64 MiB`**, `max_memories_per_component(1)`.
   - Общие флаги hardening для обоих `Engine`: `wasm_memory64(false)`, `wasm_relaxed_simd(false)`, `cranelift_nan_canonicalization(true)`, `wasm_gc(false)`, `wasm_exceptions(false)`, `wasm_threads(false)`, `consume_fuel(true)`, `epoch_interruption(true)`.
2. **Строгий 7-интерфейсный WASI 0.2 Linker (fail at link time для ФС/сети):**
   - Подключаются ТОЛЬКО 7 интерфейсов: `wasi:io/error`, `wasi:io/streams`, `wasi:clocks/wall-clock`, `wasi:clocks/monotonic-clock`, `wasi:random/random`, `wasi:random/insecure`, `wasi:random/insecure-seed`.
   - Любой компонент, импортирующий `wasi:filesystem/*`, `wasi:sockets/*` или `wasi:http/*`, отклоняется на этапе линковки (`UnknownImportError`).
   - Ограничения против `CVE-2026-27204`: `WasiCtxBuilder` с `set_max_capacity(256)`, `set_hostcall_fuel(2 * 1024 * 1024)`, `max_random_size(4096)`.
3. **Детерминированные `Fuel + Epoch` и режим `aifina replay`:**
   - Инициализация компонента: `INIT_FUEL = 1_000_000`; непосредственно перед вызовом WIT-экспорта хост сбрасывает счётчик: `store.set_fuel(10_000_000)`.
   - Фоновый 1 ms epoch ticker с дедлайном `15` тиков (`15 ms` для хука). В режиме `aifina replay` включается `memory_init_cow(false)` (устраняет дрейф fuel между 4 KiB x86_64 и 16 KiB ARM64 страницами).
   - Маппинг ловушек: `Trap::OutOfFuel` → `422 Unprocessable Entity` (`retryable: false`); `Trap::Interrupt` → `503 Service Unavailable` (`retryable: true`); `Trap::MemoryOutOfBounds` / `StoreLimits` → `422` + `ROLLBACK TO SAVEPOINT`.
4. **TOCTOU-безопасная AOT-загрузка `.cwasm`:**
   - Проверка `Engine::detect_precompiled(&bytes)` == `Some(Precompiled::Component)`, совпадение `engine.precompile_compatibility_hash()`, проверка `SHA-256` и подписи **Ed25519** строго на буфере `Vec<u8>` в RAM.
   - Для хуков и Desktop: `Component::deserialize(&engine, &bytes)`.
   - На Linux Cloud для тяжёлых страновых паков (`packs/ru.wasm`): запись в анонимный `memfd_create` + `F_ADD_SEALS (F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL)` → `Component::deserialize_file(&engine, "/proc/self/fd/{fd}")`.
5. **Динамический JS через Javy (`1–16 KiB` на хук):**
   - Предкомпилированный WASI 0.2 провайдер-компонент **`aifina-js-runtime.wasm`** (QuickJS-ng внутри Wasmtime 51.0.1) + тонкий байткод-гость **`javy v9.1.0`** (`javy-plugin-api 7.1.0`).
   - Пользовательский тип `Money { minor: s64, currency: string }` транслируется в JS **исключительно как `BigInt`**; передача JS `Number` в `Money` немедленно выбрасывает `TypeError` на границе `FromJs`/`IntoJs`.

---

## 2. Безопасный UI-слот `af-app-bridge` (MCP Apps SEP-1865 `2026-01-26`) и 4-барьерный Kill-Switch

### 2.1. Изоляция Web (`apps/aifina-web`) и Flutter Native (`apps/aifina-client`)

| Платформа | Зафиксированный механизм и политика изоляции |
| --- | --- |
| **React 19 Web (`apps/aifina-web`)** | Выделенный cross-origin **Sandbox Proxy** + внутренний `<iframe sandbox="allow-scripts">` (**ЗАПРЕЩЕНО** добавлять `allow-same-origin`!). Заголовок CSP: `default-src 'none'; script-src 'nonce-...' 'sha256-...'; style-src 'unsafe-inline'; connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'; sandbox allow-scripts`. Сервер `aifina-api` **НИКОГДА** не отдаёт `Access-Control-Allow-Origin: null`. |
| **Flutter Native (`apps/aifina-client`)** | Единый плагин **`telosnex_inappwebview: ^1.0.5`** на всех 5 ОС: Windows `CoreWebView2` (**никогда** не смешивать `TrySuspendAsync()` с ручным `MemoryUsageTargetLevel.Low`!), macOS/iOS `WKWebView` с `nonPersistent()` data store (+ iOS 26 `touchBlockingOnly`; на iOS каталог/маркетплейс RegHub скрыт по правилам Apple 2.5.2/4.7), Linux — бандлированный headless **WPE WebKit 2.54.3+** поверх `bwrap` (если PARSEC на Astra Linux блокирует `userns`/SUID `bwrap` — **fail-closed отключение 5%-слота `AfWebViewSlot`** с фоллбэком на нативные формы, без небезопасного запуска), Android — `WebViewAssetLoader`. |

### 2.2. Канонический JSON-RPC 2.0 протокол `af-app-bridge` (схема: [`af-app-bridge-sep1865.schema.json`](../../examples/schemas/af-app-bridge-sep1865.schema.json))

- **Стандартные методы SEP-1865:** `ui/initialize`, `ui/notifications/initialized`, `ui/notifications/tool-input`, `ui/notifications/tool-result`, `ui/notifications/host-context-changed`, `ui/notifications/size-changed`, `tools/call` (строго allowlist `aifina.query` / `aifina.command`), `ui/request-display-mode`, `ui/open-link` (только `https://` из allowlist), `ui/resource-teardown`. Метод `ui/message` жёстко заблокирован (`-32601 Method not found`).
- **Расширения AiFina:** `aifina/capability/mint`, `aifina/notifications/selection-changed`, `aifina/notifications/focus-exit`, `aifina/notifications/focus-enter`.
- **Запрет подмены тенанта:** передача `org_id` или `tenant_id` в клиентских параметрах `params` от iframe/WebView немедленно отклоняется кодом **`-32602 Invalid params`** (хост всегда берёт контекст из серверной сессии).

### 2.3. 4-барьерный `RegHub` Kill-Switch (`< 5 ms` SLA)

1. **Барьер 1 (Push + Lock-Free):** подписанное Ed25519 уведомление об отзыве доставляется по контрольному каналу (`< 5 ms`) и атомарно переключает `ArcSwap<RevocationSet>` (`< 50 ns` проверка перед каждым вызовом).
2. **Барьер 2 (`TenantTx` + `InFlightGuard`):** таблица `plg_module_epoch` проверяется внутри транзакции; режимы `ADMIN_PARK` и `COMPAT_GATE` мягко дренируют активные вызовы (`<= 15 ms`, `0` абортированных транзакций).
3. **Барьер 3 (`Wasmtime` Epoch Callback):** в режиме `SECURITY_REVOKED` колбэк `epoch_deadline_callback` возвращает `HardRevoked` (`<= 2 ms` прерывание) с немедленным `ROLLBACK TO SAVEPOINT`.
4. **Барьер 4 (Persistence & UI Teardown):** статус модуля фиксируется `PARKED_BY_KILL_SWITCH`, `.cwasm` удаляется с диска, всем открытым `AfWebViewSlot` отправляется `ui/resource-teardown` с размонтированием WebView/iframe.

---

## 3. `crates/aifina-client-bridge` (`flutter_rust_bridge =2.13.0`), Dart Workspace и обход Issue #3296

### 3.1. Структура Dart Pub Workspace и 0 повторных сборок Cargo в `flutter test`

1. **Пин тулчейна:** Flutter **3.50 / Dart 3.14** (минимум 3.47 / 3.13), `flutter_rust_bridge = "=2.13.0"` (`default-features = false`, features: `["rust-async", "thread-pool", "backtrace", "log"]` — **0 `chrono`!**), `flutter_rust_bridge_hooks` поверх `native_toolchain_rust >= 1.1.1`.
2. **Декомпозиция Dart Pub Workspace (`apps/aifina-client/`):**
   - `packages/aifina_contracts` — чистые DTO (`MoneyDto`, `CommandEnvelope`, `UiSchemaV2`, `FormDeltaPatch`, `GridWindowDto`, `ProblemDetails`, `IntentEvent`) и абстрактный интерфейс `AifinaTransport` (`0` build-хуков).
   - `packages/aifina_ui` — все экраны, MDI, `AxDataGrid`, шорткаты (`flutter test` бежит за секунды на моках `AifinaTransport` без единого вызова Cargo!).
   - `packages/aifina_bridge` — единственный пакет с `hook/build.dart` и `flutter_rust_bridge.yaml` (`full_dep: true`, `web: false`, `dart_entrypoint_class_name: AifinaRustLib`).
   - `apps/aifina_client` — тонкий сборочный контейнер.
3. **Устранение FRB Issue #3296 и полугерметичности `hooks_runner`:**
   - В корневом `.cargo/config.toml` прописываются `rustc-wrapper = "sccache"`, `target-dir = "target/frb-native"` (вне дерева Dart-пакета → исключает `"Files modified during build"`) и 16 КБ выравнивание Android ELF (`-Wl,-z,max-page-size=16384`).
   - В корневом `rust-toolchain.toml` фиксируется точная версия `rustc >= 1.99.1` (плавающие каналы `stable`/`beta` запрещены `native_toolchain_rust`) и все 12 целевых триплетов.
   - В корневом `pubspec.yaml` секция `hooks.user_defines.aifina_bridge.prebuilt_lib_dir` позволяет `hook/build.dart` регистрировать предсобранный `CodeAsset(..., linkMode: DynamicLoadingBundled())` напрямую без запуска Cargo.
4. **Инварианты `crates/aifina-client-bridge/Cargo.toml`:**
   - `crate-type = ["cdylib", "staticlib"]`.
   - Во **ВСЕХ** профилях (`dev`, `release`) строго **`panic = "unwind"`** (при `abort` процесс Flutter падает вместо перехвата `CatchUnwindWithBacktrace` → Dart `PanicException`).
   - В `release`: `strip = "none"` (CI выносит символы во внешние `.pdb`/`.dSYM`/`.debug` для стеков Windows `#2200`).
   - Тонкий FFI-фасад: доменная логика остаётся в `rlib`-крейтах (100% кэшируется `sccache`), `frb_generated.rs` изолирован строго здесь.

### 3.2. Кодеки FRB v2, `RustOpaque` и единый контракт `AifinaTransport`

| Категория методов `api.rs` | Кодек FRB v2 | Обоснование и правила памяти |
| --- | --- | --- |
| `dispatch_command`, `fetch_ui_schema`, `grid_fetch_window`, `form_apply_field_edit` | **`#[frb(serialize)]` (SSE)** | Плотные графы сотен мелких `GridCellDto`/`MoneyDto` пакуются в один буфер с минимальными Dart heap-аллокациями. |
| `render_document_pdf_a -> Vec<u8>`, `load_attachment_bytes -> Vec<u8>` | **CST+DCO по умолчанию (БЕЗ `#[frb(serialize)]`)** | При `full_dep: true` возвращает сырой `Vec<u8>` (без устаревшей обёртки `ZeroCopyBuffer<T>`) в Dart как `Uint8List` через `Dart_PostCObject` без копирования сериализацией. |
| `RustOpaque<GridSession>`, `RustOpaque<FormSession>` | Явный `crate::frb_generated::RustOpaque` (`T: Send + Sync`) | Внутренняя синхронизация без внешнего `RwLock` (в отличие от `#[frb(opaque)]` / `RustAutoOpaque`). Обязательный детерминированный `.dispose()` при закрытии/вытеснении вкладки. |
| `subscribe_intents(sink: StreamSink<IntentEvent>)` | `crate::frb_generated::StreamSink` | Закрывается автоматически при `Drop` или отмене корневого `CancellationToken`. |
| Логирование и паники | `enable_frb_rust_to_dart_logging!(setup_dart_logging_output = false)` + `setup_backtrace()` + кастомный `FLUTTER_RUST_BRIDGE_HANDLER` | Ограничивает пул Tokio (`2..=4` воркера), не перехватывает слот `log`, фиксирует паники через `ErrorListener` в локальный crash-journal. |

---

## 4. Desktop-grade ERP UX (MDI, Zero Tab-Traps, OKLCH, 120 FPS), печать PDF/A и USB/NFC токены

### 4.1. Рендерер (Windows Skia opt-out `< 400 ms`) и чеклист 120 FPS (`8.33 ms/frame`)

1. **Платформенный выбор рендерера (закрытие `flutter#183495`, `#191860`, `#197347`):**
   - **macOS (Metal), Linux (Vulkan), iOS (Metal), Android API 29+ (Vulkan):** Impeller включён по умолчанию.
   - **Windows (Flutter 3.47–3.50):** до выхода нативного Vulkan-композитора Windows (сейчас OpenGLES→ANGLE→D3D11 даёт `618–1232 ms` старта и краш `0xC0000005` при мультиокнах) в `windows/runner/main.cpp` задаётся **явный opt-out на Skia** (`134–351 ms` старт) + строго **одноокновая архитектура с внутренним MDI**.
2. **Обязательный чеклист 120 FPS (Desktop & Mobile):**
   - `RepaintBoundary` ставится **только** на крупные независимые области (viewport `AxDataGrid`, закреплённый подвал итогов, график кокпита, оверлей `CommandPalette` `Ctrl+K`, активный редактор с мигающим курсором) — **ЗАПРЕЩЕНО** оборачивать каждую строку/ячейку таблицы.
   - **Жёсткий запрет `saveLayer()` поверх 100k-гридов:** запрещены `BackdropFilter`, `ShaderMask`, виджет `Opacity` (использовать `.withValues(alpha: ...)`, бан `withOpacity()`), `ColorFiltered`, `Clip.antiAliasWithSaveLayer`, `InkWell`/`BoxShadow` внутри ячеек.
   - Денежные колонки строго с `FontFeature.tabularFigures()`; плоская заливка выделения строки через `TableSpanDecoration`.
   - White-Label OKLCH (`AifinaTokens extends ThemeExtension<AifinaTokens>`): 16-итерационный бинарный gamut-mapping в `ColorSpace.displayP3` (Apple) / `ColorSpace.sRGB` (остальные) — избегает debug-сбоев `Color.lerp` над `extendedSRGB`.

### 4.2. `MdiWorkspaceHost` (LRU `MAX_MOUNTED_TABS = 8` / `3`) и Zero Tab-Traps

1. **Двухуровневый MDI LRU-пул (50+ вкладок при `O(1)` RAM):**
   - **Hot Tier (`MAX_MOUNTED_TABS = 8` Desktop, `3` Mobile):** `Stack` с `KeyedSubtree(ValueKey(tabId))` + `PageStorage` + `Offstage(offstage: !isActive)` + `TickerMode(enabled: isActive)` + `ExcludeFocus(excluding: !isActive)` + собственный `FocusScopeNode` (создаётся в `initState`, освобождается в `dispose`).
   - **Cold Tier (вытесненные вкладки):** сохраняют `TabUiBookmark` (`scrollOffset`, `activeRowId`, `grid_export_memento_json()`), вызывают `dispose()` виджетов и `RustOpaque.dispose()` (для несохранённых `is_dirty` форм легковесная `FormSession` остаётся в Rust/SQLite); при возврате вкладка мгновенно регидрируется.
2. **Горячие клавиши и защита от Tab-ловушек:**
   - Глобальные `Shortcuts`/`Actions`: `Ctrl/Cmd+K` (Command Palette), `Ctrl+Tab`/`Ctrl+W`, `Ctrl+S`, `Ctrl/Cmd+Enter` (Провести и закрыть), `F2` (редактировать ячейку), `F4` (справочник), `F6` (переход к следующей секции из таблицы), `Ins`/`Del`, `Esc`.
   - **Zero Tab-Traps:** скрытые вкладки и тулбары изолированы `ExcludeFocus` / `descendantsAreFocusable: false`; 100k-грид — **единый `Focus` узел** (0 `FocusNode` на ячейки!), внутри стрелки перемещают внутренний курсор `(row, col)`, а `Tab`/`Shift+Tab` мгновенно выходит к следующему контролу формы.
3. **Адаптивный Mobile (`< 600 dp`):** 4-вкладочный `NavigationBar` (**Пульс / Платежи / Первичка / Налоги**); **Owner 10s Cockpit** читает из локального кэша SQLite; акцепт платежа подписывается аппаратным `HumanActorProof` (`Secure Enclave` / `BiometricPrompt.CryptoObject` или Рутокен NFC).

### 4.3. Нативный предпросмотр PDF/A, печать, сканирование и USB/NFC токены

- **Просмотр и печать PDF/A (0 WebView):** `pdfrx: ^3.2.0` (`PdfViewer.data(pdfBytes, sourceName: ...)`, PDFium через Native Assets / XCFramework; на Windows требуется Developer Mode) + `printing: ^5.15.0` (`layoutPdf`, `directPrintPdf`, `sharePdf`; macOS entitlement `com.apple.security.print`) + `share_plus: ^12.0.2` (`fileNameOverrides` + iPad `sharePositionOrigin`).
- **Сканирование первички:** Mobile — `cunning_document_scanner: ^1.4.0` (iOS VisionKit + Android ML Kit с офлайн-кроппером без GMS; обрезка/EXIF strip/SHA-256/PDF-A в Rust); Desktop — eSCL (AirScan/Mopria) по HTTP + локальный loopback TWAIN/WIA/SANE сервис.
- **Аппаратные токены (`cryptoki >= 0.12.1`, выделенный OS-поток-актор в Rust):**
  - Desktop USB (Рутокен ЭЦП 2.0/3.0, КриптоПро CSP 5.0 R3): проверка `CKA_SENSITIVE`/`CKA_NEVER_EXTRACTABLE`, `C_Login(CKU_CONTEXT_SPECIFIC)` для `CKA_ALWAYS_AUTHENTICATE`; на **macOS** вынесен в отдельный дочерний процесс `aifina-pkcs11-helper` по Unix-сокету, чтобы не отключать Library Validation в Hardened Runtime главного `.app`.
  - iOS NFC/USB-C (Рутокен ЭЦП 3.0): `RtPcsc.framework >= 5.5.0` + `rtpkcs11ecp.framework`, современный SCard API (`RUTOKEN_CONTROL_CODE_START_NFC`), хэш ГОСТ Р 34.11-2012 вычисляется в Rust **ДО** старта 20-секундного окна CoreNFC.
  - Android NFC/USB OTG: автономный `rtpcsc >= 2.5.0` AAR (16 КБ выравнивание) + `librtpkcs11ecp.so` (0 внешних приложений).

---

## 5. Автообновление Desktop (`crates/aifina-launcher` + TUF `tough >= 0.24.0` + `Slot A / Slot B`)

1. **Криптографическая проверка `.aup`:** `tough = ">=0.24.0"` (закрывает `CVE-2025-2885..2888` и `CVE-2026-6966..6968`), `ExpirationEnforcement::Safe`, вшитый `root.json`, `TargetName`.
2. **Конечный автомат и Watchdog (`15 s`):**
   - Лаунчер (`0` зависимостей от Flutter/GTK/DirectX) распаковывает `.aup` в неактивный слот (`slot_b`), проверяет подпись ОС, атомарно пишет `slot_state.json` (`trial_slot`, `trial_attempts`), запускает клиент с `--health-pipe <ipc_token>`.
   - Клиент после `AifinaRustLib.init()`, dry-run проверки SQLite и первого кадра шлёт `HEALTH_OK` → лаунчер фиксирует `active_slot = "slot_b"`. После `2` падений/таймаутов версия помещается в `quarantine_versions`, автоматический откат на `slot_a`.
3. **Платформенная упаковка и атомарный коммит:**
   - **Windows:** `%LOCALAPPDATA%\Programs\AiFina` (0 UAC), NSIS + per-user MSI (WiX) + Portable ZIP; раздельные каталоги `slots/{slot_a,slot_b}` снимают блокировки `.dll`; переключение `slot_state.json` через `FlushFileBuffers` + `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`; самообновление `aifina-launcher.exe` через переименование в `.exe.old`; Authenticode + RFC 3161 (`signtool verify /pa /v`).
   - **macOS:** Universal `arm64+x64` `.app` (сборка на Apple Silicon), Hardened Runtime (подпись изнутри наружу, **без `--deep` при подписи**), `ditto` → `notarytool` → `stapler`. Атомарная замена активного бандла на том же APFS-томе строго через **`renamex_np(active, next, RENAME_SWAP)`** с неизменным `CFBundleIdentifier` и **Designated Requirement** (сохраняет гранты Keychain и TCC!).
   - **Linux (Astra Linux SE 1.7/1.8, РЕД ОС 7.3/8):** CI-сборка в контейнере **Debian 10 (`glibc 2.28`)** с гейтом `objdump -T` `<= GLIBC_2.28` (+ опциональный таргет `glibc 2.36` для Astra 1.8 / РЕД ОС 8). На обычных АРМ — AppImage + пользовательский `Slot A/B` с атомарным `symlink + rename`. В режиме **ЗПС Astra Linux SE** (`/etc/aifina/policy.toml` `update_mode = "managed"` или `/opt/aifina` RO) самообновление отключено; поставка через подписанные `.deb` (`bsign -N -s` / `bsign-integrator`) и `.rpm` (`rpm --addsign`).
