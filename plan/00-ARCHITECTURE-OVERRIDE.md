# AiFina 2.0 — Мастер-оверрайд архитектуры (`Architecture Delta & Precedence Law`)

> **Статус:** Утверждено владельцем продукта (06.12.2026) по итогам синтеза исследований `18..21`, `0_chatgpt` и перекрёстного синтеза `#22..#29` (Carbon & Neon) — 100% инженерных решений сведены в `specs/v2/01..08` и `examples/`.
> **Архитектурный выбор:** **Толстый `Unified Rust Core` (100% логики + Управляемые формы 2.0) + два максимально тонких UI-рендерера: `Flutter >=3.50.3` без Material (Desktop + Mobile ONLY) и `Vue 3.5 / TS` + Nuxt UI v4 + Themeply (Cloud / On-Prem Web) + Reuse First**.
> **Нормативные детализирующие спецификации (читать обязательно — 100% выжимка исследований, 0 самовольности):**
> 1. [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) — структура папок, 8-уровневый DAG, законы нейминга, карта замены 17 пакетов `erp-sdk`, единая таблица пинов версий + обходы CVE, Rust-контракты Слоя 0.
> 2. [`specs/v2/02-universal-tax-engine-and-packs.md`](specs/v2/02-universal-tax-engine-and-packs.md) — полный DDL 10 таблиц `aifina-tax`, 7 методов `TaxEngine`, `.atcp` v2 + Zero-Float `cel =0.16.1`, WIT `packs/ru.wasm` (5 batch-prefetch процедур + потоковый КНД 1151001 `5.12`), 500-профильный IPOG, `AmendmentProposal` (ст. 81 НК), `packs/ae` Golden Parity Gate.
> 3. [`specs/v2/03-studio-managed-forms-and-3level-sdk.md`](specs/v2/03-studio-managed-forms-and-3level-sdk.md) — Конструктор «Управляемые формы 2.0» (SPI `DomainCalculator`/`PublishGateValidator`), `Module Links`/`cst_*`, WIT `aifina:docs@1.0`, Apps 2B, Headless OEM (`uniffi =0.31.0` + `Kiota >=1.36.1` / `openapi-generator 7.28.0`), `rmcp =3.12.1` Progressive Discovery + XPIA/2-TX, `aifina-dev-mcp` (12 тулов), 24-задачный `AgentBench` (`K=3->5`).
> 4. [`specs/v2/04-execution-sequence-and-jit-playbook.md`](specs/v2/04-execution-sequence-and-jit-playbook.md) — ресурсосберегающая 10-волновая последовательность исполнения `P1.5..P12.6` и 15-минутный JIT-плейбук адаптации фаз `P2..P12`.
> 5. [`specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md`](specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) — `axioma-libsqlite3-sys` из ERP SDK (`[package] name = "libsqlite3-sys"`, `sqlite3mc-src =208.0.0`, SQLite `3.54.1`), `OsSecretStorePort` на 5 ОС, `aifina-schema-gen`, Command Outbox + пер-тенантный Delta-Pull, 4s ModeMigration, СКД 2.0 на PG 19 (16-stripe бакеты, `WAIT FOR LSN`, `QueryCostGuard`, потоковый XLSX `<32 MiB`) и `aifina-vopr` (`DST-F01..DST-F15`) + `aifina-chaos` (`F01..F15`, `cargo-mutants >= 90%`).
> 6. [`specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md`](specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) — `CryptoProvider` (`libcades_ffi.rs <=200 LOC`, `CAdES-E-A`, ФСБ-гейт ViPNet 4.4.8), 7-шаговый МЧД `003`, `aifina-parser-sandbox` (`libxml2 2.15.4` + 5 CVE-патчей + `uppsala 0.12.1` shadow CI), миграция 1С `.afmig` + `mig_3gate_recon` (0 DuckDB).
> 7. [`specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md`](specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) — `Wasmtime =51.0.1` до [перехода на LTS](decisions/ADR-wasmtime-lts-transition.md) + Javy v9.1.0, `af-app-bridge` (SEP-1865, `telosnex_inappwebview ^1.0.5`), 4-барьерный `RegHub` Kill-Switch (`<5 ms`), `aifina-client-bridge` (`flutter_rust_bridge =2.13.0`, обход Issue #3296), `MdiWorkspaceHost` + 120 FPS (Windows Skia opt-out `<400 ms`), `aifina-launcher` (`tough >=0.24.0`, `Slot A/B`, Astra ZPS).
> 8. [`specs/v2/08-managed-forms-protocol-and-axdatagrid.md`](specs/v2/08-managed-forms-protocol-and-axdatagrid.md) — `UiSchemaV2` (12 компонентов / 31 ребро `CatalogGuard`), протокол `FormSession` (T0 Sync + T1 Async, Epoch-Fenced Echo Suppression, `PasteTsvRange`), `AxDataGrid` (`two_dimensional_scrollables ^0.5.7` / `@tanstack/vue-table ^9.2.4`), `OverlaySandbox` и 7-стадийный `PublishGatekeeper`.
> 9. **Персональные механические чертежи задач (`plan/phases/<phase>/materials/<P_ID>/`):** 38 папок (43 модульных чертежа + 38 `README.md`, ~24 900 строк готовых Rust/SQL/WIT/JSON/Dart/TS контрактов, `build.rs`, машин состояний и тест-матриц), подключённые напрямую в `§1 Minimal Starting Reads` каждой затронутой карточки `P1.5..P12.6`.

---

## 1. Precedence Law (Закон приоритета — без переписывания 50+ старых карточек)

Этот документ является **высшим нормативным источником** по выбору технологического стека, языковым границам, библиотекам, структуре модулей, формату ID/денег и архитектуре Конструктора решений (`Studio 2.0`):

1. **Что этот файл ПЕРЕКРЫВАЕТ:**
   - Стек, рантайм, FFI/Sidecar и библиотечные решения в [`01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md`](01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md), [`04-AI-MCP-UX-AND-EXTENSIBILITY.md`](04-AI-MCP-UX-AND-EXTENSIBILITY.md), [`DECISIONS.md`](DECISIONS.md) (`ADR-001`, `ADR-002`, `ADR-005`, `ADR-007`, `ADR-029`, `ADR-035`, `ADR-052`, `ADR-054`, `ADR-057..063`, `ADR-074`) и карточках `P1.5..P12.6`.
   - Любые упоминания серверного Dart (`Relic`, `Shelf`, `apps/aifina-server` на Dart, `packages/aifina_ports` на Dart, `packages/aifina_rust_bridge`, `../packages/erp-sdk` как runtime-зависимости, HTTP-sidecar `aifina-sidecar` для бизнес-логики, ручного C11 FFI `aifina-ffi/src/lib.rs`, `DuckDB` на M1).
2. **Что этот файл СОХРАНЯЕТ НА 100%:**
   - Всю бухгалтерскую, налоговую, кадровую, складскую, миграционную и юридическую методологию (`402-ФЗ`, `152-ФЗ`, `63-ФЗ`, `228-ФЗ`, НДС 22%, УСН 20М / 5% / 7%, ОСНО 25%, ПБУ 18/02 №121н, ФСБУ 4/6/14/25/26/28, ЕНС `68.90`, КУДиР, ЭДО, ТКС, 6-НДФЛ/РСВ/ЕФС-1).
   - Все инварианты БД из [`specs/ddl/00-conventions-types-triggers-and-rls-templates.md`](specs/ddl/00-conventions-types-triggers-and-rls-templates.md) (`T01..T14`, `fin_entry_seal` + отложенный `FOREIGN KEY ... DEFERRABLE INITIALLY DEFERRED`, Paired `FORCE RLS`, 8-GUC пролог, `M01..M14`). *(В SQLite нет `DEFERRABLE` constraint-триггеров — сохраняем `fin_entry_seal` из `DDL 00 T12`!)*
   - Все протоколы безопасности, 9-барьерный HTTP-конвейер, RFC 9457, `cmd_receipt`, тикетный WebSocket, TUF `Slot A / Slot B`, `StorageSafetyGate`, `HumanActorProof`, 0 авто-списаний и golden-векторы.
3. **Жёсткое правило для `Context Scout` (Stage 0) и `Independent Reviewer` (Stage 2):**
   - `Stage 0` транслирует пути и команды из карточек `P2..P12` по таблице §3 в реальные пути Rust/Flutter в репозитории.
   - **Ревьюеру запрещено выставлять `Blocker` или `Major` за несовпадение старых Dart/Relic/FFI путей или команд из текста непереписанной карточки `P2..P12`, а также за технически обоснованное автоматическое расширение `§2 Locked Write Set` внутри репозитория `/home/vostrikov/projects/aifina` (если не нарушены жёсткие запреты `Forbidden / D6-2`: выход за пределы репо, мутация `golden-vectors`/`vectors.lock.json`, ослабление `aifina-ci`).**
   - Карточки `P2..P12` адаптируются по принципу **Just-In-Time (JIT)** — по одной фазе непосредственно перед её стартом (не переписываются массово заранее).

---

## 2. Целевая архитектура AiFina 2.0 (Вариант A)

```mermaid
flowchart TB
    subgraph UI["Two Ultra-Thin UI Renderers (0% Business Logic, 0% Direct SQLite/PG)"]
        FL["Thin Flutter 3.50.3+ без Material (apps/aifina-client): Native Desktop (Win/Mac/Linux) & Mobile (iOS/Android)<br/>Impeller/Skia 120 FPS • AxDataGrid • Managed Forms 2.0 Renderer • Isolated WebView Slot"]
        WEB["Thin Vue 3.5 / TS (apps/aifina-web): Cloud & On-Prem Browser<br/>Nuxt UI v4 • Themeply • TanStack Vue Table v9 + Virtual • Managed Forms 2.0 Renderer"]
    end

    subgraph EXT["External, OEM & AI"]
        APPS["L2B Out-of-Process Apps (OpenAPI 3.1 + Standard Webhooks + Outbox + CB)"]
        OEM["L3 Headless OEM (Rust Crates / UniFFI / Kiota SDK)"]
        AI["AI IDE: aifina-dev-mcp (<=20 tools) + aifina CLI"]
    end

    subgraph CORE["Thick Unified Rust Core (Edition 2024, 0% Dart Server, 0% HTTP Sidecar)"]
        API["aifina-api: Axum 0.8 + 9-Barrier Tower + utoipa 6 + rmcp 3.12 + WS"]
        BR["aifina-client-bridge: flutter_rust_bridge v2 (Native C-ABI ONLY: Desktop & Mobile)"]
        DOM["Domain DAG (0% country code): core / ports / org / parties / ledger / tax / stock / assets / treasury / docs / analytics / studio (Managed Forms 2.0)"]
        WASM["aifina-wasm-host: Wasmtime =51.0.1 (WASI 0.2 p2, AOT, Fuel+Mem+Epoch, Javy v9.1.0)"]
        PACK["Pure WASM Country Packs (batch prefetch): packs/ru.wasm • kz • ae"]
        INF["Thin Adapters <=250 LOC + aifina-parser-sandbox (bwrap/sandbox-exec/JobObject)<br/>Typst 0.15.1 • rust_xlsxwriter >=0.105 • calamine >=0.39 • libxml2 • CryptoProvider"]
        OBX["Outbox -> Async Transport/Crypto Gateway (КриптоПро/ViPNet, ТКС/ЭДО, Банки)"]
    end

    subgraph DB["Storage Ports (INT64 + Rational + DDL 00 T01..T14 + fin_entry_seal)"]
        SQ["aifina-store-sqlite: rusqlite + sqlite3mc 2.8.0 (SQLite >=3.54, STRICT)"]
        PG["aifina-store-pg: sqlx 0.9 TenantTx + Odyssey + PG 19 FORCE RLS"]
    end

    FL <== "Native FRB v2 (Offline) / HTTPS+WS (Cloud)" ==> BR
    WEB & APPS & AI <== "HTTPS / WS / MCP (OpenAPI 3.1)" ==> API
    OEM <== "Direct Crates / UniFFI" ==> DOM
    BR & API --> DOM
    DOM <--> WASM --> PACK
    DOM --> INF & OBX & SQ & PG
```

### Зоны ответственности языков
| Слой | Стек | Граница ответственности |
|---|---|---|
| **Толстое ядро + Сервер + SDK** | **Rust** (`Edition 2024`, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в домене) | 100% бизнес-логики, CQRS (`CommandBus` / `SemanticQuery`), `aifina-api`, `aifina-store-pg`, `aifina-store-sqlite`, `aifina-launcher`, `aifina-wasm-host`, `aifina-parser-sandbox`, **renderer-agnostic UI-схемы `aifina-studio`**, `packs/ru`. |
| **Тонкий Desktop + Mobile клиент** | **Thin Flutter UI** (`apps/aifina-client`, Flutter `>=3.50.3 <4.0.0`, Dart `^3.14.0`, Native Desktop & Mobile ONLY) | **Только** нативный рендеринг без Material и Cupertino UI (`WidgetsApp.router`, `naked_ui ^1.5.0` внутри `aifina_ui`, `@themeply/flutter`, Impeller/Skia), локальный UI-state, `AxDataGrid`, рендерер **Управляемых форм 2.0**, визуальный редактор `Studio`, изолированный WebView-слот для редких 3rd-party UI. **Запрещено:** бизнес-логика, прямой `sqlite3`/`postgres`/`drift`, Flutter Web (`dart2js`/`skwasm` не требуется). |
| **Тонкий Web-клиент (Cloud / On-Prem)** | **Thin Vue 3.5 / TypeScript 5.9** (`apps/aifina-web`, `strict`, `noUncheckedIndexedAccess`, 0 `any`, 0 `number` для денег) | **Только** легковесный браузерный рендерер тех же самых JSON-схем **Управляемых форм 2.0** из `aifina-api` (`@tanstack/vue-table ^9.2.4` + `@tanstack/vue-virtual ^3.13.48`, нативный `Ctrl+F`, `<aifina-deal-invoices>` на Vanilla TS + Shadow DOM). **Запрещено:** бизнес-логика в браузере, `number` для денег, AG Grid. |
| **Мост Rust ↔ UI** | **`flutter_rust_bridge` v2 (Native ONLY)** + **HTTPS/WS (Cloud/Web)** | В Offline Desktop/Mobile: `aifina-client-bridge` через нативный C-ABI FRB v2. В Cloud/On-Prem (и всегда в `apps/aifina-web`): типизированный HTTPS/WS клиент к `aifina-api` (автогенерация TS-типов из OpenAPI 3.1 `utoipa`). |

---

По [ADR-PL-04](product-launch/adr/ADR-PL-04-flutter-atelier-design-system-vue-and-ui-plugins.md) Web собирается через Vite на Vue 3.5 (от 3.5.44), Pinia 4, Vue Router 5, TanStack Vue Query v5, Nuxt UI v4 (`@nuxt/ui ^4.13.1` через `@nuxt/ui/vite`), Tailwind CSS v4 и Themeply (`@themeply/vue`). Проверка типов выполняется через `vue-tsc --noEmit`. Импорт `UTable` запрещён из-за зависимости от Table v8.

## 3. Таблица трансляции для исполнителей (Old Plan → AiFina 2.0)

| Старое в карточках `P1.5..P12.6` | Новое в AiFina 2.0 |
|---|---|
| `apps/aifina-server` (`Dart` + `Relic ^2.0.1` + `dart build cli`) | `crates/aifina-api` + `crates/aifina-server` (`Rust` + `Axum 0.8` + `utoipa 6` + `rmcp >= 3.12.1`) |
| `packages/aifina_ports` (Dart) | `crates/aifina-ports` (чистый Rust-крейт, 0 `axum`/`sqlx`/`rusqlite`/`tokio`) |
| `packages/aifina_rust_bridge` + `crates/aifina-ffi/src/lib.rs` (C11 FFI) | Прямые вызовы Rust-крейтов на сервере + `crates/aifina-client-bridge` (`flutter_rust_bridge` v2 Native) для Desktop/Mobile |
| `crates/aifina-sidecar` (HTTP-маршруты + `bwrap`) | Маршруты слиты в `aifina-api`; `bwrap_runner.rs` + `worker.rs` выделены в `crates/aifina-parser-sandbox` |
| `apps/aifina-client` SQLite/Keystore/Backup/Anchor на Dart | `crates/aifina-store-sqlite` (`rusqlite` + `sqlite3mc 2.8.0`, SQLite `>= 3.54`) + тонкий Flutter shell |
| `apps/aifina-launcher` на Dart | `crates/aifina-launcher` (нативный Rust-бинарник TUF + `Slot A / Slot B`) |
| `modules/tax-statutory-ru` / страновой код в `tax` | Универсальный `crates/aifina-tax` (0% страновых токенов) + `packs/ru` (`.atcp` + `packs/ru.wasm` + Outbox коннекторы) |
| `tools/axioma_lints` + `tools/ctx/bin/ctx.dart` | Rust Anti-Decay CI (`clippy`/`cargo-audit`/`cargo-deny`/`aifina-ci`) + Flutter UI lints + `crates/aifina-ctx` |
| `../packages/erp-sdk` (Dart runtime dep) | Архивная спецификация; golden-векторы переносятся в Rust CI, 0 runtime-зависимости от Dart `erp-sdk` |
| `DuckDB` в `aifina-olap` на M1 | Отложено на Фазу 3+; на M1 — PostgreSQL 19 `ROLLUP/CUBE` + `FORCE RLS` (`mig_3gate_recon.rs` → `aifina-migration`) |

---

## 4. Чистый ацикличный SDK, данные и Конструктор решений (`Studio 2.0`)

### 4.1. Модульный DAG (см. [`MODULE-NAMING-AND-BOUNDARIES.md`](MODULE-NAMING-AND-BOUNDARIES.md))
- **9 Core SDK модулей (`crates/aifina-*`, 0% страновой логики):** `org`, **`parties`**, `ledger`, `tax`, **`stock`**, `assets`, `treasury`, `docs`, `analytics`. *(Выделение `parties` и `stock` делает граф зависимостей строго ацикличным до старта Фазы 2.)*
- **5 Platform модулей:** `studio`, `licensing`, `partners`, `bridges`, `migration`.
- **Страновые пакеты (`packs/`):** `packs/ru` (`.atcp` данные, `packs/ru.wasm` pure compute с batch prefetch, async Outbox коннекторы к КриптоПро/ТКС/ЭДО), `packs/<iso>`.
- **Отраслевые конфигурации (`configs/`):** `trade`, `marketplaces`, `payroll`, `construction`, `holding`.

### 4.2. Инварианты данных (0 компромиссов)
- **Идентификаторы:** **Префиксные ULID** (`org_01J...`, `pty_01J...`, `doc_01J...`, `acc_01J...`, `tax_01J...`, монотонно сортируемый `TEXT`, 30–32 симв.) — защита от подмены типов ID людьми и ИИ-агентами.
- **Деньги:** `i64` minor units (ISO 4217) внутри Rust и БД (`INTEGER` / `BIGINT`); на всех внешних JSON / JCS / FRB швах строго объект **`{ "minor": "1250050", "currency": "RUB" }`** (десятичная строка без ведущих нулей, 0 `double`/`float`/`num`, 0 `Int64List` на Web).
- **Ставки и округление:** рациональные **`(rate_num, rate_den)`** в `aifina-tax` (`22/100`, `22/122`, `5/105`, `7/107`; `rate_nano` допустим для общих долей/коэффициентов) + **явный `RoundingMode` в каждом правиле (0 скрытых дефолтов)**.
- **Количества:** первичка `i128` (`10^11`, строкой на проводе), склад `qty_micro` (`i64`, `10^6`, строкой на проводе).
- **Внешняя сериализация:** строго RFC 8785 JCS (проверено на 440 тест-векторах; `serde_jcs 0.1` **запрещён**).

### 4.3. Конструктор решений AiFina Studio 2.0 («Управляемые формы 2.0» — 3 слоя)
1. **Слой 1 — Управляемые формы 2.0 (~85–90% экранов):** декларативные UI-схемы (`UiSchemaV2`, 12 компонентов / 31 ребро `CatalogGuard`) из Rust Builder API / YAML (`serde-saphyr` + `oneyaml`) / БД `aifina-studio`. Два ультра-тонких рендерера (`apps/aifina-client` Thin Flutter Native Desktop/Mobile с `two_dimensional_scrollables ^0.5.7` и `apps/aifina-web` Thin Vue 3.5 с `@tanstack/vue-table ^9.2.4` + `@tanstack/vue-virtual ^3.13.48`) отрисовывают один и тот же JSON-контракт без единой строчки бизнес-логики. Кастомные поля (`cst_*`) и связи (`Module Links`) применяются без перезапуска и без DDL-миграций ядра.
2. **Слой 2 — Логика и расширения (~8%):** формулы/КС на Zero-Float **Google CEL (`cel =0.16.1`)**; сложная детерминированная транзакционная логика — **WASM 2A** (`Wasmtime =51.0.1` + `wasmtime-wasi =51.0.1` `p2` ONLY, AOT `.cwasm`, `PoolingAllocationConfig`, `Fuel + Mem + Epoch`, Javy v9.1.0, 0 I/O в транзакции); внешние сервисы на любом языке — **Apps 2B** (OpenAPI 3.1 + Standard Webhooks + Outbox + `Idempotency-Key` 30 дн. + Circuit Breaker).
3. **Слой 3 — Нестандартные экраны (5%) и Headless OEM:** редкие кастомные 3rd-party UI-виджеты (Гант, карта склада, маркетплейс `RegHub`) открываются в **изолированном WebView/iframe слоте** (`telosnex_inappwebview ^1.0.5` / cross-origin Sandbox Proxy + `<iframe sandbox="allow-scripts">`, протокол `af-app-bridge` SEP-1865); для OEM — прямые Rust crates + `uniffi =0.31.0` (0 `uniffi/tokio`) + `Kiota >=1.36.1` / `openapi-generator 7.28.0`; для ИИ — `aifina-dev-mcp` (12 тулов), `aifina` CLI, 24-задачный `AgentBench`, RFC 9457 с полем `hint`.

---

## 5. Манифест Reuse First (Запрет велосипедов — порог >250 LOC → ADR)

Любая новая низкоуровневая инфраструктурная реализация (криптография, ASN.1/CMS/CAdES, XML/XSD, ZIP/XLSX, PDF, HTTP/MCP-парсеры) объёмом **>250 LOC** требует отдельного ADR с доказательством отсутствия зрелой библиотеки.

### Обязательные замены (Wave 0 — исполняется в составе `P1.5` до старта `P2.1`)
| Удаляем / сжимаем | LOC | Утверждённая замена |
|---|---:|---|
| `aifina-crypto-gost/src/{gost_verify,cades_enhancer}.rs` | −4 731 | `CryptoProvider`: КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1` (63-ФЗ прод), RustCrypto (`cms`, `x509-cert >= 0.3`, `der >= 0.8`, `streebog >= 0.11`) для парсинга, OpenSSL 3.5 + `gost-provider` в CI |
| `aifina-xml-xsd/src/xsd_offline_validator.rs` | −3 984 | Тонкая обёртка `<= 200 LOC` над `libxml2` (`NONET`, без `NOENT/DTDLOAD/<!DOCTYPE>`, `encoding_rs`) внутри `aifina-parser-sandbox` (+ shadow CI на `uppsala`) |
| `aifina-render/src/xlsx_zip64_stream.rs` | −1 185 | `rust_xlsxwriter >= 0.105` (~100 LOC, барьер `10^15-1` + защита от формульных инъекций) + `calamine >= 0.39` |
| `aifina-crypto-gost/src/mchd_003.rs` | 1 214 → ~250 | Сжать поверх `quick-xml >= 0.41` + `libxml2` и вынести границу в `packs/ru` |
| `aifina-ffi/src/lib.rs` + `packages/aifina_rust_bridge` | −7 724 | Заменить на `aifina-client-bridge` (`flutter_rust_bridge` v2 Native); **сохранить** `storage_safety_gate.rs` и `pkcs11_bridge.rs` |
| `aifina-olap` (`duckdb` + раскол `arrow 54/60`) | — | Убрать `duckdb` и `gost3410` из `Cargo.toml` до Фазы 3+; перенести `mig_3gate_recon.rs` в `aifina-migration` |
| `serde_jcs 0.1` | — | Заменить на проверенную на всех 440 векторах RFC 8785 реализацию JCS |
| `sqlite3mc-src` (застрявший на SQLite `3.53.4`, RUSTSEC-2026-0459) | — | Сборка upstream амальгамации `sqlite3mc 2.8.0` поверх SQLite `>= 3.54` через `cc` (резерв: `sqlcipher-src v421`) |

---

## 6. Универсальный `aifina-tax` vs `packs/ru`

- **`crates/aifina-tax` (ядро):** 10 универсальных таблиц (`INT64`, `JSON_DOC`, `tax_filing_unit` с `parent_filing_unit_id`, `tax_entry_tag`, `tax_event` и `tax_period_lock` с обязательными `pack_sha256` и `rule_snapshot_hash`, необратимый замок `FILED_LOCKED`), 7 публичных методов SDK, рантайм Google CEL, загрузка подписанных `.atcp` (SHA-256 + Ed25519) из БД при регистрации. **CI-бан** на страновые токены (`RU`, `ФНС`, `КНД`, `76.АВ`, `68.90`, хардкод ставок и КБК).
- **`packs/ru`:** (1) пакет данных `ru.atcp` (ставки `22/100`, `22/122`, `5/105`, `7/107`, пороги УСН 2026–2029, CoA РСБУ, теги КНД 1151001, КС на CEL, шаблоны Typst); (2) `packs/ru.wasm` (ЕНС 7 очередей/пени, КУДиР с категорийными условиями, ст. 170 5%, ПБУ 18/02 №121н, XML КНД); (3) async Outbox RU Connector (КриптоПро/ViPNet, МЧД ЦПРР, ТКС, ЮЗЭДО).

---

## 7. План поэтапного перехода (без добавления лишних карточек)

1. **`P1.5` (включая Wave 0):** чистка `Cargo.toml`/`Cargo.lock` (CVE + Reuse First + снос 4 велосипедов), создание `crates/aifina-ports` и `crates/aifina-parser-sandbox`, сборка единого Rust-хоста `crates/aifina-api` + `crates/aifina-server`.
2. **`P1.6`:** перенос `sqlite3mc 2.8.0` / 3-слотового keystore / `LocalAuthorityAnchor` / `LocalVaultCasAdapter` / `EncryptedVacuumBackup` в `crates/aifina-store-sqlite`, перенос TUF `Slot A / Slot B` в `crates/aifina-launcher`, сборка тонкого нативного Flutter-клиента `apps/aifina-client` (Desktop + Mobile, нативный `flutter_rust_bridge` v2 / HTTPS Cloud) и стартового каркаса тонкого Vue 3.5 Web-клиента `apps/aifina-web` (HTTPS/WS к `aifina-api`).
3. **`P1.7`:** Rust + Thin Flutter Anti-Decay CI, негативная канарейка, `Zero-Skip`, `pooler_tx_lint`, `crates/aifina-ctx` и `tools/bin/aifina-gate.sh`.
4. **`P2..P12` (JIT-адаптация):** перед стартом каждой следующей фазы обновляются только §2 (пути) и §5 (команды) её карточек под живой код (без переписки всего плана заранее).
5. **Единый источник истины по проверкам:** устаревший аудит бумажного плана (`verify.mjs`) удалён; источником истины является живой CI репозитория (`tools/bin/aifina-gate.sh` + `aifina-ci`).

---

## Future Extraction Boundary: ERP SDK (Platform Crates)
- Keep platform/utility crates (`aifina-core`, `aifina-ports`, `aifina-authz`, `aifina-licensing` / `ControLLM`, `aifina-schema-gen`, `aifina-studio`, `aifina-parser-sandbox`, `aifina-wasm-host`, and the future `rmcp`/agentools MCP layer) **100% domain-agnostic** (zero accounting/GL/country coupling).
- Do NOT extract them prematurely while ERP SDK is still evolving; once ERP SDK is ready (e.g. for `AiResto` / `Billium` / `AiFina`), these crates will lift cleanly into ERP SDK with zero rewrite.
