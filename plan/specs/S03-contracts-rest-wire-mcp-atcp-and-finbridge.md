# S03 — Мастер-спецификация межсистемных контрактов, REST OpenAPI 3.1, Wire-швов, `.atcp` v2, `AxiomaIR v2.0` и Каталога MCP `2026-07-28`

> **Статус:** `Wave 3 Canonical Specification — Axis 3 (S03)` (`0` коллизий маршрутов, имён MCP-инструментов, схем конвертов и кодов ошибок).
> **Базовые архитектурные реестры:** [`DECISIONS.md`](../DECISIONS.md) (`ADR-001..ADR-075`), [`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md), [`Кластер 04`](../decisions/04-tax-fsbu-regcloud-and-ens.md), [`Кластер 05`](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [`Кластер 09`](../decisions/09-studio-sdk-agentools-and-ai.md), [`Кластер 10`](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Смежные оси спецификаций:** [`S01 — Схема БД, Паритет SQLite/PG 19 и RLS`](./S01-database-schema-parity-and-rls-matrix.md) · [`S02 — Сквозные потоки учёта, налогов и швов`](./S02-e2e-accounting-tax-and-ecosystem-flows.md) · [`S04 — Доступ, Персоны, SoD и 3 плоскости лицензий`](./S04-access-personas-sod-and-3plane-licensing.md) · [`S05 — Формальные инварианты, Golden Tax и Upstream PRs`](./S05-formal-invariants-golden-tax-and-upstream-prs.md).

---

## 1. Навигационная карта модулей оси `S03` (`contracts/01..04`)

Ось `S03` задаёт побайтово детерминированные внешние и внутренние границы платформы `AiFina 2.0` во всех трёх контурах поставки (`Cloud SaaS`, `Local Server On-Prem`, `Standalone Desktop`). Детальные схемы, сигнатуры и таблицы сгруппированы в 4 ортогональных документах:

| Модуль спецификации | Зона ответственности и ключевые артефакты | Покрываемые `ADR` |
|---|---|---|
| [`contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](./contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) | Сервер `Relic ^2.0.1` (`dart build cli`), 9-шаговый конвейер (`IdempotencyReplayProbe` до `KillSwitch/LicenseGate`), полный реестр `123` маршрутов OpenAPI 3.1, строковый барьер `int64` поверх I-JSON `±(2^53-1)`, идемпотентность `sha256(JCS({b,m,o,p,q,r}))` + `lease_token` CAS + `streaming_artifact`, `40` кодов RFC 9457 (`402` vs `403`) и `9` методов `RustComputePort` (`15` C11-символов `FFI` с `panic = "unwind" -> 255`, `wasmtime` на 3 ОС, `bwrap` на Linux) | `ADR-001..005`, `ADR-007`, `ADR-010`, `ADR-012` |
| [`contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md`](./contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) | `FinBridge` (`billium.accounting.fact.v1` со строгим UTC `'Z'` на `occurredAt`, 10 типов фактов, `spec_revision` и `economicContentSha256` 3-way replay check, `finbridge_acc62_recon` по `origin = 'finbridge'`), `ext_identity_alias` при слиянии карточек, `FlexCRM` (`crm_policy_epoch` / `aifina_policy_epoch`, кластерный `jti` `60s`, подписанный outbox сделок, У.Е. `ADVANCE_LOCK`, `attendance`), `КС-2/КС-3` + `М-15`, `AiResto` (`refunds[]`, ФФД `1215/1216`, `<= 3 млрд ₽` за прошлый год) и `Agelto` (`55.ИГК` детектор выписки) | `ADR-057`, `ADR-066..069` |
| [`contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) | Ацикличный архив `.atcp` v2 (`0 tuf/` внутри, внешний `.atcp-bundle` 4 ролей TUF Ed25519, мультифайловый `mapping.json` `files[]` и расширенный `KsRuleAst` с `for_each_row`/`for_each_group`/`peer_cell`/`period_shift`/`period_map` и нормализацией копеек), `AxiomaIR v2.0` (`dual_write_promoting`, неизменный `kind`, `plg_<short>_<uid8> <= 63B`, `publishGates.attestation`, `timeoutOutcome: INFRA_RETRYABLE`) и 4 внешних доменных порта (МЧД `revoked_effective_at`, `IN_PENDING_CPRR_RETRY`, ст. 93 `10 р.д.` vs ст. 93.1 `5 р.д.`) | `ADR-006`, `ADR-029..035`, `ADR-038`, `ADR-040`, `ADR-058..061` |
| [`contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md`](./contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md) | Протокол Stateless Streamable HTTP MCP `2026-07-28` (`server/discover`, анти-спуфинг `-32020`, токенный `forbiddenContextArgName`, `annotations <-> _meta` `allOf`, `x-provenance`, `Two-Session Taint Airlock`, порядок замков `TX2` + `Proposal v2`), каталог **128** бизнес-тулов + **6** федеративных + биективный `plg_<vendor>__<module>__<action>` + **6** саг `ScenarioRunner` (`compensable \| pivot \| retriable`) | `ADR-008`, `ADR-059`, `ADR-062..065`, `ADR-067` |

---

## 2. Топология контрактного периметра AiFina 2.0

```mermaid
flowchart TB
    subgraph ExtClients["Внешние клиенты, Виджеты и Экосистема Axioma"]
        UI["Flutter 3.47.3 (Desktop / Mobile / Web dart2wasm skwasm)"]
        WC["FlexCRM Слот сделки: Custom Element aifina-deal-invoices (BigInt)"]
        SEAMS["Billium (FinBridge) / FlexCRM / AiResto / Agelto (flex-wire JCS)"]
        AGENTS["AI-Копилоты, FlexCRM ScenarioRunner и IDE (MCP 2026-07-28)"]
    end

    subgraph Edge["Контрактный шлюз apps/aifina-server (Relic ^2.0.1)"]
        REST["OpenAPI 3.1 (/api/v1/*) + RFC 9457 + Idempotency-Key"]
        WS["WebSocket (/ws/v1/intents, одноразовый тикет 30s)"]
        MCP["POST /mcp/v1 (server/discover, -32020 Guard, 128 + 6 тулов)"]
    end

    subgraph Core["Детерминированное ядро Dart ^3.13.0 (erp-sdk + axioma_agentools L3)"]
        BUS["CommandBusImpl + AxiomaToolCoordinator (2-TX Co-Commit -> cmd_receipt)"]
        REG["axioma_regcontent (.atcp v2 + KsRuleAst) + contracts/axioma_ir v2.0"]
        PORTS["packages/aifina_ports: 6 инфраструктурных + 4 внешних доменных порта"]
    end

    subgraph ComputeAndExt["Вычислительный полюс Rust и Внешние Гос/Фин Шлюзы"]
        RUST["RustComputePort: crates/aifina-ffi (Isolate) | crates/aifina-sidecar (Axum 0.8 + bwrap)"]
        GOV["Proxyma + Vaulter -> Диадок / СБИС / Астрал / Контур / ЦПРР ФНС / Топ-6 Банков"]
    end

    UI & WC --> REST & WS
    SEAMS --> REST
    AGENTS --> MCP
    REST & WS & MCP --> BUS
    BUS --> REG & PORTS
    PORTS --> RUST & GOV
```

---

## 3. Законы канонизации, идентификаторов и бесколлизионного разбиения пространств имён

Для предотвращения межпроектных коллизий между `Dart ^3.13.0` (`erp-sdk`), `PHP ^8.6` (`FlexCRM`, `Billium`, `Agelto`) и `Rust 1.99.1` (`crates/aifina-rs`, `agenthub`) действуют 5 жёстких правил:

| Ось контракта | Внутренний контур `AiFina` | Внешний проводной шов (`Wire / REST / MCP`) | Механизм защиты от коллизий и потери точности |
|---|---|---|---|
| **Канонизация JSON** | `CanonicalJsonUtf8V1` (сортировка UTF-8 только для исторических `tax_calculation.facts_hash` и `DecisionTrace`) | **`Rfc8785Jcs`** (сортировка 16-битных UTF-16 code units по RFC 8785 §3.2.3) | Общий сьют векторов `JCS-V1..V5` (`U+1F600` vs `U+E000`, отказ на одиночных суррогатах) в CI `Dart <-> PHP <-> Rust` ([`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md), [`S05`](./S05-formal-invariants-golden-tax-and-upstream-prs.md)) |
| **Числа и деньги** | `Money(int amountMinor, String currency)` (`int64`), `qty_scaled_11` (`10^11`), `rate_nano` (`10^9`), `0 double` | Десятичные строки `"15400000"` для всех `int64` и `MoneyWire {"amount": "154000.00", "currency": "RUB"}` для `Billium` | Барьер `JcsUnsafeIntegerException` вне `±(2^53 - 1)`, `ES2020 BigInt` в JS и запрет `dart2js` (`AxiomaNoDoubleMoney`) |
| **Первичные ключи** | 26-символьный Crockford Base32 `ULID` (`TEXT COLLATE "C"` в PG 19 / `TEXT` в SQLite, [`S01`](./S01-database-schema-parity-and-rls-matrix.md)) | `ULID` для собственных ресурсов `AiFina`; `UUIDv7` для `FlexCRM`/`Vaulter`/`ir_keys.json`; строковый `BIGINT` для `Billium` | Таблица связей `ext_identity_link` + редиректы слияний `ext_identity_alias` (`UNIQUE (org_id, external_system, entity_kind, external_id)`), полный запрет битового кастинга `ULID <-> UUIDv7` |
| **Имена MCP-тулов** | `CommandSpec<P, R>` в `CommandRegistry` | 4 непересекающихся пространства: `aifina.<domain>.<action>` (`128`), `aifina.federation.<action>` (`6`), `plg_<vendor>__<module>__<action>` (плагины), `<verb>_<noun>` в `axioma_dev_mcp` (`10`) | Биекция в `agentools` `spec/v1` `aifina_<domain>_<action>` и `__` для плагинов (`<= 64` симв.), индивидуальный `schemaPin` и `catalogMerkleRoot` |
| **Коды ошибок** | Sealed-иерархия `Failure` в `axioma_contracts` | `aifina.<domain>.<reason>` (HTTP RFC 9457), `billium.<cat>.<code>` (`FinBridge`), `-32020..-32029` (JSON-RPC MCP) | Строгая дизъюнктность префиксов `urn:aifina:problem:*` vs `urn:billium:*` и выделенный диапазон транспортных кодов MCP |

