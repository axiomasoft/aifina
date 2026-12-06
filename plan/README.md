# План разработки платформы AiFina 2.0 (`plan/`)

> **Высший нормативный источник архитектуры (читать первым):** [`00-ARCHITECTURE-OVERRIDE.md`](./00-ARCHITECTURE-OVERRIDE.md) · [`MODULE-NAMING-AND-BOUNDARIES.md`](./MODULE-NAMING-AND-BOUNDARIES.md) · [`specs/v2/01..08`](./specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)
> **Модульные чертежи задач:** для всех 38 карточек волны синтеза `#22..#29` созданы самодостаточные папки `plan/phases/<phase>/materials/<P_ID>/` (43 чертежа + 38 `README.md`, ~24 900 строк), привязанные к `§1 Minimal Starting Reads` соответствующих карточек.
> **Для запуска исполнения** откройте [`NEXT_SESSION_PROMPT.md`](./NEXT_SESSION_PROMPT.md) и §4–5 [ростера и промпта оркестратора](./EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md). Профиль `m1-core` включает 65 карточек до `P8.7`, `full` — 89 до `P12.6`.
> **Единый источник истины по проверкам репозитория:** `tools/bin/aifina-gate.sh` + `crates/aifina-ci` + `cargo fmt/clippy/test` (см. `AGENTS.md`).
> **Единый реестр архитектурных решений (`ADR-001 .. ADR-075`):** [`DECISIONS.md`](./DECISIONS.md) · **Леджер закрытия аудитов:** [`AUDIT-CLOSURE-LEDGER.md`](./AUDIT-CLOSURE-LEDGER.md).

---

## 1. Архитектурная формула целевой платформы `AiFina 2.0`

**AiFina 2.0** — полноценный двуликий AI-native аналог платформы и типовых конфигураций «1С:Предприятие» в экосистеме `Axioma`, построенный по формуле: **«Толстый `Unified Rust Core` (100% бизнес-логики, сервера, БД, универсального `aifina-tax` и Конструктора Управляемых форм 2.0) + два ультра-тонких UI-рендерера (`Thin Flutter Native Desktop/Mobile` и `Thin React 19 Web`) + `Reuse First` + изолированные страновые пакеты (`packs/ru`, `packs/ae`) и отраслевые конфигурации (`configs/*`)»**.

```mermaid
flowchart TB
    subgraph UI["Два ультра-тонких UI-рендерера (0% бизнес-логики, 0% прямых БД, 0% Flutter Web)"]
        FL["apps/aifina-client: Thin Flutter Native Desktop (Win/Mac/Linux) & Mobile (iOS/Android) — AxDataGrid (RustOpaque GridSession), Managed Forms 2.0, WebView SEP-1865"]
        WEB["apps/aifina-web: Thin React 19 / TS SPA (Cloud & On-Prem Browser) — TanStack Table v9 + Virtual, Managed Forms 2.0, iframe SEP-1865, FlexCRM Web Component"]
    end

    subgraph CoreRust["Толстый Unified Rust Core (crates/aifina-rs, Edition 2024, rustc >= 1.99.1, 0% серверного Dart)"]
        API["aifina-api & aifina-server: Axum 0.8 + 9-барьерный Tower + utoipa 6 + rmcp =3.12.1 (0 chrono, 0 auth) + WS"]
        BR["aifina-client-bridge: flutter_rust_bridge >= 2.13.0 (Native C-ABI ONLY)"]
        L0["Слой 0: aifina-core (PrefixedUlid, Money i64, RationalRate, JCS 440) · aifina-ports (10 портов) · aifina-authz"]
        SDK["9 Core SDK (org, parties, ledger, tax [0% стран], stock, assets, treasury, docs, analytics [PG 19]) + 5 Platform (studio, licensing, partners, bridges, migration)"]
        WASM["aifina-wasm-host (Wasmtime =51.0.1, WASI 0.2 p2 sync, Javy v9.1.0) + aifina-parser-sandbox (bwrap+seccomp/Seatbelt/AppContainer+JobObject)"]
        INF["Reuse First адаптеры <= 250 LOC: Typst 0.15.1 + lopdf · rust_xlsxwriter >= 0.105 · calamine >= 0.39 · libxml2 + shadow uppsala · CryptoProvider + cryptoki >= 0.12.1"]
    end

    subgraph Packs["Страновые пакеты и отраслевые конфигурации"]
        RU["packs/ru: ru.atcp v2 + packs/ru.wasm (ЕНС, КУДиР, ст.170, ПБУ 18/02, XML КНД) + Outbox Connector (КриптоПро, МЧД 003, ТКС, ЭДО)"]
        AE["packs/ae (эталонный второй пакет для Golden Parity Gate в P4.5)"]
        CFG["configs/{trade, marketplaces, payroll, construction, holding}"]
    end

    subgraph Storage["Три равноправных контура хранения с Dual-DB паритетом (DDL 00 T01..T14 + fin_entry_seal)"]
        C1["Контур 1 Standalone: aifina-store-sqlite (rusqlite + sqlite3mc 2.7.1, SQLite >= 3.54, STRICT, WAL, StorageSafetyGate)"]
        C2["Контур 2 On-Prem: aifina-server + PG 19 / SQLite + aifina-launcher (TUF Slot A/B) + Air-Gap AI Pack + .axlic 3/5"]
        C3["Контур 3 Cloud SaaS 152-ФЗ: aifina-store-pg (sqlx 0.9 TenantTx) + Tiered PG 19 + Yandex Odyssey 1.3+ + Paired FORCE RLS"]
    end

    FL <-->|"Native FRB v2 (Offline) / HTTPS+WS (Cloud)"| BR
    FL & WEB <-->|"HTTPS / WS / OpenAPI 3.1"| API
    BR & API --> L0 --> SDK
    SDK <--> WASM --> RU & AE & CFG
    SDK --> INF & C1 & C2 & C3
```

