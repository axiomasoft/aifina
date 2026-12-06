# Кластер решений 01: Платформенный стек AiFina 2.0, Толстый Unified Rust Core, Два Тонких UI и 3 Контура Развёртывания (ADR-001 .. ADR-008)

> **Статус документа:** `Finalized Architecture Decisions (AiFina 2.0 — Unified Rust Core)`
> **Нормативная база:** [`00-ARCHITECTURE-OVERRIDE.md`](../00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [`MODULE-NAMING-AND-BOUNDARIES.md`](../MODULE-NAMING-AND-BOUNDARIES.md).
> **Охват развилок и коллизий:** `DF-01`, `DF-02`, `DF-03`, `DF-11`, `DF-12`, `DF-15`, `DF-16`, `DF-20`, `DF-23`, `C-01`, `C-02`, `C-03`, `C-04`, `C-06`, `C-07`, `C-17`, `C-18`, `C-22`, `C-24`, `OQ-3`.
> **Связанные спецификации:** [`01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md`](../01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md), [`DECISIONS.md`](../DECISIONS.md), [`specs/S01..S05`](../specs/).

---

## ADR-001: Толстый Unified Rust Core (Axum 0.8 + utoipa 6 + rmcp 3.12), Два Тонких UI (Flutter Native + React 19 Web) и 3 Контура

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0) — закрывает `DF-01`, `DF-02`, `DF-12`, `C-01`, `C-02`, `C-06`, `C-07`.

### Context
На этапе финализации архитектуры AiFina 2.0 требовалось одновременно закрыть четыре фундаментальные развилки:
1. **Продуктовый мандат (`C-01`):** ранние черновики трактовали AiFina как управленческую надстройку поверх 1С без РСБУ и налоговых деклараций, тогда как экосистема (`FlexCRM`, `Billium FinBridge`) и стратегия продукта требуют полноценной AI-native ERP-платформы нового поколения (Управленческий учёт + РСБУ 94н + Универсальный мультиюрисдикционный налоговый движок `aifina-tax` + страновой пакет `packs/ru` 2026+ с НДС 22%, УСН 20М/5%/7%, ОСНО 25%, АУСН, ПСН, ЕНС 68.90 + ЮЗЭДО + Конструктор «Управляемые формы 2.0» `aifina-studio` + отраслевые конфигурации `configs/*`).
2. **Устранение раскола языков и двойной бизнес-логики (`DF-02`, `C-02`):** попытка делить бизнес-логику между серверным/клиентским Dart и низкоуровневым Rust-sidecar порождала ручной C11 FFI (`> 7 700 LOC`), HTTP-sidecar для доменных задач, дублирование типов, конфликты нативных библиотек и потерю `i64` на границе Web. При этом требуется побайтовый расчётный паритет трёх контуров поставки: `Cloud SaaS`, `Local Server On-Prem` (включая Air-Gap) и `Standalone Desktop / Mobile` («файловая 1С 2.0»).
3. **Выбор серверного HTTP/WS/MCP-хоста (`DF-01`, `C-06`):** требуется единый компилируемый высокопроизводительный бинарник без GC-пауз, кодогенераторов и тяжёлого ORM, совместимый с `sqlx 0.9` + 8-GUC прологом `FORCE RLS` PostgreSQL 19, автоматической генерацией OpenAPI 3.1 и безсессионным MCP `2026-07-28`.
4. **Веб-контур и федеративное встраивание в `FlexCRM` (`C-07`, `DF-12`):** браузерная работа в Cloud / On-Prem и микровкладка карточки сделки `aifina.deal.invoices` в `FlexCRM` должны открываться мгновенно в нативном DOM (с нативным `Ctrl+F`, расширением КриптоПро Browser Plug-in и строковой передачей денег `{"currency":"RUB","minor":"1250050"}` без `number`/`double` и без тяжеловесного Flutter Web WASM).

### Decision
1. **Мандат платформы (`C-01`):** AiFina 2.0 утверждается как полноценная мультиюрисдикционная учётная и ERP-платформа нового поколения с универсальным чистым ядром (`9` Core SDK модулей + `5` Platform модулей, `0%` странового хардкода в ядре) и подключаемыми страновыми пакетами (`packs/ru`, `packs/ae`, `packs/<iso>`) и отраслевыми конфигурациями (`configs/{trade,marketplaces,payroll,construction,holding}`).
2. **Толстый Unified Rust Core (`crates/aifina-rs`, Rust Edition 2024, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в домене):**
   - **100% бизнес-логики, сервера, БД, WASM-хоста, налогов, крипто- и парсер-адаптеров и схем Управляемых форм 2.0 (`aifina-studio`)** принадлежат единому Cargo Workspace `crates/aifina-rs`. **0% серверного Dart, 0% HTTP-sidecar бизнес-логики, 0 runtime-зависимостей от архивного Dart `erp-sdk`** (эталонные golden-векторы переносятся в Rust CI).
   - Все внешние инфраструктурные и доменные границы изолированы в чистом Rust-крейте **`crates/aifina-ports`** (`0` зависимостей от `axum`/`sqlx`/`rusqlite`/`tokio`) за **10 каноническими портами** + CQRS (`CommandBus`, `SemanticQuery`, `HumanActorProof`):
     1. `GostSignerPort` (поверх `CryptoProvider`, требует `HumanActorProof`);
     2. `TaxSubmissionPort` (`submit_signed_container` требует `HumanActorProof`, 0 авто-подписи);
     3. `EdoProviderPort` (`send_signed_upd` требует `HumanActorProof`);
     4. `BankConnectorPort` (`push_payment_order_draft` требует `HumanActorProof`, **0 auto-debit методов**);
     5. `FileCustodyPort` (`VaulterHttpAdapter` в Cloud | `OnPremCasCustodyAdapter` в On-Prem | `LocalVaultCasAdapter` в `aifina-store-sqlite`, везде `HTTP 423 Locked` Legal Hold);
     6. `DocumentRenderPort` (`Typst 0.15.1` + `lopdf` XMP + `veraPDF` + `rust_xlsxwriter >= 0.105` + QR/PDF417);
     7. `TabularParserPort` (`calamine >= 0.39` + `.afmig` строго через `aifina-parser-sandbox`);
     8. `OcrPort` (`KnowKit` Docling / `AirGapNoOcrAdapter`, `UntrustedData` + `SpotlightingEncoder`, без прямого проведения);
     9. `EntitlementPort` (`TarifflerCloudAdapter` / офлайн-конверт `.axlic`, 5 состояний жизненного цикла);
     10. `EgressPort` (`Proxyma` ГОСТ mTLS + GCRA + SSRF IP-pinning в Cloud | `PinnedDirectEgressAdapter` в On-Prem | `OfflineEgressBlocked` в Air-Gap/Standalone).
3. **Единый Rust HTTP/WS/MCP-хост `crates/aifina-api` + `crates/aifina-server` (`DF-01`, `C-06`):**
   - Строится на **`Axum >= 0.8.9` + `Tokio >= 1.43` + `Tower 0.5` + `tower-http 0.6`**.
   - **9-барьерный Tower-конвейер:** `Otel -> Deadline -> AuthN -> ActivePersona + Entitlement + PDP -> IdempotencyReplayProbe (read-only строго после AuthN/PDP и перед KillSwitch, OPUS-Z8-12) -> KillSwitch -> IdempotencyClaim (sha256(RFC8785JCS({m,r,p,q,b,o})) с path-параметрами, OPUS-Z8-13; CAS lease_token при co-commit, OPUS-Z8-14) -> CommandBus / SemanticQuery`. Стриминговые выгрузки (`export/xlsx`) работают в классе `streaming_artifact` через `FileCustodyPort` на закреплённом `pinned_watermark` (`OPUS-Z8-15`).
   - **OpenAPI 3.1:** автогенерация `contracts/openapi/aifina-v1.openapi.json` через **`utoipa >= 6.0` + `utoipa-axum >= 0.3.0`** (канонический JCS + `schemaHash`, 0 ручного YAML).
   - **Stateless Streamable HTTP MCP `2026-07-28`:** маршрут `POST /mcp/v1` (строго `405` на `GET`/`DELETE`) реализуется крейтом **`rmcp >= 3.12.1`** с **`default-features = false`** (критический обход **RUSTSEC-2026-0543** — запрещена дефолтная фича `chrono`!), `features = ["base64", "macros", "server", "transport-streamable-http-server", "transport-io"]`, с зеркальными заголовками `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name`, `server/discover`, `resultType: "input_required"` (MRTR) и тикетным WebSocket `/ws/v1/intents`.
   - **Graceful Shutdown (POSIX + Windows SCM):** `/readyz -> 503` -> остановка приёма новых запросов (grace 20 с) -> дренаж активных транзакций и `Outbox` (10 с) -> сброс OTLP и закрытие пула `sqlx 0.9` / `PRAGMA wal_checkpoint(TRUNCATE)`.
