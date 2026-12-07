# Spec v2/01 — Эталонный Rust ERP SDK, структура монорепозитория, законы нейминга, карта замены `erp-sdk` и пины библиотек (`Reuse First`)

> **Статус:** Нормативная спецификация AiFina 2.0 (синтез исследований `18..21`, `0_chatgpt` и перекрёстного синтеза `#22..#29` Carbon & Neon).
> **Связь:** Подчиняется [`00-ARCHITECTURE-OVERRIDE.md`](../../00-ARCHITECTURE-OVERRIDE.md) и образует единый нормативный пакет с [`v2/02`](./02-universal-tax-engine-and-packs.md), [`v2/03`](./03-studio-managed-forms-and-3level-sdk.md), [`v2/04`](./04-execution-sequence-and-jit-playbook.md), [`v2/05`](./05-dual-db-sqlite3mc-offline-sync-and-vopr.md), [`v2/06`](./06-ru-crypto-cades-sandbox-and-1c-migration.md), [`v2/07`](./07-wasm-javy-sep1865-bridge-and-flutter-frb.md) и [`v2/08`](./08-managed-forms-protocol-and-axdatagrid.md).
> **Цель:** Исключить любую самовольность исполнителей в структуре каталогов, нейминге крейтов/методов/полей, выборе библиотек, обработке денег/ID и замене 17 Dart-пакетов `../packages/erp-sdk`.

---

## 1. Эталонная структура каталогов монорепозитория (`/home/vostrikov/projects/aifina`)

В таблицах ниже сокращение `crates/aifina-<name>` отсчитывается от Cargo workspace `crates/aifina-rs/`. На HEAD `fca1b7d` в P3.1 добавляются `aifina-parties`, `aifina-studio`, `aifina-ledger`. Публичный keyed Hamilton для `MoneyAllocation` добавляется в P3.4 поверх эталона `crates/aifina-rs/crates/aifina-ports/tests/golden_vectors_parity.rs`.

Любой файл создаётся **строго** по этой карте. Создание произвольных корневых каталогов или дублирование бизнес-логики в `apps/` / `packages/` запрещено CI (`aifina-ci`).

