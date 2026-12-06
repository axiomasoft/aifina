# S03 — Мастер-спецификация межсистемных контрактов, REST OpenAPI 3.1 (`aifina-api`), Wire-швов, `.atcp` v2, Управляемых форм 2.0 и Каталога MCP `2026-07-28`

> **Статус:** `Wave 3 Canonical Specification — Axis 3 (S03 — Synchronized with AiFina 2.0 Rust Core)` (`0` коллизий маршрутов, имён MCP-инструментов, схем конвертов и кодов ошибок).
> **Нормативная архитектура 2.0:** [`00-ARCHITECTURE-OVERRIDE.md`](../00-ARCHITECTURE-OVERRIDE.md) · [`Rust ERP SDK & Pins v2/01`](./v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`Universal Tax Engine v2/02`](./v2/02-universal-tax-engine-and-packs.md) · [`Studio 2.0 & 3-Level SDK v2/03`](./v2/03-studio-managed-forms-and-3level-sdk.md).
> **Базовые архитектурные реестры:** [`DECISIONS.md`](../DECISIONS.md) (`ADR-001..ADR-075`), [`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md), [`Кластер 04`](../decisions/04-tax-fsbu-regcloud-and-ens.md), [`Кластер 05`](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [`Кластер 09`](../decisions/09-studio-sdk-agentools-and-ai.md), [`Кластер 10`](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Смежные оси спецификаций:** [`S01 — Схема БД, Паритет SQLite/PG 19 и RLS`](./S01-database-schema-parity-and-rls-matrix.md) · [`S02 — Сквозные потоки учёта, налогов и швов`](./S02-e2e-accounting-tax-and-ecosystem-flows.md) · [`S04 — Доступ, Персоны, SoD и 3 плоскости лицензий`](./S04-access-personas-sod-and-3plane-licensing.md) · [`S05 — Формальные инварианты, Golden Tax и Upstream PRs`](./S05-formal-invariants-golden-tax-and-upstream-prs.md).

---

## 1. Навигационная карта модулей оси `S03` (`contracts/01..04`)

Ось `S03` задаёт побайтово детерминированные внешние и внутренние границы платформы `AiFina 2.0` во всех трёх контурах поставки (`Cloud SaaS`, `Local Server On-Prem`, `Standalone Desktop & Mobile`). Детальные схемы, сигнатуры и таблицы сгруппированы в 4 ортогональных документах:

| Модуль спецификации | Зона ответственности и ключевые артефакты | Покрываемые `ADR` |
|---|---|---|
| [`contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](./contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) | Единый Rust HTTP/WS/MCP хост `crates/aifina-api` + `crates/aifina-server` (`Axum 0.8 + utoipa 6 + rmcp >= 3.12.1` без `chrono`), 9-барьерный Tower-конвейер (`IdempotencyReplayProbe` до `KillSwitch/LicenseGate`), полный реестр `123` маршрутов OpenAPI 3.1 (`contracts/openapi/aifina-v1.openapi.json`), строковый барьер `Money {"currency":"RUB","minor":"1250050"}` и RFC 8785 JCS (440 тест-векторов, `serde_jcs 0.1` запрещён), идемпотентность `sha256(JCS({b,m,o,p,q,r}))` + `lease_token` CAS + `streaming_artifact`, `40` кодов RFC 9457 (+ `hint`), WS `/ws/v1/intents`, Rust `GracefulShutdown` и мост `crates/aifina-client-bridge` (`flutter_rust_bridge >= 2.13.0` Native Desktop/Mobile ONLY) + `crates/aifina-parser-sandbox` | `ADR-001..005`, `ADR-007`, `ADR-010`, `ADR-012` |
| [`contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md`](./contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) | `crates/aifina-bridges`: `FinBridge` (`billium.accounting.fact.v1` со строгим UTC `'Z'` на `occurredAt`, 10 типов фактов, `spec_revision` и `economicContentSha256` 3-way replay check, `finbridge_acc62_recon` по `origin = 'finbridge'`), `ext_identity_alias` при слиянии карточек, `FlexCRM` (`crm_policy_epoch` / `aifina_policy_epoch`, кластерный `jti` `60s`, `<aifina-deal-invoices>` как **React 19 Web Component** из `apps/aifina-web`, `0%` Flutter Web, PHP↔Rust саги, У.Е. `ADVANCE_LOCK`, `attendance`), `КС-2/КС-3` + `М-15`, `AiResto` (`refunds[]`, ФФД `1215/1216`, `<= 3 млрд ₽` за прошлый год) и `Agelto` (`55.ИГК` детектор выписки) | `ADR-057`, `ADR-066..069` |
| [`contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) | Ацикличный архив `.atcp` v2 (`0 tuf/` внутри, внешний `.atcp-bundle` 4 ролей TUF Ed25519, Google CEL `condition_cel` + КС, мультифайловый `mapping.json` `files[]` и `KsRuleAst`), **Управляемые формы 2.0 (`aifina-studio`)** + `AxiomaIR v2.0` (`cst_record` + `cst_module_link`, `plg_<short>_<uid8> <= 63B`), версионированные WIT-контракты `contracts/wit/aifina-{tax,docs}.wit` (`Wasmtime >= 49.0.3 / 51.x`, WASI 0.2 sync, batch prefetch), `CryptoProvider` + `libxml2 <= 200 LOC` в `aifina-parser-sandbox` и 10 чистых Rust-портов `crates/aifina-ports` | `ADR-006`, `ADR-029..035`, `ADR-038`, `ADR-040`, `ADR-058..061` |
| [`contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md`](./contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md) | Протокол Stateless Streamable HTTP MCP `2026-07-28` на **`rmcp >= 3.12.1`** (без `chrono`, `server/discover`, анти-спуфинг `-32020`, токенный `forbiddenContextArgName`, `annotations <-> _meta` `allOf`, `x-provenance`, `Two-Session Taint Airlock`, порядок замков `TX2` + `Proposal v2`), каталог **128** бизнес-тулов + **6** федеративных + биективный `plg_<vendor>__<module>__<action>` + **`aifina-dev-mcp` (`12` тулов)** + **`crates/aifina-cli`** + **`AiFina AgentBench`** + **6** саг `ScenarioRunner` | `ADR-008`, `ADR-059`, `ADR-062..065`, `ADR-067` |

---

## 2. Топология контрактного периметра AiFina 2.0

```mermaid
flowchart TB
    subgraph ExtClients["Два тонких UI-рендерера (0% бизнес-логики) и Экосистема Axioma"]
        FL["apps/aifina-client: Thin Flutter Native Desktop & Mobile ONLY (FRB v2 Native / HTTPS+WS)"]
        WEB["apps/aifina-web: Thin React 19 / TS SPA (Cloud & On-Prem Browser, TanStack/AG Grid)"]
        WC["FlexCRM Слот сделки: React 19 Web Component <aifina-deal-invoices> (0% Flutter Web!)"]
        SEAMS["Billium (FinBridge) / FlexCRM / AiResto / Agelto (flex-wire JCS)"]
        AGENTS["AI-Копилоты, FlexCRM ScenarioRunner и IDE (rmcp MCP 2026-07-28 + aifina-dev-mcp)"]
    end

    subgraph Edge["Единый Rust API-шлюз crates/aifina-api + crates/aifina-server (Axum 0.8 + utoipa 6)"]
        REST["OpenAPI 3.1 (/api/v1/*) + RFC 9457 (+ hint) + Idempotency-Key"]
        WS["WebSocket (/ws/v1/intents, одноразовый тикет 30s)"]
        MCP["POST /mcp/v1 (rmcp >=3.12.1 без chrono: server/discover, -32020 Guard, 128 + 6 тулов)"]
    end

    subgraph Core["Толстое ядро Unified Rust Core (Edition 2024, rustc >=1.99.1, 0% Dart Server)"]
        BUS["CommandBus / SemanticQuery / ToolCoordinator (2-TX Co-Commit -> cmd_receipt)"]
        DOM["9 Core SDK + 5 Platform: org, parties, ledger, tax, stock, assets, treasury, docs, analytics, studio"]
        WASM["aifina-wasm-host (Wasmtime >=49.0.3/51.x): packs/ru.wasm + Level 2A doc hooks"]
        PORTS["crates/aifina-ports (10 чистых Rust-портов, 0 axum/sqlx/rusqlite/tokio)"]
    end

    subgraph InfraAndExt["Тонкие адаптеры <=250 LOC, aifina-parser-sandbox и Внешние Гос/Фин Шлюзы"]
        INF["aifina-parser-sandbox (libxml2, calamine) • aifina-render (Typst, rust_xlsxwriter) • aifina-crypto-gost (CryptoProvider)"]
        GOV["Proxyma + Vaulter -> Диадок / СБИС / Астрал / Контур / ЦПРР ФНС / Топ-6 Банков"]
    end

    FL <-->|"Native FRB v2 (Offline) / HTTPS+WS (Cloud)"| Core
    WEB & WC --> REST & WS
    SEAMS --> REST
    AGENTS --> MCP
    REST & WS & MCP --> BUS
    BUS --> DOM --> WASM & PORTS
    PORTS --> INF & GOV
```

---

## 3. Законы канонизации, идентификаторов и бесколлизионного разбиения пространств имён

Для предотвращения межпроектных коллизий между `Rust 1.99.1+` (`crates/aifina-rs`, `agenthub`), `PHP ^8.6` (`FlexCRM`, `Billium`, `Agelto`) и `TypeScript` (`apps/aifina-web`) / `Dart` (тонкий UI `apps/aifina-client`) действуют 5 жёстких правил:

| Ось контракта | Внутренний контур `AiFina` (`crates/aifina-core`) | Внешний проводной шов (`Wire / REST / MCP / FRB`) | Механизм защиты от коллизий и потери точности |
|---|---|---|---|
| **Канонизация JSON** | `Rfc8785Jcs` (440 тест-векторов RFC 8785; `serde_jcs 0.1` запрещён в `deny.toml`; `CanonicalJsonUtf8V1` только для исторических `facts_hash`) | **`Rfc8785Jcs`** (сортировка 16-битных UTF-16 code units по RFC 8785 §3.2.3) | Общий сьют `440` векторов RFC 8785 + `JCS-V1..V5` (`U+1F600` vs `U+E000`, отказ на одиночных суррогатах) в CI `Rust <-> PHP <-> TS` ([`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md), [`S05`](./S05-formal-invariants-golden-tax-and-upstream-prs.md)) |
| **Числа и деньги** | `Money { minor: i64, currency }` (`i64`), `RationalRate(num, den)` + явный `RoundingMode` (без `Default`), `QtyScaled11` (`i128`, `10^11`), `QtyMicro` (`i64`, `10^6`), `0 f32/f64` | Строго объект **`{"currency":"RUB","minor":"1250050"}`** (десятичная строка без ведущих нулей), `MoneyWire {"amount": "154000.00", "currency": "RUB"}` для `Billium` | Барьер `JcsUnsafeInteger` вне `±(2^53 - 1)`, `0 number` для денег в `apps/aifina-web` (`tsc --strict`), `ES2020 BigInt` в `<aifina-deal-invoices>`, `0` `Int64List` / Flutter Web |
| **Первичные ключи** | **Префиксный ULID** (`ten_`, `org_`, `pty_`, `usr_`, `acc_`, `jrn_`, `doc_`, `tax_`, `stk_`, `ast_`, `pay_`, `cmd_`, `cst_`, `ext_`, `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`, `TEXT COLLATE "C"` в PG 19 / `length BETWEEN 30 AND 31` в SQLite) | `PrefixedUlid` для собственных ресурсов `AiFina`; `UUIDv7` для `FlexCRM`/`Vaulter`/`ir_keys.json`; строковый `BIGINT` для `Billium` | Таблица связей `ext_identity_link` + редиректы слияний `ext_identity_alias` (`UNIQUE (org_id, external_system, entity_kind, external_id)`), полный запрет битового кастинга `PrefixedUlid <-> UUIDv7` |
| **Имена MCP-тулов** | `CommandSpec` / `rmcp` tool descriptor в `crates/aifina-api` | 4 непересекающихся пространства: `aifina.<domain>.<action>` (`128`), `aifina.federation.<action>` (`6`), `plg_<vendor>__<module>__<action>` (плагины), `aifina_*` в **`aifina-dev-mcp` (`12`)** | Биекция `aifina_<domain>_<action>` и `__` для плагинов (`<= 64` симв.), индивидуальный `schemaPin` и `catalogMerkleRoot` |
| **Коды ошибок** | `ProblemDetails` в `crates/aifina-core` | `aifina.<domain>.<reason>` (HTTP RFC 9457 + обязательный **`hint`**), `billium.<cat>.<code>` (`FinBridge`), `-32020..-32029` (JSON-RPC MCP) | Строгая дизъюнктность префиксов `urn:aifina:problem:*` vs `urn:billium:*` и выделенный диапазон транспортных кодов MCP |