4. **Два ультра-тонких UI-рендерера (0% бизнес-логики, 0% прямых БД, `C-07`, `DF-12`):**
   - **`apps/aifina-client` (Thin Flutter Native Desktop Win/Mac/Linux & Mobile iOS/Android ONLY):** нативный Impeller/Skia 120 FPS UI, локальный UI-state, `AxDataGrid` поверх `RustOpaque<GridSession>`, рендерер **Управляемых форм 2.0** (`UiSchemaV2`), визуальный редактор Studio и разделяемый изолированный WebView-слот (MCP Apps SEP-1865 `ui://`) для 5% 3rd-party виджетов. Связь с ядром: в Offline Desktop/Mobile — нативный **`flutter_rust_bridge >= 2.13.0`** (`crates/aifina-client-bridge`, Native C-ABI ONLY); в Cloud/On-Prem — HTTPS/WS к `aifina-api`. **0% Flutter Web (`main_web.dart`, `skwasm`, `dart2wasm`, `dart2js` полностью исключены).**
   - **`apps/aifina-web` (Thin React 19 / TypeScript SPA — Cloud & On-Prem Browser):** легковесный нативный DOM-рендерер тех же JSON-схем **Управляемых форм 2.0** из `aifina-api` (`tsc --strict`, `0 any`, `0 number` для денег — строго `MoneyDto { minor: string; currency: string }`, Vite, TanStack Table v9 / AG Grid, автогенерация TS-клиента из OpenAPI 3.1 `utoipa`, нативный `Ctrl+F`, КриптоПро Browser Plug-in).
   - **Встраивание в `FlexCRM` (`DF-12`):** и полноэкранный раздел `aifina.nav.accounting`, и микровкладка карточки сделки `aifina.deal.invoices` (`<aifina-deal-invoices>` Shadow DOM Web Component, `0 MB` WASM, строковые деньги, каскадные DTCG CSS-переменные `--ax-*`, целевой бюджет `<= 20 KiB` Brotli / `<= 50 мс`, CI-потолок `<= 25 KiB` Brotli / `<= 100 мс`) поставляются единым стеком **`apps/aifina-web`** (3rd-party плагины строго в `<iframe sandbox>` SEP-1865; Module Federation 2.0 допустим только для 1st-party `configs/*`).

```mermaid
flowchart TB
    subgraph UI["Два ультра-тонких UI-рендерера (0% бизнес-логики, 0% прямого SQLite/PG)"]
        FL["apps/aifina-client: Thin Flutter Native Desktop & Mobile ONLY<br/>Impeller/Skia • AxDataGrid • Управляемые формы 2.0 • WebView SEP-1865"]
        WEB["apps/aifina-web: Thin React 19 / TS Browser SPA<br/>Native DOM • TanStack/AG Grid • Управляемые формы 2.0 • FlexCRM Web Component"]
    end

    subgraph CORE["Толстый Unified Rust Core (crates/aifina-rs, Edition 2024, rustc >= 1.99.1)"]
        API["aifina-api + aifina-server: Axum 0.8 + 9-Barrier Tower + utoipa 6 + rmcp 3.12 + WS"]
        BR["aifina-client-bridge: flutter_rust_bridge >= 2.13.0 (Native C-ABI ONLY)"]
        L0["Layer 0 (#![forbid(unsafe_code)]): aifina-core + aifina-ports (10 портов) + aifina-authz"]
        DOM["9 Core SDK + 5 Platform Crates (ацикличный 8-уровневый DAG, 0% странового кода)"]
        PACK["packs/ru (.atcp v2 + packs/ru.wasm + Outbox connector) • packs/ae"]
        API & BR --> L0 --> DOM --> PACK
    end

    subgraph Contours["Три контура развёртывания (единый Rust-код)"]
        C1["Cloud SaaS: aifina-server + sqlx 0.9 + Odyssey + Tiered PG 19 FORCE RLS + Vaulter/KnowKit/Proxyma/Tariffler/Billium"]
        C2["Local Server On-Prem: aifina-server (Rust AOT) + PG 19 (или SQLite) + aifina-launcher TUF + локальный CAS"]
        C3["Standalone Desktop / Mobile: apps/aifina-client + FRB v2 + aifina-store-sqlite (sqlite3mc 2.7.1, SQLite >=3.54)"]
    end

    FL <-->|"Native FRB v2 (Offline) / HTTPS+WS (Cloud)"| BR
    WEB <-->|"HTTPS / WS (OpenAPI 3.1)"| API
    DOM --> C1 & C2 & C3
```

### Real-Code Verification / Constraints
- Все имена крейтов, 8-уровневый DAG и публичные сигнатуры Layer 0 нормативно закреплены в [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md).
- Взаимодействие с облачными сервисами экосистемы Axioma (`Tariffler`, `Billium`, `Vaulter`, `KnowKit`, `Proxyma`, `FlexCRM`, `AiResto`, `Agelto`) идёт строго по контрактам REST/JCS/Webhooks через `crates/aifina-ports` и `crates/aifina-bridges` без привязки к языку реализации соседних сервисов.

### Rejected Alternatives
- **Разделение бизнес-логики между серверным Dart (`Relic`/`Drift`) и Rust-sidecar + C11 FFI:** отвергнуто — порождает 7 700+ LOC ручного FFI-маршалинга, дублирование схем/моделей, рассинхрон и необходимость поддерживать 2 серверных рантайма.
- **Flutter Web (`dart2wasm`/`skwasm`) для Cloud/On-Prem Web:** отвергнуто — избыточный размер бандла, отсутствие нативного DOM/`Ctrl+F`, проблемы COOP/COEP и обёртки `Int64List` для `i64` денег, сложность работы с КриптоПро Browser Plug-in.
- **Serverpod 3/4, монолит на PHP/Laravel для ядра учёта:** отвергнуты — не дают единого нативного AOT-ядра для Standalone Desktop, On-Prem и Cloud SaaS.

### Affected Modules & Phases
- `crates/aifina-core`, `crates/aifina-ports`, `crates/aifina-api`, `crates/aifina-server`, `crates/aifina-client-bridge`, `apps/aifina-client`, `apps/aifina-web`.
- Фазы: `P1.5` (Layer 0 + `aifina-api`/`aifina-server`), `P1.6` (`aifina-store-sqlite`, `aifina-launcher`, FRB v2, тонкие каркасы Flutter и React 19), `P7.3–P7.5` (Управляемые формы 2.0), `P9` (встраивание `<aifina-deal-invoices>` в `FlexCRM`).

---

## ADR-002: Манифест Reuse First, Изолированный `aifina-parser-sandbox`, `aifina-wasm-host` (WASI 0.2) и Политика Зависимостей `crates/aifina-rs`

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0) — закрывает `DF-10`, `DF-11`, `DF-17`, `DF-20`, `C-14`, `C-18`, `C-22`.

### Context
При консолидации всей логики в едином Rust-воркспейсе `crates/aifina-rs` возникла критическая угроза: разработка самописных низкоуровневых инфраструктурных реализаций (криптография ГОСТ/CMS/CAdES, офлайн XSD-валидатор, потоковый ZIP64 XLSX-генератор, ручной C11 FFI), а также втягивание тяжёлых/уязвимых крейтов (`duckdb` с расколом `arrow 54/60`, `serde_jcs 0.1`, `gost3410`, устаревшие `calamine < 0.39` и `quick-xml < 0.41`). Одновременно требуется строгая ОС-изоляция недоверенных парсеров (`libxml2`, `calamine`, `.afmig`) и кроссплатформенная детерминированная WASM-песочница для страновых пакетов и расширений.