---

## 4. Сводный бесколлизионный реестр всех поверхностей контрактов

### 4.1 Сводка групп маршрутов HTTP / WS / MCP (`apps/aifina-server`)

Полные спецификации маршрутов приведены в [`contracts/01-rest-openapi-v1-and-relic-wire-envelope.md`](./contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) (§2):

| Префикс маршрута | Кол-во маршрутов | Аутентификация | Владелец домена / Назначение |
|---|---|---|---|
| `/healthz`, `/readyz`, `/api/v1/openapi.json` | `3` | Public / Bearer | Пробы готовности `KernelReadiness` (`30s` TUF Slot B self-test) и схема OpenAPI 3.1 |
| `/mcp/v1` (`POST`; `GET/DELETE -> 405`) | `3` | OAuth 2.1 / Sibling JWS | Stateless Streamable HTTP MCP `2026-07-28` (`server/discover`, `tools/*`, `resources/*`) |
| `/ws/v1/intents` | `1` | One-Time Ticket (`30s`) | Живые интенты присутствия, очереди инбокса, прогресса ИИ и сброса `policy_epoch` |
| `/api/v1/org/*` | `11` | OAuth 2.1 Bearer | Профиль организации, учётная политика, `.axlic`, контрагенты SCD2, 152-ФЗ `PII Vault` |
| `/api/v1/personas/*`, `/api/v1/authz/*` | `8` | OAuth 2.1 Bearer | Переключение единственной Активной Персоны (`\|active_persona\| = 1`), `ws-ticket`, клон ролей, `SoD` и `4-глаза` ([`S04`](./S04-access-personas-sod-and-3plane-licensing.md)) |
| `/api/v1/ledger/*` | `12` | OAuth 2.1 Bearer | План счетов 94н, проводки `RSBU/MGMT/MGMT_ELIM`, красное сторно, `60/62`, `MonthCloseDAG`, ВГО |
| `/api/v1/docs/*` | `8` | OAuth 2.1 Bearer | Первичка `doc_primary_*` (`N(26.11)`), печать `Typst` `PDF/A-2u/3u`, OCR-инбокс, архив 402-ФЗ |
| `/api/v1/edo/*` | `7` | OAuth 2.1 Bearer | Конверты Диадок / СБИС / ГИС ЭПД, двухфазная ГОСТ УКЭП `CAdES-X Long`, МЧД `003` ЦПРР |
| `/api/v1/bank/*`, `/api/v1/webhooks/bank/*` | `10` | OAuth 2.1 Bearer / `PxmWebhookVerifier` | Коннекторы Топ-6 банков РФ, вебхуки ГОСТ JWS, `StatementDedup`, платёжки Приказа № 58н, эквайринг `57.03`, СБП |
| `/api/v1/treasury/*` | `6` | OAuth 2.1 Bearer | Платёжный календарь, заявки ДС, лимиты ЦФО БДДС, прогноз кассовых разрывов `P10/P50/P90` |
| `/api/v1/tax/*` | `13` | OAuth 2.1 Bearer | Налоговый календарь, НДС `22%`/стр. `5б`, КУДиР УСН `20М`, XML деклараций, БФО ФСБУ 4 (`5.11`), ТКС, ЕНС `68.90` |
| `/api/v1/assets/*`, `/api/v1/leases/*` | `6` | OAuth 2.1 Bearer | ОС/НМА (ФСБУ 6/26/14 `TemporalRepository.supersede`) и аренда/лизинг ППА/ОА (ФСБУ 25/2018 без `float`) |
| `/api/v1/reports/*` | `6` | OAuth 2.1 Bearer | Кокпит Владельца `<= 10 с`, СКД 2.0 `SemanticQuery`, drill-down, стриминг `ZIP64 .xlsx`, `What-If` |
| `/api/v1/studio/*` | `6` | OAuth 2.1 Bearer | Конструктор `AiFina Studio`, `AxiomaIR v2.0`, `OverlaySandbox`, 3-фазный `Promote cst_* -> plg_*` |
| `/api/v1/migration/*` | `5` | OAuth 2.1 Bearer | Импорт из 1С (`.afmig` / `EnterpriseData`), ввод остатков счёта `000`, 3-Gate сверка, `ModeMigration` |
| `/api/v1/partner/*` | `4` | OAuth 2.1 Bearer | Радар бухфирмы на 500 клиентов, `< 1 с` отзыв `staff_epoch`, 1-клик `Handover`, `oklch` тема |
| `/api/v1/seams/*` | `14` | `X-Axioma-Wire-Signature` / `X-Flex-Sibling-Token` | Межсистемные швы и саги с `Billium`, `FlexCRM`, `vert_construction`, `AiResto` и `Agelto` |