### Ключевые архитектурные опоры AiFina 2.0
1. **Толстый `Unified Rust Core` + Два ультра-тонких UI-рендерера + `Reuse First`:**
   - **100% бизнес-логики, сервера, БД-доступа, универсального налогового движка, WASM-хоста и схем Управляемых форм 2.0 живёт в Rust** (`crates/aifina-rs/crates/aifina-*`, Edition 2024, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в домене, `0%` серверного Dart, `0%` ручного C-FFI и HTTP-сайдкара бизнес-логики).
   - **Два ультра-тонких рендерера (`0%` бизнес-логики, `0%` прямых SQLite/PG):** `apps/aifina-client` (Thin Flutter Native Desktop & Mobile ONLY, `0%` Flutter Web) и `apps/aifina-web` (Thin React 19 / TypeScript `strict` SPA + `<aifina-deal-invoices>` Web Component для `FlexCRM`).
   - **Reuse First (`> 250 LOC` infra → ADR):** `CryptoProvider` (КриптоПро `libcades` `<= 200 LOC`/DSS 2.0/`CryptCP 5.0` + `cryptoki >= 0.12.1` + RustCrypto + OpenSSL 3.5 CI), `libxml2 2.15.4` (+5 CVE-патчей) в `aifina-parser-sandbox` (+ shadow `uppsala =0.12.1`), `Typst 0.15.1` + `lopdf` XMP + `veraPDF`, `rust_xlsxwriter =0.105.0`, `calamine >= 0.39.0`, `Wasmtime =51.0.1`, Zero-Float Google CEL `cel =0.16.1`, `jsonschema >= 0.28`, `serde_json_canonicalizer =0.4.1` (RFC 8785 JCS 440 тест-векторов).
2. **12 незыблемых законов ядра:** `PrefixedUlid` (`ten_`, `org_`, `pty_`, `usr_`, `acc_`, `jrn_`, `doc_`, `tax_`, `stk_`, `ast_`, `pay_`, `cmd_`, `cst_`, `ext_`); `0 float/double` в деньгах (`i64` minor + wire `{"currency":"RUB","minor":"1250050"}`), рациональные `(rate_num, rate_den)` + **явный `RoundingMode`** без дефолтов; `100% append-only` WORM-проводки с защитой `fin_entry_seal` + `DEFERRABLE` FK в SQLite / `DEFERRABLE` триггерами в PG 19 и Красным сторно `is_red_storno`; `0%` страновых токенов в `crates/aifina-tax` + подписанные `.atcp` v2 в `packs/ru` (НДС 22% 425-ФЗ, УСН 20М 228-ФЗ 2026–2029, ОСНО 25%, ПБУ 18/02, ФСБУ 4/6/14/25/26/28, ЕНС 68.90) и `packs/ae`; `SemanticQuery` на PG 19 `ROLLUP/CUBE` + `FORCE RLS` (`0 DuckDB` на M1); `HumanActorProof` и `0` авто-списаний (`ai_forbidden = true`); Paired `FORCE RLS` (`axioma_app` + `axioma_ledger_guard`, 8-GUC пролог, `M01..M14`); запрет monkey-patching `&Вместо`; `aifina-ci` + `tools/bin/aifina-gate.sh` + кросс-провайдерный закон `executor != reviewer` в `:ro` `bwrap`.

---

## 2. Навигация по плану

### Уровень 0 — Высший оверрайд, структура модулей, корневой синтез и мастер-реестры (`plan/`)

| Документ | Назначение |
|---|---|
| [`00-ARCHITECTURE-OVERRIDE.md`](./00-ARCHITECTURE-OVERRIDE.md) | **Высший нормативный источник AiFina 2.0 (`Precedence Law`)** — стек Unified Rust Core + Thin Flutter Native + Thin React 19 Web, таблица трансляции старого плана, Reuse First (Wave 0) и поэтапный переход |
| [`MODULE-NAMING-AND-BOUNDARIES.md`](./MODULE-NAMING-AND-BOUNDARIES.md) | **Реестр чистого нейминга и границ модулей** — 9 Core SDK (`org`, `parties`, `ledger`, `tax`, `stock`, `assets`, `treasury`, `docs`, `analytics`), 5 Platform (`studio`, `licensing`, `partners`, `bridges`, `migration`), `packs/*`, `configs/*` |
| [`00-VISION-AND-EVOLUTION-SYNTHESIS.md`](./00-VISION-AND-EVOLUTION-SYNTHESIS.md) | Эволюция продукта до полноценного AI-native аналога 1С, закрытие 24 исторических коллизий (`C-01..C-24`) и 12 незыблемых законов ядра |
| [`01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md`](./01-PLATFORM-ARCHITECTURE-AND-STACK-CONVERGENCE.md) | Макро-формула стека AiFina 2.0, 8-уровневый DAG Rust-крейтов, матрица 3 контуров развёртывания, дерево монорепо `aifina/` и швы роста |
| [`02-ACCOUNTING-TAX-AND-METADATA-ENGINE.md`](./02-ACCOUNTING-TAX-AND-METADATA-ENGINE.md) | 6 примитивов метаданных без травм 1С, трёхконтурная ГК (`MGMT + RSBU + MGMT_ELIM`), `Zero-Reposting`, универсальный `aifina-tax` и `packs/ru` (налоги РФ 2026–2029, ФСБУ, `.atcp v2`, ЕНС) |
| [`03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md`](./03-ACCESS-TENANCY-LICENSING-AND-WHITELABEL.md) | Иерархия `L0..L3` (`Tiered PG 19 + Odyssey + sqlx 0.9 TenantTx`), `aifina-authz` (8 персон + SoD + `HumanActorProof`), `PII Vault` 152-ФЗ, 3 плоскости `.axlic` и B2B2C кабинет бухфирмы (`aifina-partners`) |
| [`04-AI-MCP-UX-AND-EXTENSIBILITY.md`](./04-AI-MCP-UX-AND-EXTENSIBILITY.md) | `Stateless MCP 2026-07-28` (`rmcp =3.12.1`), 5 AI-агентов учёта, СКД 2.0 (PG 19 `ROLLUP/CUBE`), два тонких UI-рендерера, Конструктор Управляемых форм 2.0 (`aifina-studio`) и швы экосистемы |
| [`05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md`](./05-MASTER-ROADMAP-SKELETON-AND-OPEN-DECISIONS.md) | Сводная дорожная карта `13` фаз (`Phase 00..12`, эшелоны `M1..M4`), 10-волновое исполнение, таблица `100%` закрытия `23` развилок `DF-01..DF-23` и протокол верификации |
| [`DECISIONS.md`](./DECISIONS.md) | **Мастер-реестр всех 75 архитектурных решений (`ADR-001 .. ADR-075`)** с трассировкой на модули, `DF-*`, `C-*` и `Premortem К1..К6` |
| [`EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md`](./EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md) | **Главный ростер ИИ-роя (`89` задач `P0.1..P12.6`)**, бюджет усилий моделей, изоляция `:ro` `bwrap`, стоп-триггеры `D6-1..D6-5` и промпт `/goal` |
| [`NEXT_SESSION_PROMPT.md`](./NEXT_SESSION_PROMPT.md) | **Актуальный оперативный промпт запуска следующей сессии** (пост-`P1.4`, старт `P1.5` Wave 0 + `aifina-api`) |
| [`AUDIT-CLOSURE-LEDGER.md`](./AUDIT-CLOSURE-LEDGER.md) | **Леджер закрытия всех замечаний аудитов (`0` открытых дефектов)** и квитанции проверок |