### Decision
1. **Манифест Reuse First (жёсткий порог `> 250 LOC` -> отдельный ADR):**
   - Любая новая низкоуровневая инфраструктурная обёртка (криптография, ASN.1/CMS/CAdES, XML/XSD, ZIP/XLSX, PDF, HTTP/MCP-парсеры) обязана переиспользовать зрелую промышленную библиотеку и укладываться в **`<= 250 LOC`**. Превышение `> 250 LOC` блокируется в `aifina-ci` без утверждённого ADR.
   - **Обязательные замены (Wave 0 в `P1.5`):**
     - `aifina-crypto-gost`: снос самописных `gost_verify.rs` / `cades_enhancer.rs` (`-4 731 LOC`) и запрет `gost3410` -> трейт **`CryptoProvider`** (КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1` для 63-ФЗ прода, RustCrypto `cms >= 0.2.3`/`x509-cert >= 0.3.1`/`der >= 0.8.3`/`streebog >= 0.11` для парсинга метаданных, OpenSSL 3.5 LTS + `gost-provider v3.0.5` в CI); сжатие `mchd_003.rs` до **`<= 250 LOC`** поверх `quick-xml >= 0.41.0` + `libxml2` с выносом границы в `packs/ru`.
     - `aifina-xml-xsd`: снос самописного `xsd_offline_validator.rs` (`-3 984 LOC`) -> тонкая обёртка **`<= 200 LOC`** над **`libxml2`** (с патчами поверх `2.15.4`, `XML_PARSE_NONET`, запрет `NOENT`/`DTDLOAD`/`<!DOCTYPE>`, пред-декодирование `windows-1251 -> UTF-8` через `encoding_rs 0.8`) строго внутри **`aifina-parser-sandbox`** + shadow-валидация в CI на **`uppsala >= 0.12.1`**.
     - `aifina-render`: снос самописного `xlsx_zip64_stream.rs` (`-1 185 LOC`) -> **`rust_xlsxwriter >= 0.105.0`** (~100 LOC с `constant_memory`, `rust_decimal`, `zmij`, `TMPDIR` на диск, барьером `10^15 - 1` и экранированием формул `=+-@`) + **`calamine >= 0.39.0`** (закрывает **RUSTSEC-2026-0628**) + **`Typst = 0.15.1`** + `lopdf >= 0.35` XMP-патчер (~100 LOC) + гейт `veraPDF`.
     - `aifina-client-bridge`: снос ручного C11 FFI `aifina-ffi/src/lib.rs` и Dart-моста (`-7 724 LOC`) -> **`flutter_rust_bridge >= 2.13.0`** (Native Desktop/Mobile ONLY), с сохранением `storage_safety_gate.rs` (переносится в `aifina-store-sqlite`) и `pkcs11_bridge.rs` (в `aifina-crypto-gost`).
     - `aifina-analytics` / `aifina-migration`: **0 `DuckDB` на M1** (убрать `duckdb` и раскол `arrow 54/60` из `Cargo.toml` до Фазы 3+; на M1 аналитика работает на PostgreSQL 19 `ROLLUP/CUBE` + `FORCE RLS`, а `mig_3gate_recon.rs` живёт в `crates/aifina-migration`).
2. **Стандарты безопасности и дисциплины Cargo Workspace (`crates/aifina-rs/Cargo.toml` + `deny.toml`):**
   - `edition = "2024"`, `resolver = "3"`, `rust-version = "1.99.1"`, лицензии строго `MIT`, `Apache-2.0`, `BSD-2/3-Clause`, `ISC`, `Apache-2.0 WITH LLVM-exception` (GPL/AGPL запрещены в `deny.toml`).
   - Глобальные линты `[workspace.lints.clippy]`: `unwrap_used = "deny"`, `expect_used = "deny"`, `panic = "deny"`, `dbg_macro = "deny"`, `float_arithmetic = "deny"`, `lossy_float_literal = "deny"`, `undocumented_unsafe_blocks = "deny"`; **`#![forbid(unsafe_code)]`** во всех доменных крейтах (`Layer 0`, `9 Core SDK`, `5 Platform`).
   - `[profile.release] panic = "unwind"` с `CatchPanicLayer` (`tower-http`) в `aifina-api` и перехватом паник на границе FRB v2 в `aifina-client-bridge`.
3. **Изолированная песочница парсеров `crates/aifina-parser-sandbox` (вместо старого HTTP `aifina-sidecar`):**
   - Бизнес-маршруты прежнего `aifina-sidecar` слиты напрямую в `crates/aifina-api`; изолятор процессов выделен в компактный крейт **`crates/aifina-parser-sandbox`**.
   - Любой разбор недоверенных входных файлов (`libxml2` XSD, `calamine >= 0.39`, `.afmig`, выписки `1CClientBankExchange`) запускается в изолированном дочернем воркере без сети и без доступа к ФС хоста:
     - **Linux (Cloud / On-Prem / Desktop):** `bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run` (закрывает CVE-2025-49794/49796 и CVE-2026-6732/86144/137067/137072/137075 в `libxml2` и защищает хостовые сокеты в `/run`).
     - **macOS:** `sandbox-exec` (Seatbelt read-only + deny-network профиль).
     - **Windows:** Win32 `JobObject` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, AppContainer / Restricted Token, лимит памяти и CPU).
4. **Кроссплатформенная WASM-песочница `crates/aifina-wasm-host` (`Wasmtime >= 49.0.3` / целевая `51.x`, WASI 0.2 sync):**
   - Единый рантайм для страновых алгоритмов (`packs/ru.wasm`, `packs/ae.wasm`), хуков проведения `aifina-studio` (`contracts/wit/aifina-docs.wit`) и плагинов `RegHub` (`third_party_wasm`) — побайтово идентично на **Linux, Windows и macOS**.
   - **Обязательная конфигурация безопасности:** `default-features = false`, `features = ["cranelift", "component-model", "async", "pooling-allocator"]`; закрывает **CVE-2026-27572 / CVE-2026-27204** и обход fuel `poll_oneoff`; **запрет WASI Preview 0/1**; предкомпиляция AOT `.cwasm` + `component::InstancePre` + `PoolingAllocationConfig` + `memory_init_cow(true)` (~5 мкс старт); `cranelift_nan_canonicalization(true)`, `relaxed_simd(false)`; тройной лимит на `Store`: `fuel <= 10_000_000`, `RAM <= 16 MiB` (до `64 MiB` для пакетных процедур), `epoch timeout <= 15 мс` (истечение классифицируется строго как `INFRA_RETRYABLE` `503` с откатом `SAVEPOINT` БД — `OPUS-Z5-07`); `0` сети, диска и часов в транзакции; запрет N+1 host-вызовов (строго **batch prefetch**).
   - Для класса `third_party_isolated_proc` (`bwrap` jail) сохраняется строгая матрица: поддерживается только на Linux; на нативных Windows/macOS детерминированный `fail-closed` (`ERR_SANDBOX_OS_UNSUPPORTED`).