### 4.2 Реестр межсистемных схем конвертов (`flex-wire` & Контентные пакеты)

Детальные JSON-схемы приведены в [`contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md`](./contracts/02-ecosystem-seams-finbridge-flexcrm-airesto-agelto.md) и [`contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md`](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md):

| Идентификатор схемы (`schema`) | Источник -> Приёмник | Ключ идемпотентности | Целевая таблица / обработчик в `AiFina` |
|---|---|---|---|
| `billium.accounting.fact.v1` | `Billium` -> `AiFina` | `sourceFactRef` + `economicContentSha256` | `finbridge_inbox_fact` (`== -> noopAlreadyApplied`) / `finbridge_quarantine` (`!= -> PAYLOAD_CONFLICT_SAME_FACT_REF`) |
| `aifina.invoice.payment_settled.v1` | `AiFina` -> `FlexCRM` | `eventId` (`ULID`) | `commerce.tcom_order_fx_snapshots` (`snapshot_kind = 'ADVANCE_LOCK'` У.Е.) |
| `attendance.payroll_batch.v1` | `FlexCRM` -> `AiFina` | `batchId` (`UUIDv7`) | `IngestAttendanceBatchCommand` (`SUMMARY_GL_POSTINGS` или `RAW_TIMESHEET_T13`) |
| `construction.ks_package.signed.v1` | `FlexCRM` -> `AiFina` | `edoEnvelopeRef` | `conf-construction`: закрытие `46.02`/`76.Н` (ПБУ 2/2008), НДС `22%`, удержания `62.ГУ`/`60.ГУ` |
| `construction.materials.m15_reported.v1` | `FlexCRM` -> `AiFina` | `reportUuid` (`UUIDv7`) | `conf-construction`: забалансовый учёт давальческого сырья `003.01/003.02` и `10.07` |
| `airesto.shift_close.v1` | `AiResto` -> `AiFina` | `shiftUlid` (`ULID`) | Выручка `50.02`/`57.03`, сверка эквайринга и счётчик льготы ст. 149 НК РФ `<= 3 млрд ₽` |
| `resto.kitchen_consumption.v1` | `AiResto` -> `AiFina` | `consumptionUlid` | Списание ингредиентов по ТТК партионным ядром `FIFO/AVCO` (`Дт 20.01 Кт 10.01`) |
| `resto.inventory_sheet.finalized.v1` | `AiResto` -> `AiFina` | `sheetUlid` (`ULID`) | Оприходование излишков и списание недостач кухни через счёт `94` по ФСБУ 28/2023 |
| `agelto.igk_contract.v1` | `Agelto` -> `AiFina` | `contractUuid` + `eventKind` | Спецсчета `55.ИГК` (`is_earmarked_igk`), раздельный учёт `20.01`, строка `8` УПД приёмки ЕИС |
| `axioma.ir.keys.v2` + `AxiomaIrBundle` | `Studio` <-> `axioma_cli` | `IrUid` (`UUIDv7`) | Двусторонний синк `StudioAstPatcher` и публикация в `studio_revisions` |