---

### Уровень 0B — Нормативные спецификации AiFina 2.0 (`plan/specs/v2/01..08`)

| Файл | Назначение |
|---|---|
| [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](./specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) | Эталонная структура каталогов, 8-уровневый DAG, законы нейминга и `PrefixedUlid`, карта замены 17 архивных пакетов `erp-sdk`, единая таблица пинов версий + обходы CVE (`Reuse First`), Rust-контракты Слоя 0 |
| [`specs/v2/02-universal-tax-engine-and-packs.md`](./specs/v2/02-universal-tax-engine-and-packs.md) | Полный SQL DDL 10 таблиц `crates/aifina-tax`, 7 методов `TaxEngine`, `.atcp` v2 + Zero-Float `cel =0.16.1` (3-слойный гейт + 6 хост-функций), WIT `packs/ru.wasm` (5 batch-prefetch процедур + потоковый КНД 1151001 `5.12`), 500-профильный IPOG, `AmendmentProposal` (ст. 81 НК), CI-бан страновых токенов и `packs/ae` Golden Parity Gate |
| [`specs/v2/03-studio-managed-forms-and-3level-sdk.md`](./specs/v2/03-studio-managed-forms-and-3level-sdk.md) | Конструктор «Управляемые формы 2.0» (`crates/aifina-studio`, SPI `DomainCalculator`/`PublishGateValidator`), `Module Links`/`cst_*`, WIT `aifina:docs@1.0`, Apps 2B, Headless OEM (`uniffi =0.31.0` / `Kiota >=1.36.1` / `openapi-generator 7.28.0`), `rmcp =3.12.1` Progressive Discovery + XPIA/2-TX, `aifina-dev-mcp` (12 тулов), `aifina-cli`, 24-задачный `AgentBench` (`K=3->5`) |
| [`specs/v2/04-execution-sequence-and-jit-playbook.md`](./specs/v2/04-execution-sequence-and-jit-playbook.md) | 10-волновая последовательность исполнения `P1.5..P12.6`, точки контроля и 15-минутный JIT-плейбук адаптации фаз `P2..P12` |
| [`specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md`](./specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) | `aifina-libsqlite3-sys` (`sqlite3mc-src =207.1.0`, SQLite `3.54.1`), `OsSecretStorePort` (5 ОС) и WAL lifecycle, `aifina-schema-gen`, Command Outbox + пер-тенантный Delta-Pull, 4s ModeMigration, СКД 2.0 на PG 19 (16-stripe бакеты, `WAIT FOR LSN`, `QueryCostGuard`, потоковый XLSX `<32 MiB`), `aifina-vopr`/`aifina-chaos` (`F01..F15`) и `cargo-mutants >= 90%` |
| [`specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md`](./specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) | `CryptoProvider` (`libcades_ffi.rs <=200 LOC`, `CAdES-E-A`, ФСБ-гейт ViPNet 4.4.8), 7-шаговый валидатор МЧД `003`, `aifina-parser-sandbox` (`libxml2 2.15.4` + 5 CVE-патчей + shadow `uppsala =0.12.1`), миграция из 1С (`.afmig`, `Dual-000`, `mig_3gate_recon`, 10 аномалий) |
| [`specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md`](./specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) | `Wasmtime =51.0.1` + Javy v9.1.0, `af-app-bridge` (SEP-1865, `telosnex_inappwebview ^1.0.5`), 4-барьерный `RegHub` Kill-Switch (`<5 ms`), `aifina-client-bridge` (`flutter_rust_bridge =2.13.0`, обход Issue #3296), `MdiWorkspaceHost` + 120 FPS (Windows Skia opt-out), `aifina-launcher` (`tough >=0.24.0`, `Slot A/B`, Astra ZPS) |
| [`specs/v2/08-managed-forms-protocol-and-axdatagrid.md`](./specs/v2/08-managed-forms-protocol-and-axdatagrid.md) | `UiSchemaV2` (12 компонентов / 31 ребро `CatalogGuard`), протокол `FormSession` (T0 Sync + T1 Async, Epoch-Fenced Echo Suppression, `PasteTsvRange`), `AxDataGrid` (`two_dimensional_scrollables ^0.5.7` / `@tanstack/react-table ^9.3.1`), `OverlaySandbox` и 7-стадийный `PublishGatekeeper` |

---

### Уровень 1 — Кластеры архитектурных решений (`plan/decisions/01..10-*.md`)

| Кластер | Диапазон ADR | Тематика |
|---|---|---|
| [`decisions/01-platform-stack-rust-and-3-contours.md`](./decisions/01-platform-stack-rust-and-3-contours.md) | `ADR-001 .. ADR-008` | Стек AiFina 2.0 (`Unified Rust Core`, `Axum 0.8`, `sqlx 0.9`, `sqlite3mc 2.7.1`, `Slot A/B`, `Reuse First`, Thin Flutter Native + Thin React 19 Web, `PrefixedUlid`, JCS 440) |
| [`decisions/02-tenancy-access-licensing-and-whitelabel.md`](./decisions/02-tenancy-access-licensing-and-whitelabel.md) | `ADR-009 .. ADR-016` | `Tiered PG 19 + Odyssey`, парный `FORCE RLS` (8-GUC), `L0..L3`, 8 персон и SoD, двухключевой `PII Vault`, 3 плоскости `.axlic` и консолидация ВГО |
| [`decisions/03-metadata-ledger-and-zero-reposting.md`](./decisions/03-metadata-ledger-and-zero-reposting.md) | `ADR-017 .. ADR-023` | 6 примитивов метаданных, План счетов 94н + `000.OB`, 3 книги и `ReconBridgeCode`, `Zero-Reposting`, клиринг `60/62 + 76.АВ`, 5 дат и мультивалюта ПБУ 3 / 363-ФЗ |
| [`decisions/04-tax-fsbu-regcloud-and-ens.md`](./decisions/04-tax-fsbu-regcloud-and-ens.md) | `ADR-024 .. ADR-032` | НДС `22%` (425-ФЗ, стр. `5б`), УСН `20 млн ₽` (`425-ФЗ` / `228-ФЗ`) и решётка КУДиР `15%`, ПБУ 18/02 № 121н, ФСБУ 6/26/25/4 (`v5.11`), `.atcp v2` и ЕНС `68.90` |
| [`decisions/05-edo-ukep-archive-and-bank-treasury.md`](./decisions/05-edo-ukep-archive-and-bank-treasury.md) | `ADR-033 .. ADR-040` | УПД `5.03` / УКД `5.02`, роуминг ЭДО и УС до `2027-01-11`, `CryptoProvider` (`КриптоПро`/`cryptoki`) + МЧД `003`, XPIA-safe OCR, архив 402-ФЗ, банки, `57.03` и прогноз кассовых разрывов |
| [`decisions/06-trade-inventory-and-marketplace-sellers.md`](./decisions/06-trade-inventory-and-marketplace-sellers.md) | `ADR-041 .. ADR-046` | `aifina-stock` (`FIFO/AVCO` `ZQC-01`, `inv_lot_lineage`, неотфактурованные поставки и ТЗР), Честный ЗНАК (`FBO 00005` vs `FBS`) + РНПТ УСН `5%/7%`, селлеры WB/Ozon/ЯМ и ЕАЭС |
| [`decisions/07-payroll-hr-zup-and-ndfl.md`](./decisions/07-payroll-hr-zup-and-ndfl.md) | `ADR-047 .. ADR-051` | Бесшовный переключатель `M1 HR Lite <-> configs/payroll` (`0 ALTER TABLE`), вытеснение, ПП № 540, 5-ступенчатый НДФЛ + РК/СН `2006`, взносы МСП № 4125-р, `6-НДФЛ/РСВ/ЕФС-1` и ФССП |
| [`decisions/08-skd2-ux-and-1c-migration.md`](./decisions/08-skd2-ux-and-1c-migration.md) | `ADR-052 .. ADR-057` | СКД 2.0 (`SemanticQuery` + PG 19 `ROLLUP/CUBE`), `AxDataGrid` (`two_dimensional_scrollables` / `@tanstack/react-table`), Кокпит Владельца vs Пульт Главбуха, миграция из 1С (`AiFina_Extractor.epf` + 3-Gate ОСВ) и `FlexCRM` Web Component |
| [`decisions/09-studio-sdk-agentools-and-ai.md`](./decisions/09-studio-sdk-agentools-and-ai.md) | `ADR-058 .. ADR-065` | Конструктор Управляемых форм 2.0 (`aifina-studio`), WASM-хуки (`Wasmtime`), Apps 2B, `Stateless MCP` (`rmcp`), `aifina-dev-mcp`, 5 AI-копилотов и Air-Gap AI Pack |
| [`decisions/10-ecosystem-reghub-verification-and-swarm.md`](./decisions/10-ecosystem-reghub-verification-and-swarm.md) | `ADR-066 .. ADR-075` | Швы `FinBridge` (`Billium`), `FlexCRM`, `configs/construction` ПБУ 2/2008, `AiResto`, `Agelto`, маркетплейс `RegHub` (4-барьерный Kill-Switch, MoR), PITR-защита, `VOPR 10k`, `aifina-ci` и устав ИИ-роя |

---

### Уровень 2 — Доменные инженерно-методологические спецификации (`plan/domains/01..10-*.md`)

| Домен | Файл спецификации | Ключевое наполнение |
|---|---|---|
| **Домен 01** | [`domains/01-metadata-kernel-and-triple-book-gl.md`](./domains/01-metadata-kernel-and-triple-book-gl.md) | 6 примитивов метаданных, План счетов 94н + забаланс `000.OB`, 3 книги, `SettlementAllocationEngine` (`60/62 + 76.АВ`), 5 дат и `MonthCloseDAG` |
| **Домен 02** | [`domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md`](./domains/02-ru-taxes-2026-fsbu-and-regcloud-atcp.md) | Универсальный `aifina-tax` + `packs/ru`: НДС `22%` / переход 2025–2026 / стр. `5б`, УСН `20М/5%/7%/15%`, налог на прибыль `25%` и ПБУ 18/02, ФСБУ 6/14/26/25/28/4, пакеты `.atcp v2` и ЕНС `68.90` |
| **Домен 03** | [`domains/03-open-banking-treasury-and-cash-forecasting.md`](./domains/03-open-banking-treasury-and-cash-forecasting.md) | OpenAPI топ-6 банков РФ, 4-уровневый дедуп выписок, платёжки 58н (`HumanActorProof`), эквайринг/СБП `57.03`, платёжный календарь, щит `55.ИГК` и квантильный прогноз `P10/P50/P90` |
| **Домен 04** | [`domains/04-primary-docs-edo-ukep-mchd-and-archive.md`](./domains/04-primary-docs-edo-ukep-mchd-and-archive.md) | УПД `5.03` / УКД `5.02` / ЭТРН, Диадок и СБИС, `CryptoProvider` (`КриптоПро`/`cryptoki` `CAdES-X Long` -> `CAdES-A`), 7-шаговый валидатор МЧД `003`, XPIA-safe OCR и архив 402-ФЗ + ст. 93 НК |
| **Домен 05** | [`domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md`](./domains/05-skd2-analytics-dual-persona-ux-and-1c-migration.md) | Куб `SemanticQuery` (PG 19 `ROLLUP/CUBE`), инкрементальные `rpt_rollup*`, стандартные бухотчёты с drill-down, 2D-бюджет `AXF` (Flutter Native & React 19), выгрузка `.epf` из 1С и 3-Gate сверка `000 === 0` |
| **Домен 06** | [`domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md`](./domains/06-multitenancy-whitelabel-firms-and-holding-vgo.md) | `Control Plane` (`11` таблиц `aifina_cp`), `Partner/Holding Affinity`, 4-секундный переезд подов, конвейер бухфирмы на 500 баз, матрица `ICMR` и элиминация 5 классов ВГО (`MGMT_ELIM`) |
| **Домен 07** | [`domains/07-trade-fifo-inventory-and-marketplace-sellers.md`](./domains/07-trade-fifo-inventory-and-marketplace-sellers.md) | Разделение физ. и стоимостного склада (`aifina-stock`), `FIFO/AVCO` (`ZQC-01`), короткие позиции и ТЗР, Честный ЗНАК и гибридный роутер РНПТ, отчёты селлеров WB/Ozon/ЯМ и статистика ФТС ЕАЭС |
| **Домен 08** | [`domains/08-payroll-hr-zup-ndfl-and-insurance.md`](./domains/08-payroll-hr-zup-ndfl-and-insurance.md) | Штатное расписание GiST, матрица вытеснения и ст. 137 ТК РФ, средний заработок ПП № 540, 5 ступеней НДФЛ + РК/СН `2006`, взносы МСП № 4125-р, сводный счёт `70` (`k >= 3`), ФССП и отчётность |
| **Домен 09** | [`domains/09-aifina-studio-dev-sdk-2-and-fluent-query-dsl.md`](./domains/09-aifina-studio-dev-sdk-2-and-fluent-query-dsl.md) | Конструктор Управляемых форм 2.0 (`aifina-studio`), Zero-DDL `cst_record`/`cst_module_link`, песочница WASM (`Wasmtime`) под `SAVEPOINT`, Apps 2B, Headless OEM (`UniFFI`/`Kiota`) и онлайн-промоушен `cst_* -> plg_*` |
| **Домен 10** | [`domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md`](./domains/10-agentools-l3-mcp-ai-copilots-and-ecosystem-seams.md) | Протокол `Stateless MCP 2026-07-28` (`rmcp`), `Prepare -> Edit -> Approve -> Commit`, 5 AI-агентов + `KnowKit R0SubstringGuard` + радар ст. 54.1 НК, Air-Gap AI, швы экосистемы и маркетплейс `RegHub` |

---

### Уровень 3 — Мастер-спецификации по 5 инженерным осям (`plan/specs/S01..S05` + 20 подспецификаций)

| Ось | Корневой индекс оси | Детальные инженерные подспецификации |
|---|---|---|
| **`S01` — Схема БД, паритет СУБД и матрица `FORCE RLS`** | [`specs/S01-database-schema-parity-and-rls-matrix.md`](./specs/S01-database-schema-parity-and-rls-matrix.md) | [`ddl/00-conventions-types-triggers-and-rls-templates.md`](./specs/ddl/00-conventions-types-triggers-and-rls-templates.md) (`T01..T14`, `fin_entry_seal`) · [`ddl/01-control-plane-and-sdk-baseline-tables.md`](./specs/ddl/01-control-plane-and-sdk-baseline-tables.md) · [`ddl/02-core-org-parties-pii-and-ledger-tables.md`](./specs/ddl/02-core-org-parties-pii-and-ledger-tables.md) · [`ddl/03-tax-fsbu-ens-bank-and-edo-tables.md`](./specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md) · [`ddl/04-studio-ai-seams-and-configurations-tables.md`](./specs/ddl/04-studio-ai-seams-and-configurations-tables.md) |
| **`S02` — Сквозные учётные и межсистемные потоки (`E2E-01..24`)** | [`specs/S02-e2e-accounting-tax-and-ecosystem-flows.md`](./specs/S02-e2e-accounting-tax-and-ecosystem-flows.md) | [`flows/01-posting-red-storno-advance-clearing-and-late-docs.md`](./specs/flows/01-posting-red-storno-advance-clearing-and-late-docs.md) · [`flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md`](./specs/flows/02-vat-22pct-usn-kudir-declarations-and-ens-flows.md) · [`flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md`](./specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md) · [`flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md`](./specs/flows/04-marketplace-sellers-payroll-zup-and-ecosystem-seams.md) |
| **`S03` — Внешние контракты, OpenAPI 3.1, WIT, MCP и `.atcp v2`** | [`specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md`](./specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) | [`contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](./specs/contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) (`123` маршрута, `38` RFC 9457 кодов) · [`contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md`](./specs/contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) · [`contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](./specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) · [`contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md`](./specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md) (`128+6+12` тулов, `6` саг) |
| **`S04` — Доступ, персоны, SoD, конвейер аутсорсера и лицензии** | [`specs/S04-access-personas-sod-and-3plane-licensing.md`](./specs/S04-access-personas-sod-and-3plane-licensing.md) | [`access/01-abilities-roles-and-active-persona-matrix.md`](./specs/access/01-abilities-roles-and-active-persona-matrix.md) (`78` привилегий, `9` `ai_forbidden`) · [`access/02-sod-rules-is-sensitive-and-partner-conveyor.md`](./specs/access/02-sod-rules-is-sensitive-and-partner-conveyor.md) · [`access/03-3plane-licensing-tariffler-slots-and-quotas.md`](./specs/access/03-3plane-licensing-tariffler-slots-and-quotas.md) |
| **`S05` — Формальные аксиомы, `324` Golden-вектора и Anti-Decay CI** | [`specs/S05-formal-invariants-golden-tax-and-upstream-prs.md`](./specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) | [`safety/01-formal-accounting-and-tax-invariants.md`](./specs/safety/01-formal-accounting-and-tax-invariants.md) (`VOPR`, `T01..T14`) · [`safety/02-statutory-golden-vectors-and-xsd-ks-harness.md`](./specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md) (`12` семейств / `324` вектора) · [`safety/03-upstream-packages-pr-blueprint.md`](./specs/safety/03-upstream-packages-pr-blueprint.md) · [`safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md`](./specs/safety/04-anti-decay-ci-17-lints-canary-and-chaos-suite.md) (`L01..L17`, `M01..M14`, `F01..F15`) |

---

### Уровень 4 — Валидированные эталонные схемы, SQL-миграции, Rust Workspace, AXF и Golden-векторы (`plan/examples/`)

- **JSON Schema Draft 2020-12 (`10` файлов + схема манифеста 1С):** [`atcp-v2-manifest.schema.json`](./examples/schemas/atcp-v2-manifest.schema.json) · [`atcp-v2-xsd-mapping.schema.json`](./examples/schemas/atcp-v2-xsd-mapping.schema.json) · [`axioma-ir-v2.schema.json`](./examples/schemas/axioma-ir-v2.schema.json) · [`finbridge-accounting-fact.v1.schema.json`](./examples/schemas/finbridge-accounting-fact.v1.schema.json) · [`axioma-entitlement-envelope.v1.schema.json`](./examples/schemas/axioma-entitlement-envelope.v1.schema.json) · [`mcp-tool-descriptor.v1.schema.json`](./examples/schemas/mcp-tool-descriptor.v1.schema.json) · [`ui-schema-v2.schema.json`](./examples/schemas/ui-schema-v2.schema.json) · [`aifina-dev-mcp-tools.v1.schema.json`](./examples/schemas/aifina-dev-mcp-tools.v1.schema.json) · [`af-app-bridge-sep1865.schema.json`](./examples/schemas/af-app-bridge-sep1865.schema.json) · [`amendment-proposal.v2.schema.json`](./examples/schemas/amendment-proposal.v2.schema.json)
- **Эталонные WIT-контракты WASI 0.2 (`2` файла):** [`aifina-tax.wit`](./examples/wit/aifina-tax.wit) · [`aifina-docs.wit`](./examples/wit/aifina-docs.wit)
- **Эталонные стартовые расчётные и протокольные Golden-векторы (`5` наборов; полный регуляторный корпус из `324` векторов строится и пиннится в `P4.5`):** [`vat-22pct-and-2025-2026-transition.json`](./examples/golden-vectors/vat-22pct-and-2025-2026-transition.json) · [`usn-15pct-3condition-fifo-lattice.json`](./examples/golden-vectors/usn-15pct-3condition-fifo-lattice.json) · [`ndfl-2026-5step-and-sme-insurance.json`](./examples/golden-vectors/ndfl-2026-5step-and-sme-insurance.json) · [`fsbu25-lease-36m-and-account62-reconciliation.json`](./examples/golden-vectors/fsbu25-lease-36m-and-account62-reconciliation.json) · [`rfc8785-jcs-and-source-fact-ref-vectors.json`](./examples/golden-vectors/rfc8785-jcs-and-source-fact-ref-vectors.json)
- **Эталонные SQL-миграции PG 19 + SQLite 3.54+ STRICT (`4` файла):** [`0001_pg19_roles_gucs_and_paired_rls_helpers.sql`](./examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql) · [`0002_ledger_dual_balance_red_storno_and_worm_triggers.sql`](./examples/migrations/0002_ledger_dual_balance_red_storno_and_worm_triggers.sql) · [`0003_bitemporal_gist_open_items_and_pii_vault.sql`](./examples/migrations/0003_bitemporal_gist_open_items_and_pii_vault.sql) · [`0004_drift_sqlite_strict_parity_triggers.sql`](./examples/migrations/0004_drift_sqlite_strict_parity_triggers.sql)
- **Эталонный Rust Workspace (`crates/aifina-rs`):** [`Cargo.workspace.toml`](./examples/rust/Cargo.workspace.toml) · [`aifina_rs_ffi.h`](./examples/rust/aifina_rs_ffi.h) *(исторический C-ABI справочник; в AiFina 2.0 заменён на `aifina-client-bridge` FRB v2 Native и прямые Rust-крейты)*
- **Декларативные макеты `AXF v1` и обработка выгрузки из 1С:** [`owner-cockpit-home.axf.yaml`](./examples/axf/owner-cockpit-home.axf.yaml) · [`chief-accountant-osv-workbench.axf.yaml`](./examples/axf/chief-accountant-osv-workbench.axf.yaml) · [`AiFina_Extractor_Spec_and_BSL_Core.md`](./examples/onec-extractor/AiFina_Extractor_Spec_and_BSL_Core.md) · [`extraction-manifest.v1.schema.json`](./examples/onec-extractor/extraction-manifest.v1.schema.json)

---

### Уровень 5 — 13 фаз и 89 механических карточек автономной разработки (`plan/phases/phase-00..12/`)

| Фаза | Эшелон | Карточки | Индекс фазы | Краткое содержание (синхронизировано с AiFina 2.0) |
|---|---|---:|---|---|
| **Phase 00** | `M1 Core` | `P0.1 .. P0.7` (`7`) | [`phase-00/PHASE.md`](./phases/phase-00-ecosystem-and-sdk-upstream-prs/PHASE.md) | Продуктово-нейтральные апстрим-PR в экосистемные сервисы (`Billium`, `Tariffler`, `Vaulter`, `KnowKit`, `Proxyma`, `AgenTools`) и golden-база |
| **Phase 01** | `M1 Core` | `P1.1 .. P1.7` (`7`) | [`phase-01/PHASE.md`](./phases/phase-01-monorepo-rust-engine-and-ci-chassis/PHASE.md) | `P1.1..P1.4` выполнены; **`P1.5`:** Wave 0 Reuse First + `aifina-core`/`aifina-ports`/`aifina-parser-sandbox`/`aifina-api`/`aifina-server`; **`P1.6`:** `aifina-store-sqlite`, `aifina-launcher`, `aifina-client-bridge` + тонкие каркасы Flutter Native & React 19; **`P1.7`:** `aifina-ci`, `aifina-ctx`, `aifina-gate.sh` |
| **Phase 02** | `M1 Core` | `P2.1 .. P2.7` (`7`) | [`phase-02/PHASE.md`](./phases/phase-02-tenancy-authz-personas-pii-and-whitelabel/PHASE.md) | `aifina-store-pg` (`sqlx 0.9` + `TenantTx` + PG 19 `FORCE RLS` `M01..M14`), `Control Plane` (`aifina_cp`), 4-сек `OnlineOrgMover`, `aifina-authz` (8 персон + SoD), `PII Vault`, `.axlic` и B2B2C `aifina-partners` |
| **Phase 03** | `M1 Core` | `P3.1 .. P3.7` (`7`) | [`phase-03/PHASE.md`](./phases/phase-03-metadata-kernel-and-triple-book-gl/PHASE.md) | `aifina-org`, **`aifina-parties`**, `aifina-studio` (`cst_*`), `aifina-ledger` (6 примитивов, РСБУ 94н + `000.OB`, 3 книги, `fin_entry_seal`, Красное сторно, `60/62 + 76.АВ`, `FxRevaluation`, `MonthCloseDAG`, ПБУ 18/02, `M1 HR Lite`) |
| **Phase 04** | `M1 Core` | `P4.1 .. P4.8` (`8`) | [`phase-04/PHASE.md`](./phases/phase-04-ru-tax-2026-regcloud-atcp-and-ens/PHASE.md) | Универсальный 10-табличный `aifina-tax` (0% странового кода, CEL, `.atcp v2`) + **`packs/ru`** (НДС 22%, УСН 20М/5%/7%/15%, ОСНО 25%, АУСН, ПСН, турналог, ЕНС `68.90`, `324` Golden-вектора, `Law Watch`, ТКС) + **`packs/ae`** Golden Parity Gate (`P4.5`) |
| **Phase 05** | `M1 Core` | `P5.1 .. P5.6` (`6`) | [`phase-05/PHASE.md`](./phases/phase-05-open-banking-treasury-and-cash-forecast/PHASE.md) | `aifina-treasury`: OpenAPI топ-6 банков через `Proxyma`, 4-уровневый дедуп выписок, платёжки 58н (`HumanActorProof`, 0 авто-списаний), эквайринг `57.03`, щит `55.ИГК` и прогноз `P10/P50/P90` |
| **Phase 06** | `M1 Core` | `P6.1 .. P6.8` (`8`) | [`phase-06/PHASE.md`](./phases/phase-06-primary-docs-edo-ukep-ocr-and-fsbu-assets/PHASE.md) | `aifina-docs`, `aifina-assets` (ФСБУ 4/6/14/25/26/28) и `packs/ru/connector`: УПД `5.03`/УКД `5.02`, Диадок/СБИС, `CryptoProvider` (`КриптоПро`/`cryptoki`) + МЧД `003` (`<= 250 LOC`), `libxml2` vs `uppsala`, XPIA-safe OCR, архив 402-ФЗ `Vaulter` |
| **Phase 07** | `M1 Core` | `P7.1 .. P7.8` (`8`) | [`phase-07/PHASE.md`](./phases/phase-07-skd2-dual-ux-studio-and-1c-migration/PHASE.md) | `aifina-analytics` (СКД 2.0 на PG 19 `ROLLUP/CUBE`, 0 `DuckDB`), `aifina-studio` (Управляемые формы 2.0) + оба тонких UI-рендерера (`apps/aifina-client` Flutter Native `two_dimensional_scrollables` и `apps/aifina-web` React 19 `@tanstack/react-table` + `@tanstack/react-virtual`) + `aifina-migration` (`.afmig` + `mig_3gate_recon`) |
| **Phase 08** | **`M1 Core Gate`** | `P8.1 .. P8.7` (`7`) | [`phase-08/PHASE.md`](./phases/phase-08-agentools-mcp-ai-copilots-and-airgap/PHASE.md) | `Stateless MCP 2026-07-28` (`rmcp >= 3.12.1`), 2-TX `Prepare-Commit`, `aifina-cli`, `aifina-dev-mcp` (12 тулов), `AgentBench`, 5 AI-агентов, `KnowKit R0` + ст. 54.1 НК, Air-Gap AI и **рубеж `P8.7` Double Review** |
| **Phase 09** | `M2 Seams` | `P9.1 .. P9.6` (`6`) | [`phase-09/PHASE.md`](./phases/phase-09-ecosystem-seams-billium-flexcrm-airesto/PHASE.md) | `aifina-bridges`: `FinBridge` (`Billium` `Δ_62 === 0`), `FlexCRM` (`apps/aifina-web` React Web Component `<aifina-deal-invoices>` + SPA, `Attendance`), `AiResto` (ТТК, льгота `3 млрд ₽`) и `Agelto` (`55.ИГК`) |
| **Phase 10** | `M3 Trade` | `P10.1 .. P10.6` (`6`) | [`phase-10/PHASE.md`](./phases/phase-10-conf-trade-fifo-and-marketplace-sellers/PHASE.md) | **`aifina-stock`** (Core Level 3: `FIFO/AVCO` `ZQC-01`, короткие позиции, ТЗР) + `configs/trade` (Честный ЗНАК `00005` vs `FBS`, РНПТ) и `configs/marketplaces` (WB/Ozon/ЯМ, СПП/баллы, ЕАЭС) |
| **Phase 11** | `M3 ZUP` | `P11.1 .. P11.6` (`6`) | [`phase-11/PHASE.md`](./phases/phase-11-conf-payroll-hr-zup-and-statutory/PHASE.md) | Полный ЗУП `configs/payroll` (`0 ALTER TABLE` свитч): ШР GiST и `hr_efs1_outbox`, матрица вытеснения и ст. 137 ТК, ПП № 540 + СЭДО СФР + резерв `96.01`, 5-ступ. НДФЛ + МСП `15%`, ФССП и XSD/КС `6-НДФЛ/РСВ/ПСВ/ЕФС-1` |
| **Phase 12** | **`M4 GA Gate`** | `P12.1 .. P12.6` (`6`) | [`phase-12/PHASE.md`](./phases/phase-12-construction-holding-vgo-reghub-and-release-gate/PHASE.md) | `configs/construction` ПБУ 2/2008 (`46.02`, КС-2/3, М-15), `configs/holding` (5 классов ВГО `MGMT_ELIM`), онлайн `Promote to Module plg_*`, `RegHub`, Headless OEM (`UniFFI`/`Kiota`), `VOPR 10k` + `F01..F15` и **финал `P12.6` Double Review** |

---

### Уровень 6 — Исторические аудиты кодовой базы (`plan/artifacts/`)

- **Аудиты живой экосистемы и архивных итераций (`plan/artifacts/`):**
  - [`artifacts/01-early-docs-and-legacy-plan-audit.md`](./artifacts/01-early-docs-and-legacy-plan-audit.md) — ранние концепции, боли 1С v2.1 и архивный план июля 2026
  - [`artifacts/02-master-plan-v3-and-erp-research-audit.md`](./artifacts/02-master-plan-v3-and-erp-research-audit.md) — `00_MASTER_PLAN_V3` и 32 файла исследований `Research/ERP/`
  - [`artifacts/03-erp-impl-and-finance-boundary-audit.md`](./artifacts/03-erp-impl-and-finance-boundary-audit.md) — `Research/ERP-IMPL/` и октябрьские контракты `Research/Финансы/`
  - [`artifacts/04-live-ecosystem-and-erp-sdk-code-audit.md`](./artifacts/04-live-ecosystem-and-erp-sdk-code-audit.md) — исторический аудит архивного прототипа `erp-sdk`, `agentools`, `billium`, `flexcrm`, `airesto`
  - [`artifacts/05-github-packages-rust-and-code-signatures-audit.md`](./artifacts/05-github-packages-rust-and-code-signatures-audit.md) — сквозной аудит `33` репозиториев организации `axiomasoft/*` и Rust-крейтов `agenthub`
- **Примечание об архивных исследованиях и аудитах бумажного плана:** 100% технических решений, DDL, WIT-контрактов, пинов библиотек и закрытых замечаний из исходных исследовательских отчётов и раундов ревью полностью перенесены в [`00-ARCHITECTURE-OVERRIDE.md`](./00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/01..08`](./specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [`DECISIONS.md`](./DECISIONS.md) и [`AUDIT-CLOSURE-LEDGER.md`](./AUDIT-CLOSURE-LEDGER.md); единственным источником истины по проверкам является живой CI репозитория (`tools/bin/aifina-gate.sh` + `crates/aifina-ci`).