### Real-Code Verification / Constraints
- Все пины версий и CVE-митигации проверены и закреплены в [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md` §4](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) и проверяются в CI через `cargo audit` + `cargo deny` + `aifina-ci`.
- Денежные суммы и количества на всех границах передаются строго как `Money { minor: i64, currency }` (строкой в JSON), `QtyScaled11` (`i128`, строкой в JSON) и `QtyMicro` (`i64`, строкой в JSON) — `0` `f32`/`f64`.

### Rejected Alternatives
- **Сохранение 4 самописных велосипедов (`gost_verify.rs`, `cades_enhancer.rs`, `xsd_offline_validator.rs`, `xlsx_zip64_stream.rs`, 9 900+ LOC):** отвергнуто из-за критических рисков крипто/парсерных багов, стоимости сопровождения и нарушения Reuse First.
- **Подключение `duckdb` в основной Workspace на M1:** отвергнуто — добавляет +112 МБ к бинарнику, +4,5 мин к сборке и раскол `arrow 54/60`.
- **Использование `componentize-js` (~8 МБ) / `componentize-py` (~10–22 МБ) для микрохуков проведения:** отвергнуто в пользу Rust `wasm32-wasip2` (Tier-1) и JS/TS через **Javy dynamic linking** (1–16 КБ).

### Affected Modules & Phases
- `crates/aifina-rs/Cargo.toml`, `deny.toml`, `aifina-parser-sandbox`, `aifina-wasm-host`, `aifina-render`, `aifina-xml-xsd`, `aifina-crypto-gost`, `aifina-client-bridge`, `aifina-ci`.
- Фазы: `P1.5` (Wave 0 чистка + песочницы), `P1.7` (Anti-Decay CI + `deny.toml`), `P4` (`packs/ru.wasm`), `P6` (`CryptoProvider` + `libxml2`), `P12` (`RegHub`).

---

## ADR-003: Канонизация JSON (RFC 8785 JCS на 440 векторах), Строковый Барьер Денег и Запрет `serde_jcs 0.1`

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0) — закрывает `DF-03`, `C-03`.

### Context
Облачная шина экосистемы Axioma (`flex-wire`, `billium.accounting.fact.v1`, `Tariffler`, `agentools`), подписанные пакеты `.atcp` v2, конверты лицензий `.axlic`, снимки `tax_event.context_snapshot_jcs` и дайджесты `Idempotency-Key` требуют побайтово детерминированной канонизации JSON по стандарту **RFC 8785 (JSON Canonicalization Scheme, JCS)** — сортировка неэкранированных имён ключей как массивов беззнаковых 16-битных кодовых единиц **UTF-16** (§3.2.3), корректная обработка символов вне BMP (`U+1F600` vs `U+E000`) и форматирование чисел по ECMA-262. При этом крейт `serde_jcs 0.1` показал ~4,7% брака на UTF-16 тестовых векторах и не может использоваться. Одновременно на всех JSON / REST / MCP / WS / FRB границах 64-битные суммы в копейках не должны подвергаться риску потери точности в IEEE-754 `±(2^53 - 1)` (JavaScript `number`).

### Decision
1. **Единый канонизатор `aifina-core::jcs` (RFC 8785, 440 тест-векторов, запрет `serde_jcs 0.1`):**
   - В `crates/aifina-core` реализуется (или подключается верифицированный крейт уровня `vr-jcs`) строгий канонизатор **RFC 8785 JCS**, проходящий **все 440 официальных тест-векторов RFC 8785** в CI (`aifina-ci`).
   - Крейт **`serde_jcs 0.1` физически запрещён в `deny.toml`**.
   - Канонизатор сортирует ключи строго по UTF-16 code units, отвергает одиночные (неспаренные) UTF-16 суррогаты `0xD800..0xDFFF`, запрещает `NaN`/`Infinity` и отвергает любые нестроковые целые числа за пределами I-JSON `±(2^53 - 1)`.
   - Применяется на всех внешних, криптографических и аудиторских швах: подписи `X-Axioma-Wire-Signature`, `billium.accounting.fact.v1`, `.axlic`, `.atcp v2` (`manifest.jcs.json`), `RuntimeAuthorityToken v1`, `seal.jcs`, `Idempotency-Key` дайджесты, `tax_event.context_snapshot_jcs`, `fin_dimension_set` (`BLAKE3` поверх JCS), `contracts/openapi/aifina-v1.openapi.json` и `architecture/generated/ast-facts.json`.
2. **Строковый формат денег и количеств на всех проволочных швах (0 `double`/`float`/`number`):**
   - Внутри Rust и БД деньги хранятся строго как `Money { minor: i64, currency: CurrencyCode }` (`|minor| <= 999_999_999_999_999`, ISO 4217).
   - На всех внешних JSON / JCS / REST / WS / MCP / FRB границах деньги сериализуются **строго объектом с десятичной строкой `minor` без ведущих нулей**: `{"currency":"RUB","minor":"1250050"}` (для отрицательных сумм `"-1250050"`).
   - Количества первички `QtyScaled11` (`i128`, масштаб `10^11`) и склада `QtyMicro` (`i64`, масштаб `10^6`) сериализуются на проводе строго десятичными строками.
   - Налоговые ставки в `aifina-tax` передаются и хранятся строго рациональной парой **`RationalRate { num: i64, den: i64 }`** (`den > 0`) с обязательным явным **`RoundingMode`** (`HalfUp | HalfEven | Floor | Ceil | WholeUnitHalfUp`, **без `Default`!**); `rate_nano` (`i64`, `10^9`) допустим для курсов валют и общих долей.
3. **Кросс-языковая верификация:** общий пакет эталонных векторов (`JCS-V1..JCS-V5` + 440 векторов RFC 8785, включая `U+1F600` vs `U+E000` и барьер `2^53`) прогоняется в CI между Rust (`crates/aifina-core`), TypeScript (`apps/aifina-web`) и PHP 8.6 (`packages/wire`). Для обратной верификации исторических архивных хешей сохраняется маркировка алгоритма `canon_alg`.

### Real-Code Verification / Constraints
- Контракты `Money`, `RationalRate`, `RoundingMode` (без `Default`) и `JCS (440 vec)` закреплены в [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md` §5](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md).
- В `apps/aifina-web` (`tsc --strict`) тип `MoneyDto` определён строго как `{ readonly currency: string; readonly minor: string }` — использование `number` для денег заблокировано статическим линтом.

### Rejected Alternatives
- **Использование `serde_jcs 0.1`:** отвергнуто из-за ~4,7% брака на UTF-16 сортировке.
- **Передача `minor` числом JSON `number`:** отвергнуто из-за потери младших разрядов в JavaScript/JSON-парсерах свыше `2^53 - 1` и риска случайных вычислений в `float` на клиенте.

### Affected Modules & Phases
- `crates/aifina-core`, `crates/aifina-ci`, `crates/aifina-api`, `apps/aifina-web`, `apps/aifina-client`.
- Фазы: `P1.5` (реализация в `aifina-core`), `P1.7` (440-векторный гейт в `aifina-ci`), `P9` (`FinBridge` и `flex-wire`).

---

## ADR-004: Дисциплина идентификаторов — Префиксный ULID (`PrefixedUlid`) внутри и реестр `ext_identity_link` на швах

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0) — закрывает `DF-03`, `C-04`.

### Context
Сырые 26-символьные ULID без префикса защищают B-Tree от фрагментации, но не защищают ни людей, ни ИИ-агентов (MCP / REST / WASM / Studio) от случайной подмены `org_id` вместо `party_id` или `doc_id` вместо `jrn_id`. Одновременно в смежных системах экосистемы Axioma (`FlexCRM`, `Vaulter`, `Tariffler`) используются 36-символьные или 16-байтные **UUIDv7** (RFC 9562), а в `Billium` (`billium_document_legal.id`) — 64-битные **`BIGINT`**. Прямой бинарный кастинг `ULID <-> UUIDv7` разрушает биты версии/варианта RFC 9562.

### Decision
1. **Единый внутренний стандарт PK/FK — Префиксный монотонный ULID (`PrefixedUlid` в `crates/aifina-core`):**
   - Каждый первичный и внешний ключ в БД, Rust SDK, REST API, MCP и WIT имеет формат **`<prefix>_<26-char Crockford Base32 ULID>`**, валидируемый регулярным выражением **`^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`**:
     - `ten_` (`TenantId`), `org_` (`OrgId`), `pty_` (`PartyId`), `usr_` (`ActorId`), `acc_` (`AccountId`), `jrn_` (`JournalEntryId`), `doc_` (`DocumentId`), `tax_` (`TaxId` / `TaxEventId` / `FilingUnitId` / `TaxRuleId`), `stk_` (`StockId`), `ast_` (`AssetId`), `pay_` (`PaymentId`), `cmd_` (`CommandReceiptId`), `cst_` (`CustomRecordId`), `ext_` (`ExtensionId`).
   - В **SQLite `>= 3.54 STRICT`**: хранится как `TEXT NOT NULL` с проверкой длины `length(id) BETWEEN 30 AND 31` и префикса (Poka-Yoke на уровне `CHECK`).
   - В **PostgreSQL 19**: хранится как `TEXT COLLATE "C" NOT NULL` (побайтовое сравнение без накладных расходов ICU, активация быстрых `Hash Anti Join` и 100% паритет с SQLite).
   - В Rust каждый доменный идентификатор представлен отдельным newtype (`OrgId`, `PartyId`, `DocumentId`, ...) — компилятор физически запрещает перепутать типы аргументов.