```text
/home/vostrikov/projects/aifina/
├── AGENTS.md                                  # L0-законы для всех ИИ-агентов
├── crates/
│   └── aifina-rs/                             # Единый Cargo Workspace (Edition 2024, resolver="3", rustc >= 1.99.1)
│       ├── Cargo.toml                         # Единые пины версий [workspace.dependencies] + lints
│       ├── Cargo.lock
│       ├── deny.toml                          # cargo-deny: лицензии, CVE, запрет дублей (arrow/quick-xml)
│       └── crates/
│           │
│           │  ── Слой 0: Фундамент ядра (#![forbid(unsafe_code)], 0 I/O, 0 axum/sqlx/rusqlite/tokio) ──
│           ├── aifina-core/                   # PrefixedUlid, Money, RationalRate, RoundingMode, QtyScaled11/Micro,
│           │                                  # BusinessDate, MoneyAllocation, CumulativeTargetPoster, JCS (440 vec),
│           │                                  # Failure -> RFC 9457 (+ hint), TenantCtx, UnitOfWork traits
│           ├── aifina-ports/                  # 10 доменных/инфра-портов, CommandBus, SemanticQuery, HumanActorProof,
│           │                                  # CryptoProvider, XsdValidator, UiSchemaProvider, OutboxPort
│           ├── aifina-authz/                  # 8 ролей, ActivePersona, PDP, Boundary-Free Payload Law, ai_forbidden,
│           │                                  # SpotlightingEncoder, FrozenPlanBounds
│           │
│           │  ── Слой 1: Инфраструктурный рантайм и тонкие адаптеры (<=250 LOC на обёртку) ──
│           ├── aifina-libsqlite3-sys/         # Патч `[package] name = "libsqlite3-sys"`, `version = "0.40.0"` (`links = "sqlite3"`): `sqlite3mc-src =207.1.0` (SQLite 3.54.1, ChaCha20, 0 OpenSSL) + feature `fallback-sqlcipher`
│           ├── aifina-schema-gen/             # Single-Source Rust Schema Compiler -> migrations/{pg,sqlite}/*.sql (DDL 00 T01..T14 + Paired FORCE RLS)
│           ├── aifina-store-pg/               # sqlx 0.9 (0 chrono) + sea-query 1.0.2 + TenantTx (1-RTT 8-GUC + shared org lock) + PG 19 FORCE RLS + Outbox + cmd_receipt
│           ├── aifina-store-sqlite/           # rusqlite =0.43.0 + aifina-libsqlite3-sys (sqlite3mc 2.7.1, SQLite 3.54.1) + OsSecretStorePort + StorageSafetyGate + seal.jcs + CAS
│           ├── aifina-api/                    # Axum 0.8 + axum-range 1.0 + 9-барьерный Tower + utoipa 6 (jiff_0_2) + rmcp =3.12.1 (0 chrono, 0 auth) + WS /ws/v1/intents + JCS wire
│           ├── aifina-server/                 # Единый бинарник Cloud / On-Prem сервера + GracefulShutdown (POSIX + Windows SCM)
│           ├── aifina-launcher/               # Единый бинарник TUF .aup (tough >=0.24.0, 4 роли Ed25519) + Slot A / Slot B автообновления (Win/macOS/Linux/Astra ZPS)
│           ├── aifina-client-bridge/          # flutter_rust_bridge =2.13.0 (Native Desktop & Mobile ONLY — 0 Web WASM, 0 chrono; единственный владелец frb_generated.rs)
│           ├── aifina-oem-uniffi/             # Headless OEM L3 FFI на Mozilla uniffi =0.31.0 (0 uniffi/tokio; Python/Swift/Kotlin/Go/C#/Node.js)
│           ├── aifina-wasm-host/              # Wasmtime =51.0.1 + wasmtime-wasi =51.0.1 (p2 ONLY, AOT .cwasm + memfd seals, Pooling, Fuel+Mem+Epoch, Javy v9.1.0)
│           ├── aifina-parser-sandbox/         # bwrap+seccomp / Seatbelt / Win AppContainer+JobObject изоляция (1 doc = 1 worker) для libxml2, calamine, .afmig
│           ├── aifina-render/                 # Typst 0.15.1 (PDF/A-2u/3u + Ua_1 + comemo::evict(0) + lopdf XMP) + rust_xlsxwriter =0.105.0 (constant_memory, <32MiB)
│           ├── aifina-xml-xsd/                # Обёртка <=200 LOC над libxml2 2.15.4 + 5 CVE-патчей (NONET, 0 DTD, encoding_rs CP1251) + shadow uppsala =0.12.1 + calamine >=0.39
│           ├── aifina-crypto-gost/            # CryptoProvider (libcades_ffi.rs <=200 LOC OnceLock + CryptCP 5.0 / DSS 2.0 CAdES-E-A + cryptoki >=0.12.1 + RustCrypto cms/x509-cert)
│           ├── aifina-chaos/                  # Детерминированный SimClock + FaultInjector (F01..F15, ChaCha8Rng) для VOPR DST
│           ├── aifina-vopr/                   # Однопоточный VOPR 10k симулятор + Swarm Testing + White-Box Shadow Oracle (INV-01..INV-09)
│           ├── aifina-ci/                     # Anti-Decay CI: L01..L17, country-token ban, Reuse First guard, canary (EXIT 11), zero-skip (EXIT 12), pooler_tx_lint, jsonschema, JCS 440
│           ├── aifina-ctx/                    # Прогрессивный Rust AST-слайсер (syn): build, verify-freshness (<1s), locate (<=2560B), slice (<=12288B)
│           ├── aifina-cli/                    # CLI разработчика и ИИ: init, dev, check (<=2s), test, replay, pack, publish, mcp dev (12 тулов)
│           │
│           │  ── Слой 2A: 9 Core SDK модулей (строгий ацикличный DAG, 0% странового кода!) ──
│           ├── aifina-org/                    # Организации, холдинги, филиалы, учётная политика, PII Vault
│           ├── aifina-parties/                # Единый реестр деловых партнёров (SAP BP), договоры, банковские реквизиты, 54.1 радар
│           ├── aifina-ledger/                 # Universal Journal (ACDOCA), мультикнижность, субконто, красное сторно, закрытие периода
│           ├── aifina-tax/                    # Универсальный налоговый движок (10 таблиц, CEL, .atcp, 0 страновых токенов)
│           ├── aifina-stock/                  # Количественный, партионный и серийный учёт (FIFO/AVCO, резервы, остатки)
│           ├── aifina-assets/                 # ОС, НМА, капвложения, инвентаризация, аренда/лизинг (ФСБУ 6/14/25/26)
│           ├── aifina-treasury/               # Банковские счета, выписки, казначейство, заявки на платёж, платёжный календарь, прогноз ДДС
│           ├── aifina-docs/                   # Первичные документы, продажи, закупки, абстрактный документооборот
│           ├── aifina-analytics/              # СКД 2.0, SemanticQuery, PG 19 ROLLUP/CUBE, отчёты, бюджетирование
│           │
│           │  ── Слой 2B: 5 Platform модулей ──
│           ├── aifina-studio/                 # Конструктор Управляемых форм 2.0 (UI Schema Engine, Module Links, cst_*, CEL, WASM hooks)
│           ├── aifina-licensing/              # .axlic 3-plane, квоты, слоты, grace read-only
│           ├── aifina-partners/               # Кабинет бухфирмы-аутсорсера, радар 500 БД, OKLCH White-Label
│           ├── aifina-bridges/                # Экосистемные мосты (Billium FinBridge, FlexCRM, AiResto, Agelto)
│           └── aifina-migration/              # Импорт/сверка из 1С (включая mig_3gate_recon.rs), параллельный запуск
├── packs/                                     # Изолированные страновые пакеты (вне Core SDK!)
│   ├── ru/                                    # РФ: ru.atcp (данные/CEL/Typst), wasm/ (packs/ru.wasm: ЕНС, КУДиР, ст.170, ПБУ 18/02, XML КНД), connector/ (КриптоПро, МЧД 003 <=250 LOC, ТКС, ЭДО)
│   └── ae/                                    # Эталонный второй пакет ОАЭ для Golden Parity Gate чистоты aifina-tax
├── configs/                                   # Отраслевые конфигурации (.afpkg: Studio YAML + WASM hooks + optional UI)
│   ├── trade/
│   ├── marketplaces/
│   ├── payroll/
│   ├── construction/
│   └── holding/
├── apps/                                      # Два ультра-тонких UI-рендерера (0% бизнес-логики, 0% прямых БД!)
│   ├── aifina-client/                         # Thin Flutter Native Desktop (Win/Mac/Linux) & Mobile (iOS/Android) — 0% Flutter Web!
│   └── aifina-web/                            # Thin React 19 / TypeScript SPA (Cloud & On-Prem Browser + FlexCRM Web Component)
├── contracts/
│   ├── openapi/aifina-v1.openapi.json         # Автогенерируется utoipa из aifina-api (канонический JCS + schemaHash)
│   └── wit/                                   # Версионированные WIT-контракты (aifina:core@1.0, aifina:docs@1.0, aifina:tax@1.0)
├── tools/
│   ├── bin/aifina-gate.sh                     # Единый гейт приёмки (fast | full | --print-plan)
│   ├── ci_canary_fixtures/                    # Негативные фикстуры канарейки L01..L17 + country ban + thin UI
│   └── statutory_harness/                     # Замороженные golden-векторы (D6-2 read-only lock)
└── architecture/generated/ast-facts.json      # Побайтово детерминированный JCS индекс от aifina-ctx
```