### 4.3 Сводка портов `packages/aifina_ports` и `RustComputePort`

| Категория порта | Имя интерфейса Dart | Число методов | Реализации по 3 контурам (`Cloud SaaS` \| `On-Prem` \| `Standalone`) | Спецификация |
|---|---|---|---|---|
| Вычисления Rust | `RustComputePort` | `9` (`15` C11-символов) | `SidecarRustComputeAdapter` (`Axum 0.8` + `bwrap`) \| `FfiRustComputeAdapter` (`libaifina_rs` в `Isolate`, `panic="unwind"->255`) | [`contracts/01` §6](./contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) |
| Архив 402-ФЗ | `FileCustodyPort` | `4` | `VaulterHttpAdapter` (`HTTP 423`) \| `OnPremCasCustodyAdapter` \| `LocalVaultCasAdapter` | [`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md), [`contracts/01`](./contracts/01-rest-openapi-v1-and-relic-wire-envelope.md) |
| AI-OCR сканов | `OcrPort` | `2` | `KnowKitMcpAdapter` (HSV фильтр + Docling) \| `LocalKnowKit` / `AirGapNoOcr` \| `OptInCloudOcr` | [`Кластер 05`](../decisions/05-edo-ukep-archive-and-bank-treasury.md) |
| Табличный разбор | `TabularParserPort` | `2` | `AgentHubAdapter` (`bwrap calamine`) \| FFI `aifina-xml-xsd` (`<= 128 MiB`) | [`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md) |
| Лицензии | `EntitlementPort` | `3` | `TarifflerCloudAdapter` (`app:accounting`) \| Офлайн `.axlic` `Ed25519LicenseVerifier` | [`S04`](./S04-access-personas-sod-and-3plane-licensing.md) |
| Защищённый выход | `EgressPort` | `2` | `ProxymaEgressAdapter` (ГОСТ mTLS + GCRA) \| `PinnedDirectEgressAdapter` \| `OfflineBlocked` | [`Кластер 01`](../decisions/01-platform-stack-rust-and-3-contours.md) |
| ЮЗЭДО | `EdoProviderPort` | `4` | `DiadocAdapter` (V8), `SabyAdapter` (4-кортеж), `EpdAdapter` (ЭТрН), `OfflinePackageEdoAdapter` | [`contracts/03` §3.1](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) |
| Отчётность ТКС | `TaxSubmissionPort` | `4` | `AstralPlatformAdapter` (OEM), `KonturExternAdapter` (Failover), `StandaloneXmlPdf417Adapter` | [`contracts/03` §3.2](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) |
| ГОСТ УКЭП | `GostSignerPort` | `2` | Web MV3 `nmcades` + `CryptoBridge` \| Desktop FFI `PKCS#11` \| Mobile NFC Рутокен / Госключ | [`contracts/03` §3.3](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) |
| Открытый банкинг | `BankConnectorPort` | `4` | Топ-6 банков РФ + `CbrOpenApiFapiAdapter` \| Офлайн `1CClientBankExchange 1.03` + `ISO 20022` | [`contracts/03` §3.4](./contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md) |