2. **Запрет наивного бинарного кастинга `ULID <-> UUIDv7`:** по стандарту RFC 9562 в `UUIDv7` биты `48..51` равны `0111`, а биты `64..65` — `10`, тогда как в ULID все 80 бит случайности произвольны; перезаписывание 6 бит нарушает биекцию.
3. **Реестр `ext_identity_link` и темпоральные алиасы `ext_identity_alias` на экосистемных швах:**
   - Внешние идентификаторы смежных систем никогда не подменяют внутренний `PrefixedUlid` и связываются через таблицу `ext_identity_link` (`org_id`, `external_system`, `entity_kind`, `external_id`, `internal_id`, `external_bigint_id`, `valid_to`, `superseded_by`, `created_at_ms`, `UNIQUE (org_id, external_system, entity_kind, external_id)`) и явные пограничные колонки (`external_org_uuid`, `flex_deal_uuid`, `vaulter_node_uuid`, `billium_legal_doc_id BIGINT`, `source_fact_ref TEXT COLLATE "C"`).
   - При слиянии/разделении карточек контрагентов в CRM или Billium (`party.merged.v1` / `party.unmerged.v1`, `OPUS-Z5-15`) поглощённые внешние ключи перенаправляются через `ext_identity_alias` без автоматического схлопывания исторических внутренних `pty_*` в WORM-журнале (при совпадении ИНН+КПП создаётся `party_merge_proposal` на зачёт `62.02 <-> 62.01`, при расхождении — карантин `IDENTITY_MERGE_INN_MISMATCH`). В JSON внешние `BIGINT`-ключи передаются строками по `ADR-003`.