### Жёсткое правило 8-уровневого ацикличного DAG и каскада `Platform ERP SDK → AiFina / AiResto` (проверяется алгоритмом Кана в `aifina-ci`)
Внутри единого Cargo Workspace чётко разделены **два каскадных слоя** (чтобы базовый ERP SDK без единой правки переиспользовался в `AiFina`, `AiResto` и будущих продуктах):
- **Базовый Platform ERP SDK (`0%` бухгалтерии, `0` зависимостей от `ledger`/`tax`/`assets`!):**
  - **Уровень 0:** `aifina-core` (0 внутренних зависимостей)
  - **Уровень 1:** `aifina-ports` → (`aifina-core`); `aifina-authz` → (`aifina-core`, `aifina-ports`)
  - **Уровень 2:** `aifina-org`, `aifina-parties`, **`aifina-studio`** (ядро Конструктора **Управляемых форм 2.0**, `FormSchema`, `FormSession`, `UiSchemaV2`, `CatalogGuard`, `cst_record`/`cst_module_link`, Google CEL `cel =0.16.1`, `OverlaySandbox`, `PublishGatekeeper` с подключаемыми SPI `DomainCalculator` и `PublishGateValidator` — **0% бухгалтерии!**) → (`aifina-core`, `aifina-ports`, `aifina-authz`)
  - **Уровень 3 (общие платформенные):** `aifina-stock` (склад/партии/FIFO — нужен и `AiFina`, и `AiResto` ТТК!) → (`org`, `parties`)
  - **Платформенные сервисы, верификация и UI:** `aifina-libsqlite3-sys`, `aifina-schema-gen`, `aifina-store-pg`, `aifina-store-sqlite`, `aifina-api`, `aifina-wasm-host`, `aifina-parser-sandbox`, `aifina-render`, `aifina-xml-xsd`, `aifina-launcher`, `aifina-client-bridge`, `aifina-oem-uniffi`, `aifina-licensing`, `aifina-partners`, `aifina-analytics` (ядро `SemanticQuery`), `aifina-chaos`, `aifina-vopr`, `aifina-ci`, `aifina-ctx`, `aifina-cli` + оба тонких UI-рендерера (`apps/aifina-client` Thin Flutter Native, `apps/aifina-web` Thin React 19).
- **Продуктовый слой `AiFina` (чисто бухгалтерия, налоги и финансы поверх базового ERP SDK):**
  - **Уровень 3 (продуктовые):** `aifina-ledger` → (`org`, `parties`, `studio` [регистрирует `GlBalancePublishValidator`]); `aifina-tax` → (`org`, `parties`)
  - **Уровень 4:** `aifina-assets` → (`org`, `parties`, `ledger`, `stock`); `aifina-treasury` → (`org`, `parties`, `ledger`, `tax`)
  - **Уровень 5:** `aifina-docs` → (`org`, `parties`, `ledger`, `tax`, `stock`, `treasury`, `studio`)
  - **Уровень 6:** `aifina-analytics` продуктовые витрины (ОСВ/БФО/ДДС) → (`ledger`, `tax`, `assets`, `treasury`, `docs`)
  - **Уровень 7:** `aifina-bridges`, `aifina-migration`
  - **Уровень 8:** `packs/*`, `configs/*`, `aifina-server` (композиция продукта)

---

## 2. Строгие законы нейминга (0 самовольности)

### 2.1 Имена крейтов, пакетов и файлов
| Сущность | Правило | Примеры (Верно / Запрещено) |
|---|---|---|
| Rust crate | `aifina-<domain>` (`kebab-case`), один домен = одно слово | `aifina-tax`, `aifina-parties` / ~~`aifina-tax-statutory-ru`~~ |
| Rust модули и файлы | `snake_case.rs`; доменные файлы без суффиксов `_impl` или `_manager` | `posting_engine.rs`, `tax_calculator.rs` / ~~`TaxManagerImpl.rs`~~ |
| SQL таблицы | `<domain>_<noun_singular>` (`snake_case`) | `tax_filing_unit`, `fin_journal_entry`, `cst_record` / ~~`TaxFilingUnits`~~ |
| SQL индексы / триггеры | `idx_<table>_<cols>`, `uq_<table>_<cols>`, `trg_<table>_<action>` | `idx_tax_ledger_period`, `trg_tax_ledger_block_locked` |
| Flutter / Dart файлы (`apps/aifina-client`) | `snake_case.dart`, классы `PascalCase`, виджеты с префиксом `Af` | `af_form_renderer.dart`, `AfDataGrid` / ~~`invoice_calculator.dart`~~ |
| React / TS файлы (`apps/aifina-web`) | Компоненты `PascalCase.tsx` (`Af*`), утилиты `camelCase.ts` | `AfFormRenderer.tsx`, `apiClient.ts` |
| REST URL | `/api/v1/<plural-kebab>/<prefixed_id>/<action-kebab>` | `POST /api/v1/journal-entries/jrn_01J.../red-storno` |
| HTTP заголовки | `Idempotency-Key`, `AiFina-Version`, `X-Flex-Sibling-Token`, `X-Axioma-Wire-Signature` | Строго в каноническом регистре |
| JSON поля на проводе | `camelCase` для REST/OpenAPI конверта (`S03.01`), `snake_case` внутри SQL/JCS БД-снэпшотов | REST: `idempotencyReplayed`, `cmdReceiptId`; SQL JSON: `pack_sha256` |
| Коды ошибок RFC 9457 | `aifina.<domain>.<snake_reason>` + `type: "urn:aifina:problem:<domain>:<reason>"` | `aifina.idempotency.fingerprint_mismatch`, `aifina.tax.period_locked` |