---

## 4. Сводный бесколлизионный реестр всех поверхностей контрактов

### 4.1 Сводка групп маршрутов HTTP / WS / MCP (`crates/aifina-api`)

Полные спецификации маршрутов приведены в [`contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](./contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) (§2):

| Префикс маршрута | Кол-во маршрутов | Аутентификация | Владелец домена / Назначение |
|---|---|---|---|
| `/healthz`, `/readyz`, `/api/v1/openapi.json` | `3` | Public / Bearer | Пробы готовности `KernelReadiness` (`30s` TUF Slot B self-test) и схема OpenAPI 3.1 (`utoipa 6`) |
| `/mcp/v1` (`POST`; `GET/DELETE -> 405`) | `3` | OAuth 2.1 / Sibling JWS | Stateless Streamable HTTP MCP `2026-07-28` (`rmcp >= 3.12.1` без `chrono`: `server/discover`, `tools/*`, `resources/*`) |
| `/ws/v1/intents` | `1` | One-Time Ticket (`30s`) | Живые интенты присутствия, очереди инбокса, прогресса ИИ и сброса `policy_epoch` |
| `/api/v1/org/*` | `11` | OAuth 2.1 Bearer | Профиль организации (`aifina-org`), учётная политика, `.axlic`, контрагенты SCD2 (`aifina-parties`), 152-ФЗ `PII Vault` |
| `/api/v1/personas/*`, `/api/v1/authz/*` | `8` | OAuth 2.1 Bearer | Переключение единственной Активной Персоны (`\|active_persona\| = 1`), `ws-ticket`, клон ролей, `SoD` и `4-глаза` (`aifina-authz`, [`S04`](./S04-access-personas-sod-and-3plane-licensing.md)) |
| `/api/v1/ledger/*` | `12` | OAuth 2.1 Bearer | План счетов 94н, проводки `RSBU/MGMT/MGMT_ELIM`, красное сторно, `60/62`, `MonthCloseDAG`, ВГО (`aifina-ledger`) |
| `/api/v1/docs/*` | `8` | OAuth 2.1 Bearer | Первичка `doc_primary_*` (`N(26.11)`), печать `Typst 0.15.1` `PDF/A-2u/3u`, OCR-инбокс, архив 402-ФЗ (`aifina-docs`) |
| `/api/v1/edo/*` | `7` | OAuth 2.1 Bearer | Конверты Диадок / СБИС / ГИС ЭПД, двухфазная ГОСТ УКЭП `CryptoProvider`, МЧД `003` ЦПРР (`packs/ru/connector`) |
| `/api/v1/bank/*`, `/api/v1/webhooks/bank/*` | `10` | OAuth 2.1 Bearer / `PxmWebhookVerifier` | Коннекторы Топ-6 банков РФ, вебхуки ГОСТ JWS, `StatementDedup`, платёжки Приказа № 58н, эквайринг `57.03`, СБП (`aifina-treasury`) |
| `/api/v1/treasury/*` | `6` | OAuth 2.1 Bearer | Платёжный календарь, заявки ДС, лимиты ЦФО БДДС, прогноз кассовых разрывов `P10/P50/P90` (`aifina-treasury`) |
| `/api/v1/tax/*` | `13` | OAuth 2.1 Bearer | Универсальный `aifina-tax` + `packs/ru`: НДС `22%`/стр. `5б`, КУДиР УСН `20М`, XML деклараций, БФО ФСБУ 4 (`5.11`), ТКС, ЕНС `68.90` |
| `/api/v1/assets/*`, `/api/v1/leases/*` | `6` | OAuth 2.1 Bearer | ОС/НМА (ФСБУ 6/26/14) и аренда/лизинг ППА/ОА (ФСБУ 25/2018 без `float`) (`aifina-assets`) |
| `/api/v1/reports/*` | `6` | OAuth 2.1 Bearer | Кокпит Владельца `<= 10 с`, СКД 2.0 `SemanticQuery` (PG 19 `ROLLUP/CUBE`), drill-down, `rust_xlsxwriter >= 0.105`, `What-If` (`aifina-analytics`) |
| `/api/v1/studio/*` | `6` | OAuth 2.1 Bearer | Конструктор `aifina-studio` (Управляемые формы 2.0), `AxiomaIR v2.0`, `cst_record` + `cst_module_link`, `OverlaySandbox`, `Promote cst_* -> plg_*` |
| `/api/v1/migration/*` | `5` | OAuth 2.1 Bearer | Импорт из 1С (`.afmig` / `EnterpriseData` в `aifina-parser-sandbox`), ввод остатков `000`, `mig_3gate_recon.rs`, `ModeMigration` (`aifina-migration`) |
| `/api/v1/partner/*` | `4` | OAuth 2.1 Bearer | Радар бухфирмы на 500 клиентов, `< 1 с` отзыв `staff_epoch`, 1-клик `Handover`, `oklch` тема (`aifina-partners`) |
| `/api/v1/seams/*` | `14` | `X-Axioma-Wire-Signature` / `X-Flex-Sibling-Token` | Межсистемные швы и саги `aifina-bridges` с `Billium`, `FlexCRM`, `configs/construction`, `AiResto` и `Agelto` |

### 4.2 Реестр межсистемных схем конвертов (`flex-wire` & Контентные пакеты)

Детальные JSON-схемы приведены в [`contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md`](./contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) и [`contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md):

| Идентификатор схемы (`schema`) | Источник -> Приёмник | Ключ идемпотентности | Целевая таблица / обработчик в `AiFina` |
|---|---|---|---|
| `billium.accounting.fact.v1` | `Billium` -> `AiFina` | `sourceFactRef` + `economicContentSha256` | `finbridge_inbox_fact` (`== -> noopAlreadyApplied`) / `finbridge_quarantine` (`!= -> PAYLOAD_CONFLICT_SAME_FACT_REF`) |
| `aifina.invoice.payment_settled.v1` | `AiFina` -> `FlexCRM` | `eventId` (`PrefixedUlid`) | `commerce.tcom_order_fx_snapshots` (`snapshot_kind = 'ADVANCE_LOCK'` У.Е.) |
| `attendance.payroll_batch.v1` | `FlexCRM` -> `AiFina` | `batchId` (`UUIDv7`) | `IngestAttendanceBatchCommand` (`SUMMARY_GL_POSTINGS` или `RAW_TIMESHEET_T13`) |
| `construction.ks_package.signed.v1` | `FlexCRM` -> `AiFina` | `edoEnvelopeRef` | `configs/construction`: закрытие `46.02`/`76.Н` (ПБУ 2/2008), НДС `22%`, удержания `62.ГУ`/`60.ГУ` |
| `construction.materials.m15_reported.v1` | `FlexCRM` -> `AiFina` | `reportUuid` (`UUIDv7`) | `configs/construction`: забалансовый учёт давальческого сырья `003.01/003.02` и `10.07` |
| `airesto.shift_close.v1` | `AiResto` -> `AiFina` | `shiftUlid` (`PrefixedUlid`) | Выручка `50.02`/`57.03`, сверка эквайринга и счётчик льготы ст. 149 НК РФ `<= 3 млрд ₽` |
| `resto.kitchen_consumption.v1` | `AiResto` -> `AiFina` | `consumptionUlid` | Списание ингредиентов по ТТК партионным ядром `aifina-stock` `FIFO/AVCO` (`Дт 20.01 Кт 10.01`) |
| `resto.inventory_sheet.finalized.v1` | `AiResto` -> `AiFina` | `sheetUlid` (`PrefixedUlid`) | Оприходование излишков и списание недостач кухни через счёт `94` по ФСБУ 28/2023 |
| `agelto.igk_contract.v1` | `Agelto` -> `AiFina` | `contractUuid` + `eventKind` | Спецсчета `55.ИГК` (`is_earmarked_igk`), раздельный учёт `20.01`, строка `8` УПД приёмки ЕИС |
| `axioma.ir.keys.v2` + `UiSchemaV2` | `aifina-studio` <-> `aifina-cli` | `IrUid` (`UUIDv7`) | Двусторонний синк Управляемых форм 2.0 и публикация в `studio_ir_revision` |

### 4.3 Сводка 10 чистых Rust-портов `crates/aifina-ports` (`0` `axum`/`sqlx`/`rusqlite`/`tokio`, `0` `RustComputePort`)

| # | Трейт в `crates/aifina-ports` | Инварианты безопасности и реализации по контурам | Спецификация |
|---|---|---|---|
| 1 | `GostSignerPort` | Поверх `CryptoProvider` (`aifina-crypto-gost`: КриптоПро `libcades`/DSS + `cryptoki >= 0.12.1` + RustCrypto; CI: OpenSSL 3.5 + `gost-provider`); **требует `HumanActorProof`** | [`contracts/03` §3.3](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) |
| 2 | `TaxSubmissionPort` | `packs/ru/connector`: `AstralPlatformAdapter`, `KonturExternAdapter`, `StandaloneXmlPdf417Adapter`; **`submit_signed_container` требует `HumanActorProof`**, `0` авто-подписи | [`contracts/03` §3.2](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) |
| 3 | `EdoProviderPort` | `packs/ru/connector`: `DiadocAdapter` (V8), `SabyAdapter` (4-кортеж), `EpdAdapter`, `OfflinePackageEdoAdapter`; **`send_signed_upd` требует `HumanActorProof`** | [`contracts/03` §3.1](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) |
| 4 | `BankConnectorPort` | Топ-6 банков РФ + `CbrOpenApiFapiAdapter` \| Офлайн `1CClientBankExchange 1.03` + `ISO 20022`; **`push_payment_order_draft` требует `HumanActorProof`, 0 auto-debit методов!** | [`contracts/03` §3.4](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) |
| 5 | `FileCustodyPort` | `VaulterHttpAdapter` (`HTTP 423`) \| `OnPremCasCustodyAdapter` \| `LocalVaultCasAdapter` (`aifina-store-sqlite`); guarded `delete_blob` -> `423 Locked` | [`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md), [`v2/01` §5](./v2/01-rust-erp-sdk-structure-naming-and-pins.md) |
| 6 | `DocumentRenderPort` | `aifina-render`: `Typst 0.15.1` (`PDF/A-2u/3u` + `lopdf` XMP + `veraPDF`) + `rust_xlsxwriter >= 0.105` (барьер `10^15-1`, экранирование формул) + QR/PDF417 | [`contracts/01` §6](./contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) |
| 7 | `TabularParserPort` | `aifina-xml-xsd`: `calamine >= 0.39` + `.afmig` строго внутри `aifina-parser-sandbox` (`bwrap` / `sandbox-exec` / Win `JobObject`); XSD через `libxml2 <= 200 LOC` + shadow `uppsala` | [`contracts/01` §6](./contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) |
| 8 | `OcrPort` | `KnowKitMcpAdapter` \| `LocalKnowKit` \| `AirGapNoOcr`; строго `UntrustedData` + `SpotlightingEncoder`, `0` прямого проведения | [`Кластер 05`](../decisions/05-edo-ukep-archive-and-bank-treasury.md) |
| 9 | `EntitlementPort` | `TarifflerCloudAdapter` \| Офлайн `.axlic` (`aifina-licensing`): 5 состояний (`ACTIVE`, `GRACE_FULL`, `LEGACY_STATUTORY_COMPLETION`, `EXPIRED_READ_EXPORT_ONLY`, `READ_ONLY_DETERMINISTIC`) | [`S04`](./S04-access-personas-sod-and-3plane-licensing.md) |
| 10 | `EgressPort` | `ProxymaEgressAdapter` (ГОСТ mTLS + GCRA + `DraftOnlyPayloadGuard`) \| `PinnedDirectEgressAdapter` \| `OfflineBlocked`; SSRF/allowlist + `CircuitBreaker` | [`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md) |

### 4.4 Сводка каталога MCP `2026-07-28` (`146` тулов, `4` ресурса, `6` саг)

Полный поимённый реестр всех инструментов приведён в [`contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md`](./contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md):

| Подкаталог | Диапазон № | Кол-во | Пространство имён (`Mcp-Name`) | Политика безопасности и раскрытия |
|---|---|---|---|---|
| Главная книга и ВГО | `001..016` | `16` | `aifina.gl.*` | `Tier 0..3`, проверка `ΣДт == ΣКт`, красное сторно без `DELETE` |
| Банк и Казначейство | `017..032` | `16` | `aifina.bank.*` | Тулы `029..032` помечены `ai_forbidden = true` (`Money Execution Ban`) |
| Первичка, ЮЗЭДО и Архив | `033..048` | `16` | `aifina.edo.*` | Защита `isTainted` при OCR, онлайн МЧД `003`, `Vaulter HTTP 423` |
| Налоги РФ 2026+ и ЕНС | `049..064` | `16` | `aifina.tax.*` | Ставки строго из `.atcp` v2 (`aifina-tax` + `packs/ru`), тул `060` (`submit_tks_signed`) — `ai_forbidden = true` |
| ОС, НМА и Лизинг ФСБУ | `065..080` | `16` | `aifina.fa.*` | Темпоральные ревизии ФСБУ 6/14/25, дисконтирование без `float` |
| Склад, ЧЗ/РНПТ и Селлеры | `081..096` | `16` | `aifina.inv.*` | Инвариант `ZQC-01` (`aifina-stock`), отчёты WB/Ozon/ЯМ (`BLAKE3`), давальческое `М-15` |
| Зарплата, Кадры и НДФЛ | `097..112` | `16` | `aifina.payroll.*` | Порог k-анонимности `k >= 3`, `PiiScrubber`, `is_sensitive` на обе ноги ГК |
| СКД 2.0, Закрытие и Studio | `113..128` | `16` | `aifina.skd_close.*` | Включает 4 постоянных якоря `113..116`; тул `122` (`seal_bfo_period`) — `ai_forbidden` |
| Федерация с `FlexCRM` | `F01..F06` | `6` | `aifina.federation.*` | Закреплён в `pinnedMcpTools()`; `0` прямых мутаций ГК из CRM-бота |
| Локальный IDE-сервер | `D01..D12`, `R01..R04` | **`12` тулов** + `4` ресурса | **`aifina-dev-mcp`** (`aifina mcp dev`) | Локальный stdio-сервер (`< 20` примитивов, [`v2/03 §5`](./v2/03-studio-managed-forms-and-3level-sdk.md)) + `AiFina AgentBench` |
| Компенсируемые саги | `S01..S06` | `6` саг | `ScenarioRunner` (`spec_rev: v1`) | Ключ `agt_step_<sha256_jcs>`, откат строго через `reverse_entry_red_storno` / `void` |

### 4.5 Таблица разведения кодов JSON-RPC MCP `2026-07-28` и HTTP RFC 9457

| Код JSON-RPC (MCP `/mcp/v1`) | Символьное имя в `crates/aifina-api` (`rmcp`) | Соответствующий HTTP / RFC 9457 код в REST `/api/v1/*` | Причина отказа |
|---|---|---|---|
| `-32020` | `HeaderMismatch` | `400 aifina.validation.invalid_payload` | Несовпадение `Mcp-Method` или `Mcp-Name` с JSON-RPC телом |
| `-32022` | `UnsupportedProtocolVersion` | `400 aifina.validation.invalid_payload` | Неизвестное значение заголовка `MCP-Protocol-Version` |
| `-32602` | `ForbiddenContextArgument` | `400 aifina.validation.boundary_arg_forbidden` | Попытка передать `org_id` / `tenant_id` / `actor_id` в аргументах тула |
| `-32001` | `PermissionOrAiForbidden` | `403 aifina.auth.permission_denied` / `ai_execution_forbidden` | Отказ `PDP.can()`, нарушение `SoD` или вызов `ai_forbidden` инструмента |
| `-32004` | `IdempotencyInFlight` | `409 aifina.idempotency.command_in_progress` | Параллельное исполнение того же `idempotencyKey` в `agt_idempotency_records` |
| `-32005` | `ArgumentsFingerprintMismatch` | `422 aifina.idempotency.fingerprint_mismatch` | Повтор `idempotencyKey` с изменившимся JCS `args_fingerprint` |
| `-32008` | `DescriptorDrift` | `409 aifina.conflict.revision_mismatch` | Изменился `DescriptorDigest` (`schemaPin`) между `prepare` и `commit` |
| `-32009` | `RevisionOrPeriodMismatch` | `409 aifina.conflict.revision_mismatch` / `ledger.period_closed` | TOCTOU-конфликт `facts_hash` / `expected_revision` или закрылся период |
| `-32014` | `PayloadBudgetExceeded` | `413 aifina.validation.invalid_payload` | Превышен потолок `256 KiB` (аргументы) или `1 MiB` (результат без Claim-Check) |

---

## 5. Матрица стыковки оси `S03` со смежными спецификациями `S01`, `S02`, `S04`, `S05`

1. **Стыковка с [`S01 (Схема БД и RLS)`](./S01-database-schema-parity-and-rls-matrix.md):** все ключи идемпотентности и межсистемные ссылки из `S03` опираются на физические таблицы `cmd_receipt` (`lease_token`), `ext_identity_link`, `ext_identity_alias`, `agt_events`, `agt_idempotency_records`, `agt_confirmation_tokens`, `finbridge_inbox_fact`, `finbridge_quarantine`, `finbridge_acc62_recon`, `tax_pack_install`, `regc_package` и `regc_tuf_state` под защитой парных политик `RESTRICTIVE + PERMISSIVE` PostgreSQL 19 `FORCE RLS` и 8-GUC пролога `TenantTx`.
2. **Стыковка с [`S02 (Сквозные доменные потоки)`](./S02-e2e-accounting-tax-and-ecosystem-flows.md):** последовательности вызовов REST (`/api/v1/*`), вебхуков швов (`/api/v1/seams/*`), портов `EdoProviderPort` / `TaxSubmissionPort` / `BankConnectorPort` и 6 саг `ScenarioRunner` реализуют пошаговые машины состояний НДС `22%` (строка `5б`), УСН `20 млн ₽`, закрытия месяца `MonthCloseDAG` и сверки ЕНС `68.90 / 68.90.R / 68.90.P`.
3. **Стыковка с [`S04 (Доступ, Персоны и Лицензии)`](./S04-access-personas-sod-and-3plane-licensing.md):** 9-барьерный Tower-конвейер `crates/aifina-api` и `aifina-authz` проверяют единственную активную персону сессии (`|active_persona| = 1`), эпохи `policy_epoch` / `staff_epoch`, 5-фазную этическую деградацию `.axlic` (`ACTIVE -> WARN_EXPIRING -> GRACE_FULL_ACCESS -> LEGACY_STATUTORY_COMPLETION -> EXPIRED_READ_EXPORT_ONLY`, HTTP `402` на новые мутации после `IdempotencyReplayProbe` при полном сохранении `GET` и экспорта `.xlsx`/XML) и барьер `ai_forbidden` + `HumanActorProof`.
4. **Стыковка с [`S05 (Инварианты, Golden Tax и Anti-Decay CI)`](./S05-formal-invariants-golden-tax-and-upstream-prs.md):** контракты `Rfc8785Jcs` (440 тест-векторов), `Stateless MCP 2026-07-28` (`rmcp >= 3.12.1`), Управляемые формы 2.0 (`aifina-studio`), валидатор `aifina-xml-xsd` (`libxml2` в `aifina-parser-sandbox` + shadow `uppsala`) для `324` векторов `Statutory Golden Harness`, Golden Parity Gate `packs/ru + packs/ae` и правила `crates/aifina-ci` проверяются блокирующими CI-гейтами `tools/bin/aifina-gate.sh`.