### Real-Code Verification / Constraints
- Все 14 канонических префиксов и Rust newtype определены в [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md` §2.2](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) и проверяются в DDL (`specs/ddl/00-conventions-types-triggers-and-rls-templates.md`).

### Rejected Alternatives
- **Непрефиксные 26-символьные ULID:** отвергнуты — не дают самодокументируемой типизации в REST/MCP/логах и повышают риск подмены ID ИИ-агентами.
- **Перевод всех таблиц на нативный `UUID` PG 19:** отвергнут — ломает паритет с SQLite и лишает ключи доменного префикса.

### Affected Modules & Phases
- `crates/aifina-core`, `crates/aifina-store-pg`, `crates/aifina-store-sqlite`, `crates/aifina-org`, `crates/aifina-parties`, `crates/aifina-bridges`.
- Фазы: `P1.5` (`PrefixedUlid` в `aifina-core`), `P2` (Global Identity `H1..H4` с `org_*`/`usr_*`), `P9` (`Billium`, `FlexCRM`, `AiResto`).

---

## ADR-005: Шифрование Standalone SQLite в `crates/aifina-store-sqlite` (`sqlite3mc 2.7.1` поверх SQLite `>= 3.54`), Запрет Litestream поверх Шифра и `StorageSafetyGate`

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0) — закрывает `DF-15`, `C-17`, `OQ-3`.

### Context
Контур `Standalone Desktop / Mobile` («файловая 1С 2.0») хранит полную Главную книгу, налоговые регистры и локальный `PII Vault` в зашифрованном файле SQLite (режим WAL, `STRICT`). При переносе хранилища в `crates/aifina-store-sqlite` (0 прямого SQLite в Flutter!) потребовалось закрыть уязвимость **RUSTSEC-2026-0459 / CVE-2026-119375** (крейт `sqlite3mc-src` застрял на уязвимом SQLite `3.53.4`), исключить несовместимый с шифрованием `Litestream v0.5` и на уровне ОС заблокировать открытие БД на сетевых/облачных папках (`SMB/NFS/WebDAV/OneDrive/Dropbox/Яндекс.Диск`).

### Decision
1. **Стандарт шифрования в `crates/aifina-store-sqlite` — `rusqlite` + `sqlite3mc 2.7.1` поверх SQLite `>= 3.54` (`ChaCha20-Poly1305`):**
   - В `crates/aifina-store-sqlite/build.rs` собирается проверенная upstream-амальгамация **`sqlite3mc 2.7.1`** поверх **SQLite `>= 3.54`** (`libsqlite3-sys >= 0.39.1`) через `cc` (экспериментальный trunk `2.8.0` и уязвимый `sqlite3mc-src` с SQLite `3.53.4` запрещены!). Документированный платформенный резерв при блокере сборки на конкретной цели — **`sqlcipher-src v421`** (`libtomcrypt` + SQLite `3.54.1`).
   - **Обязательный крипто-пролог открытия соединения:**
     `PRAGMA cipher = 'chacha20';` -> `PRAGMA hexkey = '<64_hex_dek>';` -> **Барьер 1:** `SELECT cipher FROM pragma_cipher;` обязан вернуть `'chacha20'` (иначе фатальный отказ запуска!) -> **Барьер 2:** `SELECT count(*) FROM sqlite_master;` (форсирует проверку MAC страницы 1 или запись заголовка новой БД) -> `PRAGMA trusted_schema = OFF; PRAGMA cell_size_check = ON; PRAGMA memory_security = ON; PRAGMA temp_store = MEMORY; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;` -> **Барьер 3:** `SELECT foreign_keys FROM pragma_foreign_keys;` обязан вернуть `1` (`OPUS-Z1-17`, активируя отложенный `FOREIGN KEY ... DEFERRABLE INITIALLY DEFERRED` для таблицы запечатывания `fin_entry_seal` по `DDL 00 T12`, так как в SQLite нет `DEFERRABLE` constraint-триггеров) -> `PRAGMA defer_foreign_keys = OFF; PRAGMA busy_timeout = 5000;` (все пишущие транзакции стартуют через `BEGIN IMMEDIATE`).
   - **3-слотовое хранение ключей `DEK` и `DMK` (`<db>.aifina.keystore`) в Rust (`zeroize`):** случайный 256-битный `DEK` БД и локальный мастер-ключ ПДн `DMK` никогда не выводятся напрямую из пароля, а оборачиваются `XChaCha20-Poly1305` (`chacha20poly1305`) вместе с 16-байтной `cipher_salt` в 3 независимых слота: (1) сейф ОС (`Windows DPAPI CryptProtectData`, `macOS Data Protection Keychain`, `Linux libsecret-1`); (2) мастер-пароль пользователя через `argon2` (`Argon2id`, `m = 64 MiB`, `t = 3`, `p = 4`); (3) печатный 24-словный `Recovery Key` (`INV-BILL-2`). Ключевые буферы зануляются через `zeroize::ZeroizeOnDrop`.
2. **Запрет `Litestream v0.5` поверх зашифрованного SQLite и самодостаточный комплект восстановления `.aifina-backup`:**
   - Поскольку `Litestream v0.5` (pure-Go `modernc.org/sqlite`) не поддерживает шифрование WAL и Windows (`issue #177 wontfix`), натравливать его на зашифрованный `sqlite3mc` файл запрещено.
   - В `aifina-store-sqlite` (`EncryptedVacuumBackup`) без остановки работы формируется крипто-верифицируемый архив **`backup_<ulid>.aifina-backup`**:
     1. `db.aifina` — консистентный зашифрованный снимок `VACUUM INTO 'file:<staging>/db.aifina?cipher=chacha20&hexkey=...'`;
     2. `db.aifina.keystore` — 3-слотовый конверт восстановления базового `DEK` (ключи корзин сроков хранения ПДн `retention-keyring` / `KEK_org_ret_*` изолированы от архивных копий БД и имеют собственный журнал уничтожения по `ADR-013` / `OPUS-Z7-10`, чтобы старый бэкап никогда не воскресил уничтоженных субъектов 152-ФЗ);
     3. `cas/sha256/*` и `cas-manifest.jcs.json` — зашифрованные вложения первички, XML ЭДО и УКЭП с `SHA-256`;
     4. `regcontent/*.atcp` — все установленные пакеты законодательства и шаблоны форм для 100% офлайн-воспроизводимости отчётов;
     5. `external-receipts-ledger.jcs.json` — подписанный реестр подтверждённых внешних квитанций Банка/ЭДО/ОФД/ТКС, водяной знак сквозных нумераторов **`high_water_doc_number`** (`OPUS-Z7-06`) и метка `origin_lineage_id` (`ADR-015`).
   - В малом Linux On-Prem (3–5 мест), если явно включён `Litestream v0.5`, он обязан работать на зашифрованном томе ОС (`LUKS2 / dm-crypt`) с активным внутрибазовым `PII Vault` и ночным снапшотом `VACUUM INTO`.
3. **4-шаговый нативный системный барьер `StorageSafetyGate` (внутри `crates/aifina-store-sqlite/src/storage_safety_gate.rs`, строго до `sqlite3_open_v2`):**
   - **Шаг 1 (Канонизация пути):** `realpath(3)` (Linux/macOS) и `GetFinalPathNameByHandleW` (Windows) против обхода через симлинки и NTFS-junction.
   - **Шаг 2 (Ядерная проверка локальности тома и Cloud Files API):** Linux `statfs(2)` блокирует `NFS_SUPER_MAGIC (0x6969)`, `SMB2_MAGIC_NUMBER (0xFE534D42)`, `CIFS_MAGIC_NUMBER (0xFF534D42)`, `AFS`, `CODA` и сетевые/облачные `FUSE_SUPER_MAGIC` (`davfs2`, `rclone`, `sshfs`, `9p`); Windows блокирует `DRIVE_REMOTE`, `FileRemoteProtocolInfo`, `CfGetSyncRootInfoByPath` и reparse-теги `IO_REPARSE_TAG_CLOUD (0x9000001A..0x9000601A)` (`OneDrive`, `iCloud`, `Dropbox`, `Nextcloud`); macOS `statfs` блокирует `(f_flags & MNT_LOCAL) == 0`, `smbfs/nfs/webdav/afpfs/macfuse`, `NSURLIsUbiquitousItemKey` и `~/Library/CloudStorage/*`.
   - **Шаг 3 (Детектор user-space синхронизаторов):** обход родительских директорий на маркеры `.yandexdisk`, `.dropbox`, `.stfolder`, `._sync_*.db`, канонические пути `Yandex.Disk*`, `OneDrive*`, `Dropbox*` с предложением перенести БД локально и настроить автоэкспорт `.aifina-backup`.
   - **Шаг 4 (Межпроцессный эксклюзивный замок):** неблокирующий захват `<db>.aifina.lock` (`flock(LOCK_EX | LOCK_NB)` на POSIX; `LockFileEx(LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY)` на Windows) + `PRAGMA locking_mode = EXCLUSIVE`.

### Real-Code Verification / Constraints
- `apps/aifina-client` (Thin Flutter) имеет **0** прямых зависимостей от `sqlite3`/`drift`/`postgres` — вся работа с БД, `LocalVaultCasAdapter`, `LocalAuthorityAnchor` и `EncryptedVacuumBackup` живёт в `crates/aifina-store-sqlite` и вызывается через `crates/aifina-client-bridge` (FRB v2 Native).
- В `P1.6` на старте выполняется обязательный POC сборки upstream-амальгамации `sqlite3mc 2.7.1` поверх SQLite `>= 3.54` через `cc` (при платформенном блокере — документированное переключение на `sqlcipher-src v421`).

### Rejected Alternatives
- **Использование `sqlite3mc-src` (застрял на SQLite `3.53.4`):** отвергнуто из-за уязвимости **RUSTSEC-2026-0459 / CVE-2026-119375**.
- **Открытие SQLite из Dart/Flutter (`package:sqlite3`/`Drift`):** отвергнуто — нарушает принцип «Толстый Rust Core + Тонкий UI» и создаёт дублирование SQL-слоя.

### Affected Modules & Phases
- `crates/aifina-store-sqlite`, `crates/aifina-client-bridge`, `apps/aifina-client` (UI-диалог переноса при срабатывании `StorageSafetyGate`).
- Фазы: `P1.6` (`aifina-store-sqlite`, `StorageSafetyGate`, 3-слотовый keystore, `VACUUM INTO` `.aifina-backup`).

---

## ADR-006: Нативный Rust TUF-загрузчик `crates/aifina-launcher` (`Slot A / Slot B`, `.aup` Air-Gap и Self-Test)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0) — закрывает `DF-15` (контур доставки бинарных обновлений).

### Context
Поставка `Standalone Desktop` (Windows, macOS, Linux) и `Local Server On-Prem` (включая Air-Gap контуры без интернета) требует единого криптографически защищённого загрузчика обновлений с защитой от компрометации зеркал, downgrade/freeze-атак и гарантированным автоматическим откатом при сбое DDL-миграции БД. Поддержка разнородных C++/ObjC апдейтеров (`Sparkle`, `WinSparkle`, `LinSparkle`) создаёт фрагментацию и не покрывает серверный On-Prem.

### Decision
1. **Единый нативный Rust-бинарник `crates/aifina-launcher` поверх 4-ролевого Ed25519 TUF:**
   - Унифицирован с криптографической верификацией `.atcp` v2 (`ed25519-dalek` поверх RFC 8785 JCS):
     - `root.json` (офлайн-ключи с порогом `2 из 3` и безопасной ротацией `N -> N+1`);
     - `targets.json` (делегированные платформенные роли `desktop/win-x64`, `desktop/macos-universal`, `desktop/linux-x64`, `server/linux-x64`, `server/win-x64` со связкой SLSA Level 3 provenance);
     - `snapshot.json` (защита от mix-and-match атак);
     - `timestamp.json` (TTL 24 ч для онлайн-канала против freeze-атак).
2. **Порядок подписей, автономный архив `.aup` и Turnkey Windows Local-Server (`InnoSetup` + portable `PG 19.0`):**
   - В релизном конвейере бинарники (`aifina-server`, `aifina-launcher`, Flutter-оболочка + `aifina-client-bridge`) сначала подписываются сертификатами целевой ОС (Windows Authenticode; macOS `codesign --options runtime` + Apple Notarization; Linux пакет), и **строго поверх финального подписанного файла** фиксируются размер, `SHA-256` и Ed25519-подпись роли `targets`. Для Air-Gap выпускается офлайн-архив **`.aup`** (цепочка метаданных TUF + Rust AOT бинарники + свежие `.atcp` v2), проверяемый офлайн без сети.
   - **Коробочная Windows-поставка (`server/win-x64`, `0` Docker / `0` WSL):** единый подписанный инсталлятор **`InnoSetup`** разворачивает нативный клиент `apps/aifina-client`, Rust-сервер `aifina-server.exe` + `aifina-launcher.exe` в `%ProgramFiles%\AiFina` и портативный бинарный **`PostgreSQL 19.0` (`win-x64`)**. При первой установке инициализируется изолированный кластер `initdb` в `%ProgramData%\AiFina\pgdata` с ACL для сервисной учётной записи, регистрируется служба `pg_ctl register -N AiFinaPG19` на порту **`55432`** (без конфликта с `5432`) и служба Windows SCM для **`aifina-server.exe`** с корректной обработкой `SERVICE_CONTROL_STOP`, группировкой дочерних процессов в Win32 **`JobObject`** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) и привязкой по умолчанию к Named Pipe / loopback `127.0.0.1` (с опциональным LAN TLS). Версии `AiFina` и `PostgreSQL` (`pg_upgrade`) обновляются раздельно с сохранением данных при деинсталляции.
3. **Атомарная схема `Slot A / Slot B` с предмиграционным бэкапом и 30-секундным Self-Test:**
   - Обновление никогда не перезаписывает активный слот на месте и отклоняется с `409 Busy` при наличии незавершённых команд;
   - релиз `N+1` распаковывается и верифицируется в изолированный `Slot B`;
   - перед миграциями снимается консистентный снимок БД (`.aifina-backup` / `VACUUM INTO` для `aifina-store-sqlite` или `pg_dump --format=custom --compress=zstd` для On-Prem PG 19);
   - `aifina-launcher` запускает `Slot B` с `--migrate-and-selftest`, ожидая прохождения forward-only миграций и готовности `/readyz == 200` (или локального `KernelReadiness` в Desktop) строго за **`<= 30 с`** (`15 с` на десктопе);
   - при успехе атомарно переключается указатель `current -> Slot B`; при сбое, краше или таймауте `aifina-launcher` мгновенно откатывает `Slot A` и восстанавливает БД из предмиграционного снимка.