### 2.2 Префиксные типизированные идентификаторы (`PrefixedUlid`)
Каждый первичный ключ в системе является 3–4-буквенным префиксом + `_` + 26-символьный монотонный Crockford Base32 ULID (`^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`, `TEXT COLLATE "C"`):

| Префикс | Домен / Сущность | Rust Newtype (`aifina-core`) |
|---|---|---|
| `ten_` | Тенант (Control Plane) | `TenantId` |
| `org_` | Организация / юрлицо / ИП | `OrgId` |
| `pty_` | Деловой партнёр (контрагент / сотрудник / банк) | `PartyId` |
| `usr_` | Пользователь / актор | `ActorId` |
| `acc_` | Счёт плана счетов | `AccountId` |
| `jrn_` | Проводка Главной книги (`fin_journal_entry`) | `JournalEntryId` |
| `doc_` | Первичный документ (`docs_*`) | `DocumentId` |
| `tax_` | Налоговое событие / правило / единица отчётности (`tax_*`) | `TaxId` (`TaxEventId`, `FilingUnitId`, `TaxRuleId`) |
| `stk_` | Номенклатура / склад / партия (`stock_*`) | `StockId` |
| `ast_` | Основное средство / НМА / договор аренды (`assets_*`) | `AssetId` |
| `pay_` | Банковская операция / платёжная заявка (`treasury_*`) | `PaymentId` |
| `cmd_` | Квитанция идемпотентности (`cmd_receipt`) | `CommandReceiptId` |
| `cst_` | Запись конструктора Studio (`cst_record`) | `CustomRecordId` |
| `ext_` | Расширение / плагин / webhook app | `ExtensionId` |

### 2.3 Строгие правила именования методов (Rust / SDK / API)
1. **Запрещены двусмысленные глаголы** (`process`, `handle`, `do_thing`, `manager`, `helper`, `util`).
2. **Единый словарь глаголов across all crates:**
   - **Чтение без побочных эффектов:** `get_<noun>` (1 запись, `Option`/`NotFound`), `list_<nouns>` (курсорная пагинация), `query_<view>` (`SemanticQuery`), `quote` / `evaluate` (чистый расчёт без записи).
   - **Команды записи (только через `CommandBus`):** `create_<noun>`, `commit_<noun>`, `post_<doc>`, `reverse_<noun>` (неизменяемое сторно), `supersede_<noun>` (битемпоральное замещение), `lock_<period>`, `install_<pack>`, `provision_<unit>`.
   - **Внешние юридические/банковские действия (требуют `HumanActorProof`):** `submit_signed_container`, `push_payment_order_draft`, `revoke_mchd`.
   - **Никаких `update_*` или `delete_*` на финансовых, налоговых и темпоральных сущностях!**
3. **Имена параметров обязаны кодировать единицу измерения и формат (Poka-Yoke):**
   - Суммы: `*_minor: i64` (внутренний Rust) или `amount: Money` (`{"minor": "1250050", "currency": "RUB"}`).
   - Даты: `*_date: BusinessDate` (ISO `YYYY-MM-DD`), метки времени: `*_utc_ms: i64`.
   - Количества: `qty_scaled_11: QtyScaled11` (`i128`, первичка), `qty_micro: QtyMicro` (`i64`, склад).
   - Ставки: `rate: RationalRate` (`num: i64, den: i64`, `den > 0`) + обязательный параметр `rounding: RoundingMode` (запрещено `Default` для `RoundingMode`!).

---

## 3. Полная карта переработки 17 Dart-пакетов `../packages/erp-sdk` в Rust

Ни один из 17 пакетов Dart `../packages/erp-sdk` **не подключается** в runtime AiFina 2.0. Ниже — исчерпывающая карта их замены с точным этапом внедрения (без создания новой Фазы 0!):