### 4.4 Сводка каталога MCP `2026-07-28` (`144` тула, `4` ресурса, `6` саг)

Полный поимённый реестр всех инструментов приведён в [`contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md`](./contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md):

| Подкаталог | Диапазон № | Кол-во | Пространство имён (`Mcp-Name`) | Политика безопасности и раскрытия |
|---|---|---|---|---|
| Главная книга и ВГО | `001..016` | `16` | `aifina.gl.*` | `Tier 0..3`, проверка `ΣДт == ΣКт`, красное сторно без `DELETE` |
| Банк и Казначейство | `017..032` | `16` | `aifina.bank.*` | Тулы `029..032` помечены `ai_forbidden = true` (`Money Execution Ban`) |
| Первичка, ЮЗЭДО и Архив | `033..048` | `16` | `aifina.edo.*` | Защита `isTainted` при OCR, онлайн МЧД `003`, `Vaulter HTTP 423` |
| Налоги РФ 2026+ и ЕНС | `049..064` | `16` | `aifina.tax.*` | Ставки строго из `.atcp` v2, тул `060` (`submit_tks_signed`) — `ai_forbidden = true` |
| ОС, НМА и Лизинг ФСБУ | `065..080` | `16` | `aifina.fa.*` | Темпоральные ревизии ФСБУ 6/14/25, дисконтирование без `float` |
| Склад, ЧЗ/РНПТ и Селлеры | `081..096` | `16` | `aifina.inv.*` | Инвариант `ZQC-01`, отчёты WB/Ozon/ЯМ (`BLAKE3`), давальческое `М-15` |
| Зарплата, Кадры и НДФЛ | `097..112` | `16` | `aifina.payroll.*` | Порог k-анонимности `k >= 3`, `PiiScrubber`, `is_sensitive` на обе ноги ГК |
| СКД 2.0, Закрытие и Studio | `113..128` | `16` | `aifina.skd_close.*` | Включает 4 постоянных якоря `113..116`; тул `122` (`seal_bfo_period`) — `ai_forbidden` |
| Федерация с `FlexCRM` | `F01..F06` | `6` | `aifina.federation.*` | Закреплён в `pinnedMcpTools()`; `0` прямых мутаций ГК из CRM-бота |
| Локальный IDE-сервер | `D01..D10`, `R01..R04` | `10` тулов + `4` ресурса | `axioma_dev_mcp` | Только в dev-контуре `axioma mcp serve` (`14 < 20` примитивов для IDE) |
| Компенсируемые саги | `S01..S06` | `6` саг | `ScenarioRunner` (`spec_rev: v1`) | Ключ `agt_step_<sha256_jcs>`, откат строго через `reverse_entry_red_storno` / `void` |