```mermaid
stateDiagram-v2
    [*] --> ActiveSlotA: "Штатная работа версии N (Slot A)"
    ActiveSlotA --> VerifyTUF: "Получен релиз N+1 (HTTPS TUF или Air-Gap .aup)"
    VerifyTUF --> StageSlotB: "4 роли Ed25519 TUF + SHA-256 + подпись ОС валидны (ver > N)"
    StageSlotB --> PreMigrationBackup: "Распаковка в Slot B при отсутствии активных команд"
    PreMigrationBackup --> MigrateAndSelfTest: "Снимок БД (SQLite VACUUM INTO / PG 19 dump zstd)"
    MigrateAndSelfTest --> PromoteSlotB: "Slot B --migrate-and-selftest дал ready <= 30 с"
    MigrateAndSelfTest --> RollbackSlotA: "Ошибка миграции, краш или таймаут > 30 с"
    RollbackSlotA --> ActiveSlotA: "Возврат указателя на Slot A + восстановление БД из снимка"
    PromoteSlotB --> [*]: "Атомарное переключение current -> Slot B"
```

### Real-Code Verification / Constraints
- `crates/aifina-launcher` не зависит от доменных крейтов высокого уровня (только `aifina-core` + `ed25519-dalek` + `sha2` + `zip`) и поставляется единым статически-независимым Rust-бинарником.

### Rejected Alternatives
- **Dart-лаунчер или платформозависимые апдейтеры (`Sparkle` / `WinSparkle` / `LinSparkle`):** отвергнуты — лишний рантайм и неспособность атомарно откатывать миграции БД.
- **Онлайновый Keyless Sigstore как единственный верификатор на узлах:** отвергнут из-за неработоспособности в Air-Gap (используется только в облачном CI сборки).

### Affected Modules & Phases
- `crates/aifina-launcher`, `crates/aifina-server`, `apps/aifina-client`.
- Фазы: `P1.6` (Rust `aifina-launcher`, `Slot A / Slot B`, `.aup`), `P8` / `P12` (дистрибуция обновлений и Air-Gap пакетов).

---

## ADR-007: Нативный Рендеринг Бланков РФ (`Typst 0.15.1` + `lopdf` XMP + `veraPDF`) и Промышленный Экспорт XLSX (`rust_xlsxwriter >= 0.105` + `calamine >= 0.39`)

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0 — Reuse First) — закрывает `DF-11`, `C-18`.

### Context
Платформе необходим единый детерминированный генератор в `crates/aifina-render` без коммерческого Syncfusion, LibreOffice и Headless Chromium:
1. строгих государственных и коммерческих форм РФ (УПД 5.03 со строкой `5б`, ставкой НДС `22%` и графами прослеживаемости `11..14`, УКД 5.02, Счёт на оплату с ГОСТ/СБП QR, КУДиР, машиночитаемая БФО по ФСБУ 4/2023 с `PDF417`, Акт сверки) с точностью миллиметровых рамок и штампами УКЭП + МЧД 003;
2. потоковых табличных выгрузок ОСВ, КУДиР и карточек счетов объёмом `200 000+` строк с живыми формулами `SUBTOTAL(9, ...)` в формате `.xlsx` без самописного ZIP64-велосипеда и с закрытием **RUSTSEC-2026-0628** в `calamine`.