| # | Старый Dart-пакет (`../packages/erp-sdk/packages/*`) | Целевой Rust-крейт / UI-слой в AiFina 2.0 | Что переносится / переписывается начисто | Карточка создания |
|---|---|---|---|---|
| 1 | `axioma_utils` | `crates/aifina-core` | `PrefixedUlid`, `Money`, `RationalRate`, `RoundingMode`, `BusinessDate`, RFC 8785 JCS (440 векторов), `Failure` → RFC 9457 (+ `hint`) | **`P1.5`** |
| 2 | `axioma_core` | `crates/aifina-core` + `crates/aifina-ports` | `CommandBus`, `SemanticQuery`, `UnitOfWork`, `TenantCtx`, `KernelReadiness`, `KernelShutdown`, `RingBuffer`, `HumanActorProof` | **`P1.5`** |
| 3 | `axioma_router` | `crates/aifina-api` (`Axum 0.8` + `utoipa 6`) | 9-барьерный Tower-конвейер, OpenAPI 3.1, тикетный WS `/ws/v1/intents` | **`P1.5`** |
| 4 | `axioma_mcp` | `crates/aifina-api` (`rmcp = "=3.12.1"` без `chrono` и без `auth`) | Stateless `POST /mcp/v1` (MCP `2026-07-28`), `405` на GET/DELETE | **`P1.5`** |
| 5 | `axioma_data` (SQLite) | `crates/aifina-store-sqlite` | `rusqlite` + `sqlite3mc 2.7.1` (SQLite ≥ 3.54), 3-слотовый keystore, `StorageSafetyGate`, `seal.jcs`, CAS, `.aifina-backup` | **`P1.6`** |
| 6 | `axioma_data` (PG 19 & RLS) | `crates/aifina-store-pg` | `sqlx 0.9` + `TenantTx` (1-RTT 8-GUC + shared org lock), Paired `FORCE RLS`, `cmd_receipt`, `Outbox`, Dual-DB генератор DDL | **`P2.1`–`P2.2`** |
| 7 | `axioma_authz` | `crates/aifina-authz` | 8 ролей, `ActivePersona`, PDP, Adaptive SoD, Sensitive FLS, `Boundary-Free Payload Law`, `ai_forbidden` | **`P2.4`** |
| 8 | `axioma_events` | `crates/aifina-store-pg` + `crates/aifina-store-sqlite` | Transactional Outbox, монотонные события `event_id`, Standard Webhooks dispatcher | **`P2.1` / `P3.1`** |
| 9 | `axioma_finance` | `crates/aifina-core` (`MoneyAllocation`, `CumulativeTargetPoster`) + `crates/aifina-ledger` | Golden-векторы `MoneyAllocation`/`CumulativeTargetPoster` переносятся в **`P1.7`**, Universal Journal + мультикнижность + красное сторно — в **`P3.3`–`P3.7`** | **`P1.7` / `P3.3`** |
| 10 | `axioma_tax` | `crates/aifina-tax` + `packs/ru` | Универсальный 10-табличный движок (0% страновых токенов, CEL, `.atcp`) + `packs/ru.wasm` (см. `v2/02`) | **`P4.1`–`P4.5`** |
| 11 | `axioma_regcontent` | `crates/aifina-tax` (`AtcpLoader`) + `crates/aifina-launcher` (TUF) | Подписанные `.atcp` v2 (SHA-256 + Ed25519), staging/activation без перезаписи истории | **`P1.6` / `P4.1`** |
| 12 | `axioma_receipt` | `crates/aifina-api` (`cmd_receipt`) + `packs/ru` (ККТ 54-ФЗ) | Идемпотентность `cmd_receipt` в `P1.5`; фискальные чеки ККТ в `packs/ru` (`P5.4`/`P6.1`) | **`P1.5` / `P5.4`** |
| 13 | `axioma_fiscal` | `packs/ru/connector` | Асинхронные адаптеры ФНС/ТКС/ОФД/ЦПРР за трейтом `TaxSubmissionPort` | **`P4.7` / `P6.3`** |
| 14 | `axioma_plugins` | `crates/aifina-wasm-host` + `crates/aifina-studio` | Wasmtime WASI 0.2 (WIT, AOT `.cwasm`, Pooling, Fuel+Mem+Epoch), KillSwitch, `RegHub` | **`P1.5` / `P7.6` / `P12.4`** |
| 15 | `axioma_sync` | `crates/aifina-store-sqlite` + `crates/aifina-store-pg` | `LocalAuthorityAnchor` (`seal.jcs`), `Online ModeMigration` 4s cutover, `sync_inbox` | **`P1.6` / `P2.3`** |
| 16 | `axioma_agentools` + `axioma_assistant` | `crates/aifina-authz` + `crates/aifina-api` (`rmcp`) | `SpotlightingEncoder`, `FrozenPlanBounds`, 2-TX `Prepare->Edit->Approve->Commit`, `aifina-dev-mcp` | **`P8.1`–`P8.6`** |
| 17 | `axioma_ui` | `apps/aifina-client` (Flutter) + `apps/aifina-web` (React 19) + `crates/aifina-studio` | Единые renderer-agnostic схемы Управляемых форм 2.0 в Rust + два ультра-тонких рендерера (см. `v2/03`) | **`P1.6` / `P7.3`–`P7.5`** |

---

## 4. Исчерпывающая таблица пинов библиотек и обходов CVE (`Reuse First`)

Любая библиотека вне этой таблицы (или объёмом самописного infra-кода `> 250 LOC`) требует отдельного ADR.