### 4.5 Таблица разведения кодов JSON-RPC MCP `2026-07-28` и HTTP RFC 9457

| Код JSON-RPC (MCP `/mcp/v1`) | Символьное имя в `axioma_agentools` | Соответствующий HTTP / RFC 9457 код в REST `/api/v1/*` | Причина отказа |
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

1. **Стыковка с [`S01 (Схема БД и RLS)`](./S01-database-schema-parity-and-rls-matrix.md):** все ключи идемпотентности и межсистемные ссылки из `S03` опираются на физические таблицы `cmd_receipt` (`lease_token`), `ext_identity_link`, `ext_identity_alias`, `agt_events`, `agt_idempotency_records`, `agt_confirmation_tokens`, `finbridge_inbox_fact`, `finbridge_quarantine`, `finbridge_acc62_recon`, `regc_package` и `regc_tuf_state` под защитой парных политик `RESTRICTIVE + PERMISSIVE` PostgreSQL 19 `FORCE RLS` и 8-GUC пролога.
2. **Стыковка с [`S02 (Сквозные доменные потоки)`](./S02-e2e-accounting-tax-and-ecosystem-flows.md):** последовательности вызовов REST (`/api/v1/*`), вебхуков швов (`/api/v1/seams/*`), портов `EdoProviderPort` / `TaxSubmissionPort` / `BankConnectorPort` и 6 саг `ScenarioRunner` реализуют пошаговые машины состояний НДС `22%` (строка `5б`), УСН `20 млн ₽`, закрытия месяца `MonthCloseDAG` и сверки ЕНС `68.90 / 68.90.R / 68.90.P`.
3. **Стыковка с [`S04 (Доступ, Персоны и Лицензии)`](./S04-access-personas-sod-and-3plane-licensing.md):** конвейер `RelicPipeline` и `AxiomaPdpCommitAuthorizer` проверяют единственную активную персону сессии (`|active_persona| = 1`), эпохи `policy_epoch` / `staff_epoch`, 5-фазную этическую деградацию `.axlic` (`ACTIVE -> WARN_EXPIRING -> GRACE_FULL_ACCESS -> LEGACY_STATUTORY_COMPLETION -> EXPIRED_READ_EXPORT_ONLY`, HTTP `402` на новые мутации после `IdempotencyReplayProbe` при полном сохранении `GET` и экспорта `.xlsx`/XML) и барьер `ai_forbidden`.
4. **Стыковка с [`S05 (Инварианты, Golden Tax и Upstream PRs)`](./S05-formal-invariants-golden-tax-and-upstream-prs.md):** контракты `Rfc8785Jcs` (`UP-01/02`), `Stateless MCP 2026-07-28` + `axioma_agentools` (`UP-04`, `213/213` векторов), `contracts/axioma_ir` + `axioma_query_dsl`, валидатор `aifina-xml-xsd` для `300+` векторов `Statutory Golden Harness` и правила `AxiomaNoDoubleMoney` / `AxiomaMcpBoundaryFreeArgs` проверяются блокирующими CI-гейтами начиная с `Phase 00`.