### Decision
1. **Встроенный компилятор `Typst = 0.15.1` + `lopdf >= 0.35` XMP + `veraPDF` (`crates/aifina-render`, Apache-2.0):**
   - Исполняется напрямую в Rust (`aifina-server` в Cloud/On-Prem, через FRB v2 `ZeroCopyBuffer<Vec<u8>>` в Desktop/Mobile; целевой SLA `< 30 мс` p99 на 2-страничный альбомный УПД 5.03 со штампами ЭП).
   - Герметичный `AifinaTypstWorld` (`ignore_system_fonts = true`, `PackagePolicy::deny_all()`, `typst-as-lib` / `typst-bake`, 0 доступа к ФС хоста и сети): шаблоны `.typ` и кириллические шрифты (`PT Sans`, `PT Serif`, `Liberation Sans`, `Inter`, `JetBrains Mono`) загружаются в RAM из подписанных пакетов `.atcp` v2, данные передаются строго через `sys.inputs`.
   - Детерминированные метаданные от `(doc_id, revision, template_sha256, stamp_mode)` гарантируют побайтовую воспроизводимость (`BLAKE3`).
   - Профили: **ISO 19005 `PDF/A-2u`** для стандартных документов и **`PDF/A-3u`** для УПД 5.03 / УКД со вложенным подписанным XML (`#pdf.attach`), дополненный **~100 LOC XMP-патчером на `lopdf >= 0.35`** (обход Typst Issue #5667 для Factur-X/ZUGFeRD и строгих XMP-метаданных) с обязательной проверкой валидности через **`veraPDF` в CI**.
   - Программный барьер `RenderSignaturePolicyGuard` разрешает факсимиле (`FacsimileAllowed`) **только** для счетов на оплату (`INVOICE`), жёстко блокируя факсимиле на УПД, СФ, кассовых и первичных документах (ст. 169 НК РФ, ст. 9 402-ФЗ), где рендерится синий штамп `BlueEsigStamp` с реквизитами УКЭП, TSP и 36-символьного GUID **МЧД 003**.
2. **Платёжные штрихкоды ГОСТ Р 56042-2014 (`ST00012|`), СБП НСПК и `PDF417`:**
   - Генерируются векторным SVG (`#image(bytes(qrSvg), format: "svg", width: 32mm)`): блок ГОСТ `ST00012|` (UTF-8, коррекция `M = 15%`, целочисленное поле `Sum` напрямую из `Money.minor`), QR СБП (`https://qr.nspk.ru/...` с `CRC16`), а на бланках БФО — векторный `PDF417` в `cmyk(0%, 0%, 0%, 100%)`.
3. **Промышленный потоковый XLSX на `rust_xlsxwriter >= 0.105.0` (~100 LOC) + чтение на `calamine >= 0.39.0` (Reuse First):**
   - Самописный `xlsx_zip64_stream.rs` (`1 185 LOC`) **удаляется** в пользу промышленного крейта **`rust_xlsxwriter >= 0.105.0`** с фичами `features = ["constant_memory", "rust_decimal", "zmij"]` (~100 LOC тонкой обёртки).
   - **Обязательные эксплуатационные инварианты XLSX:**
     - в Docker/K8s переменная **`TMPDIR`** для режима `constant_memory` монтируется на дисковый том (не `tmpfs`!), обеспечивая стабильную выгрузку `200 000–350 000+` строк с минимальным пиком RSS;
     - **защита от CSV/Formula Injection:** все текстовые ячейки, начинающиеся с `=`, `+`, `-`, `@`, `\t`, `\r`, принудительно экранируются (`write_string` / префикс, без интерпретации формулой);
     - **точное разложение копеек и барьер точности IEEE-754 Excel (`10^15 - 1`):** отрицательные суммы красного сторно форматируются отделением знака и беззнаковым `amount_minor.unsigned_abs()` (`abs / 100`, `abs % 100`, исключая баг `div_euclid`/`rem_euclid` на `-1` коп.); числовой экспорт для формул разрешён строго при `amount_minor.unsigned_abs() <= 999_999_999_999_999` (`10^15 - 1`), при превышении — явный барьер `AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED` или текстовый экспорт точных копеек;
     - иерархические итоги ОСВ используют `<outlinePr summaryBelow="0" summaryRight="0"/>` и парные `SUBTOTAL(9, ...)` (не `109`).
   - Чтение входящих `.xlsx/.xls/.xlsb` выполняется через **`calamine >= 0.39.0`** (закрывает **RUSTSEC-2026-0628**, CVSS 7.5 High) строго внутри `aifina-parser-sandbox` с анти-Zip-bomb лимитами (`128 MiB`, `500 000` строк). Для отчётов до `50 000` ячеек сохраняется экспорт снапшота `IWorkbookData` в `Vaulter Univer Sheets 1.5.2`.

### Real-Code Verification / Constraints
- Замена `xlsx_zip64_stream.rs` на `rust_xlsxwriter >= 0.105.0` и апгрейд `calamine >= 0.39.0` исполняются в Wave 0 (`P1.5`) и верифицируются в `aifina-ci`.

### Rejected Alternatives
- **Самописный ZIP64/OOXML генератор `xlsx_zip64_stream.rs` (`1 185 LOC`):** отвергнут по Манифесту Reuse First.
- **Headless Chromium / LibreOffice / WeasyPrint / `printpdf` / коммерческий Syncfusion:** отвергнуты из-за размера, медлительности, несовместимости с PDF/A-3u или лицензионной стоимости.

### Affected Modules & Phases
- `crates/aifina-render`, `crates/aifina-xml-xsd`, `crates/aifina-parser-sandbox`, `crates/aifina-ports` (`DocumentRenderPort`, `TabularParserPort`), `packs/ru/atcp/templates/`.
- Фазы: `P1.5` (Wave 0 + `aifina-render`), `P4` (КУДиР, БФО `PDF417`), `P6` (УПД 5.03 `PDF/A-3u`, Счёт с ГОСТ/СБП QR), `P7` (экспорт СКД 2.0).

---

## ADR-008: Чистый Ацикличный 8-Уровневый DAG Крейтов, Законы Нейминга SDK, `aifina-ci` и Фасад `AxDataGrid`

### Status
Accepted (2026-12-06, обновлено под AiFina 2.0) — закрывает `DF-16`, `DF-23`, `C-24` и архитектурную гигиену монорепозитория.

### Context
Попытка опираться в runtime на внешний Dart `../packages/erp-sdk` (16/17 пакетов + `melos` + `tools/axioma_lints` + `dep_graph_check.dart` + `dart_apitool`) создавала зависимость от стороннего языкового стека и циклы между доменами (`ledger <-> docs`, `construction -> trade`). В AiFina 2.0 весь ERP SDK живёт внутри монорепозитория `crates/aifina-rs` как чистый ацикличный Rust-граф с двумя ультра-тонкими UI-оболочками и автоматической проверкой архитектурных границ в `crates/aifina-ci`.

### Decision
1. **Чистый 8-уровневый ацикличный DAG крейтов (проверяется алгоритмом Кана в `crates/aifina-ci`):**
   - **Уровень 0:** `aifina-core` (0 внутренних зависимостей, `#![forbid(unsafe_code)]`).
   - **Уровень 1:** `aifina-ports` (0 `axum`/`sqlx`/`rusqlite`/`tokio`), `aifina-authz`.
   - **Уровень 2:** `aifina-org`, **`aifina-parties`** (выделение из `org` навсегда разрывает цикл `ledger <-> docs`).
   - **Уровень 3:** `aifina-ledger`, **`aifina-tax`** (`0%` страновых токенов!), **`aifina-stock`** (выделение из `trade` разрывает цикл `construction -> trade`).
   - **Уровень 4:** `aifina-assets`, `aifina-treasury`.
   - **Уровень 5:** `aifina-docs`.
   - **Уровень 6:** `aifina-analytics`.
   - **Уровень 7 (Platform):** `aifina-studio`, `aifina-licensing`, `aifina-partners`, `aifina-bridges`, `aifina-migration`.
   - **Уровень 8 (Delivery & Packs):** `packs/ru`, `packs/ae`, `configs/{trade,marketplaces,payroll,construction,holding}`, `aifina-api`, `aifina-server`, `aifina-client-bridge`, `aifina-launcher`.
   - **Архивный статус `../packages/erp-sdk`:** `0` runtime-зависимостей от Dart `erp-sdk`; эталонные golden-векторы (`MoneyAllocation`, `CumulativeTargetPoster`, налоговые/учётные векторы) переносятся в Rust CI (`P1.7`). При правках общих сервисов экосистемы Axioma (`Vaulter`, `Proxyma`, `KnowKit`, `Tariffler`, `Billium`, `FlexCRM`) сохраняется закон **Zero-Workaround Upstream PRs**: только продуктово-нейтральные расширения без хардкода `'aifina'`.
2. **Единые законы нейминга и анти-деградационный CI (`crates/aifina-ci` + `crates/aifina-ctx` + `tools/bin/aifina-gate.sh`):**
   - `aifina-<domain>` (`kebab-case`, одно слово = один домен); SQL таблицы `<domain>_<noun_singular>`; единый словарь глаголов SDK (`get_*`, `list_*`, `query_*`, `quote`/`evaluate`, `create_*`, `commit_*`, `post_*`, `reverse_*`, `supersede_*`, `lock_*`, `install_*`, `provision_*`; **0 `update_*`/`delete_*`** на финансовых/налоговых/темпоральных сущностях).
   - `crates/aifina-ci` исполняет 17 правил `L01..L17` (включая `0 float` в домене, бан страновых токенов в `aifina-tax`, Reuse First `<= 250 LOC` guard, DAG Kahn check, `pooler_tx_lint`, Thin-UI guard для `apps/aifina-client` и `apps/aifina-web`, `jsonschema >= 0.28`, JCS 440 векторов), негативную канарейку (`EXIT 11`), `Zero-Skip` (`EXIT 12`), `cargo audit`, `cargo deny`.
   - Прогрессивный AST-слайсер контекста **`crates/aifina-ctx`** (на `syn`, заменяет старый `tools/ctx/bin/ctx.dart` в `P1.7`) генерирует побайтово детерминированный JCS-индекс `architecture/generated/ast-facts.json` (`build`, `verify-freshness < 1 с`, `locate <= 2560 B`, `slice <= 12288 B`).
3. **Антикоррупционные табличные фасады в обоих тонких UI (`DF-16`):**
   - **Flutter Native (`apps/aifina-client`):** `AxDataGrid` работает поверх непрозрачного Rust-сеанса **`RustOpaque<GridSession>`** (через FRB v2, отдающего только видимое окно 50–100 строк без передачи 100k строк через мост; 0 прямого импорта сторонних табличных виджетов вне адаптера, режимы `analyticalPivot` и `editableSheet`, `F2`/`F4`/`Ins`/`Del`/Excel copy-paste).
   - **React 19 Web (`apps/aifina-web`):** `AfDataGrid` поверх **TanStack Table v9 / AG Grid** со строго серверной курсорной пагинацией (окно 100–300 строк) и строковым `MoneyDto`.
4. **Контроль стабильности публичного ABI SDK:** семантическая проверка публичного Rust API (`cargo-semver-checks`), заморозка WIT-контрактов (`contracts/wit/aifina-*.wit`) и проверка канонического `contracts/openapi/aifina-v1.openapi.json` (`schemaHash`) в `aifina-ci`.

### Real-Code Verification / Constraints
- Все 17 пакетов архивного Dart `erp-sdk` сопоставлены по таблице переработки в Rust-крейты в [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md` §3](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md).

### Rejected Alternatives
- **Поддержание `tools/dep_graph_check.dart` + `tools/axioma_lints` + `dart_apitool` для доменного ядра:** отвергнуто — ядро целиком в Rust, проверка графа и инвариантов исполняется нативным `crates/aifina-ci` за `< 10 с`.
- **Передача 100k+ строк таблицы ОСВ целиком в Dart/JS память:** отвергнуто — вызывает OOM и фризы UI; заменено на `RustOpaque<GridSession>` и курсорную пагинацию.

### Affected Modules & Phases
- `crates/aifina-ci`, `crates/aifina-ctx`, `tools/bin/aifina-gate.sh`, `apps/aifina-client` (`AxDataGrid`), `apps/aifina-web` (`AfDataGrid`), `contracts/openapi/`, `contracts/wit/`.
- Фазы: `P1.5` (базовая структура Workspace), `P1.7` (`aifina-ci`, `aifina-ctx`, Canary/Zero-Skip, перенос golden-векторов `erp-sdk`), `P7.3–P7.5` (`AxDataGrid` и `AfDataGrid`), `P12` (`RegHub` + ABI-гейты).