### 4.1 Обязательные Rust-зависимости (`crates/aifina-rs/Cargo.toml`)
| Домен | Крейт / Провайдер | Зафиксированный пин | Обязательные features / конфиг | Закрываемые CVE и жёсткие правила |
|---|---|---|---|---|
| **Runtime, HTTP & Time** | `tokio`, `axum`, `axum-range`, `tower`, `tower-http`, `jiff` | `tokio >= 1.43`, `axum >= 0.8.9`, `axum-range = "1.0.0"`, `tower 0.5`, `tower-http 0.6`, **`jiff = "0.2"`** | `axum = ["multipart", "ws", "macros"]`; **`chrono` ЗАПРЕЩЁН во всём workspace** | 9-барьерный Tower-конвейер (`S03.01 §1.1`); `jiff 0.2` закрывает **RUSTSEC-2026-0543** (`chrono`) |
| **OpenAPI 3.1** | `utoipa`, `utoipa-axum`, `utoipa-scalar` | `utoipa = "6.0"`, `utoipa-axum >= 0.3.0` | `utoipa`: `features = ["axum_extras", "jiff_0_2"]`; `MoneyDto.minor` строго `type: "string"` без `format` | 0 ручного OpenAPI; `Kiota >= 1.36.1` не искажает `i64` в `float64` |
| **MCP `2026-07-28`** | `rmcp` | **`"=3.12.1"`** | `default-features = false`, `features = ["base64", "macros", "server", "transport-streamable-http-server", "transport-io"]` | **КРИТИЧНО:** отключить `chrono` и **`auth`** (тянет `oauth2 5 -> chrono`, **RUSTSEC-2026-0543**); Progressive Discovery (`<= 12` мета-тулов) |
| **PostgreSQL 19 & Dynamic SQL** | `sqlx`, `sea-query` | `sqlx = "0.9"`, **`sea-query = "1.0.2"`** | `sqlx`: `default-features = false`, `features = ["runtime-tokio", "postgres", "tls-rustls"]` (**0 `chrono`!**) | `TenantTx` (1-RTT 8-GUC + shared org lock); `before_acquire` закрывает #4423; Odyssey `maintain_params = no`; `SeaORM` запрещён |
| **SQLite + Шифрование** | `rusqlite` + `crates/aifina-libsqlite3-sys` (`[package] name = "libsqlite3-sys"`, `sqlite3mc-src`) | `rusqlite = "=0.43.0"`, `libsqlite3-sys = "=0.40.0"` (patch), **`sqlite3mc-src = "=207.1.0"`** (`fallback-sqlcipher`: `sqlcipher-src = "=421.0.0"`) | SQLite `3.54.1` + `sqlite3mc 2.7.1` (ChaCha20, 0 OpenSSL), ключ строго через `sqlite3_key_v2` (не `pragma_update("key")` — #1923/#1924!), `BEGIN IMMEDIATE` | Закрывает **RUSTSEC-2026-0459 / CVE-2026-119375** и **RUSTSEC-2026-0502**; `sqlcipher-src` включается только по объективному триггеру (`v2/05 §1.1`) |
| **OS Keyring (`OsSecretStorePort`)** | `windows-sys`, `apple-native-keyring-store`, `security-framework`, `oo7`, `linux-keyutils-keyring-store`, `android-native-keyring-store`, `ndk-context`, `jni` | `windows-sys 0.59`, `apple-native-keyring-store 1.0.3`, `security-framework 3.7.0`, `oo7 0.7.0`, `linux-keyutils-keyring-store 1.0.0`, `android-native-keyring-store 1.0.0`, `ndk-context =0.1.1`, `jni =0.21.1` | Target-gated по 5 ОС (`oo7`: `default-features = false`, `["tokio", "native_crypto"]`); Windows DPAPI без `windows-native-keyring-store` (`regex`) | Единая матрица `SLOT_1_OS_VAULT` (`v2/05 §2.1`); `0` `local_auth` bool |
| **WASM Песочница & Javy** | `wasmtime`, `wasmtime-wasi`, `javy` | **`wasmtime = "=51.0.1"`**, **`wasmtime-wasi = "=51.0.1"`**, `javy = "9.1.0"` | `wasmtime`: `default-features = false`, `features = ["std", "runtime", "cranelift", "component-model", "pooling-allocator", "parallel-compilation"]`; `wasmtime-wasi`: `features = ["p2"]` **ONLY** | Закрывает **CVE-2026-115893** (CVSS 9.9 в 49.x!), **CVE-2026-140420**, **RUSTSEC-2026-0638/0639/0646** (в 51.0.0!), **CVE-2026-27204**; запрет `p0`/`p1`/`p3`/`async`/`http`/`rquickjs` |
| **XSD 1.0 + XML** | `libxml2 2.15.4` (+5 патчей), `quick-xml`, `encoding_rs`, `uppsala` (CI shadow) | `quick-xml >= 0.41.0`, `encoding_rs 0.8`, **`uppsala = "=0.12.1"`** | `libxml2` в `aifina-parser-sandbox` (`--with-minimum --with-schemas`, без `--without-ftp`, `NONET`, 0 `NOENT`/`DTD`); 14-строчный `transcode_cp1251_xml` | Закрывает **RUSTSEC-2026-0194**, **CVE-2026-137067/137072/137073/137075/137082** (`v2/06 §3`) |
| **PDF/A-2u / 3u** | `typst`, `typst-pdf`, `comemo`, `lopdf` | `typst = "=0.15.1"`, `typst-pdf = "=0.15.1"`, `comemo = "0.4"`, `lopdf >= 0.35` | `PdfStandard::A_2u`/`A_3u` + `Ua_1`; сегментация томов `1 500` строк + `comemo::evict(0)`; ~100 LOC XMP через `lopdf` | 0 `WeasyPrint`, 0 `printpdf`; стабильный расход RAM (`v2/05 §5.2`) |
| **XLSX (Запись / Чтение)** | `rust_xlsxwriter`, `calamine` | **`rust_xlsxwriter = "=0.105.0"`**, **`calamine >= 0.39.0`** | `rust_xlsxwriter`: `default-features = false`, `features = ["constant_memory", "zmij"]` (**0 `chrono`**); disk `TMPDIR` (проверка `statfs != tmpfs`), барьер `10^15-1`, формульный escape | Закрывает **RUSTSEC-2026-0628** (`calamine < 0.39.0`); `< 32 MiB` RAM на 200k+ строк (`v2/05 §5.2`) |
| **Крипто 63-ФЗ & PKI** | `cryptoki` + КриптоПро (`libcades` `<=200 LOC` / DSS 2.0 / `CryptCP 5.0`) + RustCrypto (`cms`, `x509-cert`, `der`, `streebog`, `sha1`, `sha2`, `ed25519-dalek`, `chacha20poly1305`, `argon2`, `blake3`, `zeroize`) | `cryptoki >= 0.12.1`, `streebog >= 0.11`, `der >= 0.8.3`, `x509-cert >= 0.3.1`, `cms >= 0.2.3` | `OnceLock<CadesSymbols>` (CPCSP-15604), detached `CAdES-E-A`, ФСБ-гейт (блок CSP 4.0 и ViPNet 4.4.8 с 28.12.2026); CI — OpenSSL 3.5 + `gost-provider v3.0.5` | Закрывает **RUSTSEC-2026-0286** (`cryptoki`), **RUSTSEC-2026-0387** (`v2/06 §1`) |
| **RFC 8785 JCS, Patch, YAML & Schema** | `serde_json_canonicalizer`, `jsonschema`, `json-patch`, `serde-saphyr`, `oneyaml` | **`serde_json_canonicalizer = "=0.4.1"`**, `jsonschema >= 0.28`, **`json-patch = "5.0.0"`**, `serde-saphyr`, `oneyaml = "1.2.0"` | 440 тест-векторов RFC 8785; YAML 1.2 DoS-бюджеты (`serde-saphyr`); сохранение комментариев (`oneyaml`) | **Запрещены** `serde_jcs 0.1`, `serde_yaml`, `serde_yml` |
| **Zero-Float CEL (Studio + Tax)** | `cel` | **`cel = "=0.16.1"`** (`default-features = false`) | Единый крейт для `aifina-studio` и `aifina-tax`: 3-слойный Zero-Float гейт + `VariableResolver` + `with_max_iterations(1_024)` + `DualDeterministicGuard` | Заменяет устаревший `cel-interpreter 0.10.0` (`v2/02 §4`, `v2/08 §2`) |
| **Мост Desktop/Mobile & TUF** | `flutter_rust_bridge`, `tough`, `arc-swap` | **`flutter_rust_bridge = "=2.13.0"`**, **`tough >= 0.24.0`**, `arc-swap = "1.7"` | FRB: `default-features = false`, `features = ["rust-async", "thread-pool", "backtrace", "log"]` (**0 `chrono`!**), `panic = "unwind"`, `#[frb(serialize)]` для DTO и сырой `Vec<u8>` (CST+DCO) для PDF/сканов | `tough >= 0.24.0` закрывает **CVE-2025-2885..2888** и **CVE-2026-6966..6968** (`v2/07 §3, §5`) |
| **Headless OEM & VOPR** | `uniffi`, `rand_chacha` | **`uniffi = "=0.31.0"`**, `rand_chacha = "0.9"` | `uniffi` строго **БЕЗ `uniffi/tokio`** (свой multi-thread `tokio::runtime::Runtime`, 30 s TTL watchdog); `ChaCha8Rng` с 3 потоками в `aifina-vopr` | Закрывает deadlock `async-compat` в `uniffi/tokio` (`v2/03 §4`, `v2/05 §6`) |
| **Запрещённые крейты (`deny.toml`)** | `serde_jcs 0.1`, `chrono`, `duckdb` (M1), `gost3410`, `sea-orm`, `rquickjs`, `serde_yaml`, `cel-interpreter`, GPL/AGPL | Запрещено в `deny.toml` | Только `MIT`, `Apache-2.0`, `BSD-2/3-Clause`, `ISC`, `Apache-2.0 WITH LLVM-exception` | `0` CVE-цепочек `chrono`, `0` раскола `arrow`, `0` лицензионных рисков |

### 4.2 Обязательные зависимости UI (`apps/aifina-client` и `apps/aifina-web`) и HTTP OEM SDK
- **`apps/aifina-client` (Thin Flutter Native Desktop & Mobile ONLY — Flutter 3.50 / Dart 3.14, min 3.47 / 3.13):**
  - Dart Pub Workspace (`packages/aifina_contracts`, `packages/aifina_ui`, `packages/aifina_bridge`, `apps/aifina_client`) + `flutter_rust_bridge_hooks` (`native_toolchain_rust >= 1.1.1`) с обходом Issue #3296 через `hooks.user_defines.aifina_bridge.prebuilt_lib_dir`.
  - Виртуальная таблица `AxDataGrid`: **`two_dimensional_scrollables: ^0.5.7`** (`TableView.builder`, 3-оконный LRU-кэш 80 строк поверх `RustOpaque<GridSession>`; **`trina_grid` запрещён**).
  - WebView-слот (`AfWebViewSlot`, 5% экранов): единый **`telosnex_inappwebview: ^1.0.5`** (Windows `CoreWebView2`, macOS/iOS `WKWebView` nonPersistent, Linux bundled WPE WebKit 2.54.3+ или fail-closed при блокировке `bwrap` PARSEC, Android `WebViewAssetLoader`; `webview_cef` запрещён).
  - Просмотр PDF/A, печать, окна, сканирование: `pdfrx: ^3.2.0`, `printing: ^5.15.0`, `share_plus: ^12.0.2`, `window_manager: ^0.7.2` (бан `destroy()`), `cunning_document_scanner: ^1.4.0`. На Windows: явный Skia opt-out в `windows/runner/main.cpp` до выхода Vulkan-композитора (`< 400 ms` старт).
  - **Запрещено:** `sqlite3`, `drift`, `postgres`, `serverpod`, `build_runner`, `local_auth` bool для `HumanActorProof`, `dart:js`, `dart:html`, `package:js`, Flutter Web.
- **`apps/aifina-web` (Thin React 19 / TS Cloud & On-Prem Web):**
  - React 19, TypeScript (`strict: true`, `noUncheckedIndexedAccess: true`), Vite, **`@tanstack/react-table: ^9.3.1` + `@tanstack/react-virtual: ^3.14.31`** (100% MIT; `ag-grid-enterprise` и `ag-grid-community` запрещены!).
  - Клиентский SDK: **`openapi-generator = 7.28.0`** (`typescript-fetch`, Apache-2.0) для TypeScript; **Microsoft `Kiota >= 1.36.1`** (MIT, закрывает CVE-2026-105796 / 59863 / 59866 / 59867) для C#, Go, Java, Python (`Speakeasy` запрещён из-за AGPL-3.0).
  - **Запрещено:** `any`, `number` для денег (строго `MoneyDto { minor: string; currency: string }`), бизнес-логика в браузере.

---

## 5. Канонические Rust-контракты Слоя 0 (`aifina-core` и `aifina-ports`)

Исполнитель `P1.5` реализует ровно эти публичные сигнатуры (без переименования полей и без ослабления типов):

```rust
// crates/aifina-core/src/money.rs  (#![forbid(unsafe_code)])
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Money {
    pub minor: i64,               // ISO 4217 minor units; GL invariant: |minor| <= 999_999_999_999_999
    pub currency: CurrencyCode,   // 3-char uppercase ISO 4217 (e.g. RUB, KZT, AED, USD, EUR)
}
// Wire JSON (RFC 8785 JCS): {"currency":"RUB","minor":"1250050"} — ALWAYS decimal string!

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RationalRate {
    pub num: i64,
    pub den: i64,                 // Constructor enforces den > 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundingMode {           // NO Default impl! Every tax/finance rule specifies it explicitly.
    HalfUp,                       // Half away from zero (standard RU statutory / Nalog)
    HalfEven,                     // Banker's rounding (IFRS / select jurisdictions)
    Floor,
    Ceil,
    WholeUnitHalfUp,              // Full ruble rounding for RU tax returns (НК РФ п.6 ст.52)
}

// crates/aifina-ports/src/cqrs.rs  (0 axum / sqlx / rusqlite / tokio!)
pub trait CommandBus: Send + Sync {
    fn dispatch(&self, ctx: &TenantCtx, cmd: CommandEnvelope)
        -> BoxFuture<'_, Result<CommandReceipt, ProblemDetails>>;
}

pub trait SemanticQuery: Send + Sync {
    fn execute(&self, ctx: &TenantCtx, query: QueryRequest)
        -> BoxFuture<'_, Result<QueryPage, ProblemDetails>>;
}

// crates/aifina-ports/src/crypto.rs
pub trait CryptoProvider: Send + Sync {
    fn sign_detached(&self, req: SignRequest, proof: &HumanActorProof) -> Result<CmsSignature, ProblemDetails>;
    fn verify_detached(&self, payload: &[u8], sig: &CmsSignature) -> Result<VerificationReport, ProblemDetails>;
    fn enhance_cades(&self, sig: &CmsSignature, target: CadesLevel) -> Result<CmsSignature, ProblemDetails>;
    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails>; // RustCrypto cms + x509-cert
}

// crates/aifina-ports/src/xsd.rs
pub trait XsdValidator: Send + Sync {
    fn validate(&self, xml_bytes: &[u8], schema_id: &str) -> Result<XsdValidationReport, ProblemDetails>;
}
```

### Полный список 10 портов в `crates/aifina-ports` (перенос из `packages/aifina_ports`, без `RustComputePort`)
1. `GostSignerPort` (абстрагирован поверх `CryptoProvider`, требует `HumanActorProof`)
2. `TaxSubmissionPort` (`submit_signed_container` требует `HumanActorProof`, 0 авто-подписи)
3. `EdoProviderPort` (`send_signed_upd` требует `HumanActorProof`)
4. `BankConnectorPort` (`push_payment_order_draft` требует `HumanActorProof`, **0 auto-debit методов!**)
5. `FileCustodyPort` (`put_immutable_blob`, `get_blob_stream`, `apply_retention_hold`, `verify_custody_integrity`, guarded `delete_blob` -> `423 Locked`)
6. `DocumentRenderPort` (Typst PDF/A-2u/3u + `rust_xlsxwriter` XLSX + QR/PDF417)
7. `TabularParserPort` (`calamine >= 0.39` + `.afmig` строго через `aifina-parser-sandbox`)
8. `OcrPort` (`UntrustedData` + `SpotlightingEncoder`, без прямого проведения)
9. `EntitlementPort` (`.axlic` 5 состояний: `ACTIVE`, `GRACE_FULL`, `LEGACY_STATUTORY_COMPLETION`, `EXPIRED_READ_EXPORT_ONLY`, `READ_ONLY_DETERMINISTIC`)
10. `EgressPort` (контролируемый исходящий HTTP с SSRF/allowlist и `CircuitBreaker`)
