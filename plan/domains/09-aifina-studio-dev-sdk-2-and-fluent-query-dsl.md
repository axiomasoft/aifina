# Домен 09: Конструктор решений «Управляемые формы 2.0» (`aifina-studio`), 3-уровневый Rust ERP SDK и Fluent Query DSL

> **Статус:** `AiFina 2.0 Domain Specification` (синхронизировано с [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [Spec v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [Spec v2/03](../specs/v2/03-studio-managed-forms-and-3level-sdk.md))
> **Решения ADR:** [DECISIONS.md](../DECISIONS.md), [ADR-001..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [Кластер 03](../decisions/03-metadata-ledger-and-zero-reposting.md), [ADR-058..ADR-062](../decisions/09-studio-sdk-agentools-and-ai.md), [Кластер 10](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Связанные спецификации:** [S01 Паритет схем и RLS](../specs/S01-database-schema-parity-and-rls-matrix.md) ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [DDL-01](../specs/ddl/01-control-plane-and-sdk-baseline-tables.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)), [S03 Контракты](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) ([ATCP v2 и AxiomaIR](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md), [Stateless MCP 2026-07-28 и AgenTools](../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md)), [S04 Доступ и лицензирование](../specs/S04-access-personas-sod-and-3plane-licensing.md), [S05 Инварианты и Upstream PRs](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) ([Формальные инварианты](../specs/safety/01-formal-accounting-and-tax-invariants.md), [Upstream PR Blueprint](../specs/safety/03-upstream-packages-pr-blueprint.md)).

---

## 1. Владение модулей, 3 нерушимых запрета и топология 3-уровневого SDK

Контур заменяет конфигуратор «1С:Предприятие 8.3 / EDT» архитектурой **Толстый `Unified Rust Core` (`aifina-studio`) + два ультра-тонких UI-рендерера (`Flutter Native` + `React 19 / TS`)**, защищая платформу от деградации 1С / Odoo / Frappe тремя нерушимыми запретами ([Spec v2/03 §1](../specs/v2/03-studio-managed-forms-and-3level-sdk.md)):
1. **0 monkey-patching ядра:** запрещено перекрывать процедуры проведения (`&Вместо`, `_inherit` MRO) и выполнять `ALTER TABLE` на системных таблицах.
2. **0 XPath-патчинга чужих форм:** UI расширяется строго через **именованные семантические слоты** (`doc.<type>.header.right`, `doc.<type>.tabs`, `doc.<type>.footer.summary`, `nav.sidebar.after`, `dashboard.top`).
3. **0 `last writer wins`:** хуки проведения исполняются детерминированно по `(priority ASC, extension_id ASC)` и возвращают чистую композируемую дельту `PostingDelta` с проверкой двойной записи в ядре и триггере БД `fin_entry_seal`.

| Модуль / Контур | Путь в репозитории и уровень DAG | Ключевые компоненты, контракты и таблицы | Зона исключительной ответственности |
| :--- | :--- | :--- | :--- |
| **`crates/aifina-studio`** (Уровень 1 — Управляемые формы 2.0) | `crates/aifina-rs/crates/aifina-studio/` (Уровень 7 DAG, `#![forbid(unsafe_code)]`) | `FormSchema` Rust Builder API, декларативные манифесты `studio/*.aifina.yaml`, `UiSchemaV2` (`jsonschema >= 0.28`, Draft 2020-12), 9 примитивов `AxiomaIR v2.0`, `IrKeyLedger`, проверка `allowedParents`/`allowedChildren`, рантайм **Google CEL** (`cel-interpreter`), `StudioBranch` (`is_sandbox = 1`), `PublishGatekeeper`, `PromoteToModuleService`, таблицы `cst_record`, `cst_module_link`, `cst_*`, `studio_*` | 100% метаданных, прав, валидаций и renderer-agnostic JSON-схем Управляемых форм 2.0 (~85–90% экранов ERP), Zero-DDL расширения (`Module Links`), неблокирующие индексы и 3-фазный `Promote to Module` (`cst_* -> plg_*`). |
| **Два ультра-тонких UI-рендерера (`0%` бизнес-логики)** | `apps/aifina-client/` (Flutter Native Desktop/Mobile ONLY) + `apps/aifina-web/` (React 19 / TS Cloud & On-Prem Web) | `AfFormRenderer` / `AfPageScaffold` + `AxDataGrid` поверх `RustOpaque<GridSession>` + `AfWebViewSlot` (`CoreWebView2`/`WKWebView`/WPE Texture + `aifina-ext://`) на Flutter; `<AfFormRenderer />` + TanStack Table v9 / AG Grid + `<iframe sandbox>` (3rd-party) / MF 2.0 (1st-party `configs/*`) на React 19 | Отрисовка одного и того же `UiSchemaV2` JSON-контракта с проверкой `allowedParents`/`allowedChildren`, строковыми деньгами `{"minor":"...","currency":"..."}` (`0` `double`/`number`), `0` прямого SQLite/PG и **`0%` Flutter Web** (`main_web.dart`/`skwasm`/`dart2wasm` запрещены). |
| **`crates/aifina-analytics`** (Fluent Query DSL & СКД 2.0) | `crates/aifina-rs/crates/aifina-analytics/` (Уровень 6 DAG, поверх `SemanticQuery` в `crates/aifina-ports`) | `SourceQuery`, `QueryCompiler`, `MandatorySecurityRewriter`, `QueryCostGuard`, `MetricRegistry`, `RollupBuilder`, `SchemaIndex` | Типобезопасный Rust Fluent Query DSL без сырого SQL (`with_child_aggregates`, `slice_last`, `balance_and_turnovers`); компиляция в **`SQLite 3.54+ STRICT`** и **`PostgreSQL 19` (`ROLLUP/CUBE` + Paired `FORCE RLS`)** (`0` `DuckDB` на M1). |
| **`crates/aifina-wasm-host`** (Уровень 2A — In-Process WASM) | `crates/aifina-rs/crates/aifina-wasm-host/` (Уровень 1 DAG, `Wasmtime >= 49.0.3 / 51.x`) | WASI 0.2 sync Component Model (`contracts/wit/aifina-docs.wit` `aifina:docs@1.0.0`), AOT `.cwasm`, `component::InstancePre`, `PoolingAllocationConfig`, `memory_init_cow(true)`, `cranelift_nan_canonicalization(true)`, `relaxed_simd(false)` | Детерминированные транзакционные хуки проведения на **Rust (`wasm32-wasip2`)** и **TS/JS через Javy dynamic linking** (`1–16 КБ`; `componentize-js`/`componentize-py`/`dart2wasm` запрещены): `fuel <= 10M`, `RAM <= 16 MiB` (до `64 MiB` пакетные), `epoch <= 15 мс`, `0` ФС/сети/часов, исполнение в `SAVEPOINT`. |
| **`crates/aifina-api`** (Уровень 2B — Out-of-Process Apps) | `crates/aifina-rs/crates/aifina-api/` (`Axum 0.8` + `utoipa 6` + `rmcp >= 3.12.1`) | OpenAPI 3.1 (`contracts/openapi/aifina-v1.openapi.json`), `AiFina-Version: 2026-10-01`, `expand[]` (до 4 уровней), `Idempotency-Key` (30 дн. `cmd_receipt`), **Standard Webhooks** + Transactional Outbox, per-app **Circuit Breaker** | Интеграция внешних приложений на любом языке (Python, Go, C#, Java, TS, PHP), синхронные `pre_enrich` строго до открытия DB-транзакции с Circuit Breaker (`35%` ошибок / `>= 100` событий за 5 мин / `cooldown 2 мин` / таймаут `<= 3 с`). |
| **Уровень 3 — Headless OEM SDK** | Прямые крейты `crates/aifina-*` + `UniFFI` + `Kiota` / `openapi-generator >= 7.25.0` | Native Rust Local API (общий `UnitOfWork`), полиглотные нативные биндинги **Mozilla `UniFFI`**, автогенерируемые HTTP SDK (**Microsoft `Kiota`** / `openapi-generator`) | Встраивание учётного/налогового/складского ядра в корпоративные системы без UI и без HTTP-оверхеда (Stainless и Fern не используются). |
| **`crates/aifina-cli` + `aifina-dev-mcp` + `AgentBench`** | `crates/aifina-rs/crates/aifina-cli/` (`aifina mcp dev`) | Единый Rust CLI (`init`, `add`, `dev`, `check --json`, `test`, `replay`, `inspect sdk`, `pack`, `publish`, `upgrade`, `mcp dev`), локальный **`aifina-dev-mcp` (ровно 12 тулов)**, `llms.txt`, `SKILL.md`, RFC 9457 с полем `hint`, `AiFina AgentBench` | AI-First AX-контур разработки расширений для Cursor, Claude Code и Antigravity CLI с локальной проверкой SLA `<= 2 с`, реальным прогоном `.wasm` и замером `first_pass_rate`. |

---

## 2. Единое промежуточное представление `AxiomaIR v2.0` и Управляемые формы 2.0

### 2.1. Девять примитивов метаданных `AxiomaIR v2.0`

Ядро `crates/aifina-studio` описывает замкнутую иерархию `AxiomaIrNode` внутри `AxiomaIrBundle` с канонической сериализацией **RFC 8785 JCS** (440 тест-векторов; `serde_jcs 0.1` запрещён) и валидацией по `JSON Schema Draft 2020-12` (`jsonschema >= 0.28`; [ADR-058](../decisions/09-studio-sdk-agentools-and-ai.md), [ATCP v2 и AxiomaIR](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)):

| Примитив `AxiomaIR v2.0` | Узел AST | Структурный состав и семантика рантайма |
| :--- | :--- | :--- |
| **1. `Catalog`** | `CatalogSpec` | Справочники элементов/групп (`cst_01J...`), `CodePolicy`, битемпоральность `temporal_mode: None | EffectiveDated`, типизированные поля `FieldDef`, защита ссылок `cst_ref_edges`. |
| **2. `Document`** | `DocumentSpec` + `LineCollectionSpec` | Шапка и табличные части `1:N`, нумератор `sys_doc_sequence`, состояния `DRAFT -> POSTED -> REVERSED`, декларативные правила `DeclarativePostingRule` (с явным `RoundingMode`, `nu_policy`, `tax_diff_code`) и WASM-хуки `aifina:docs@1.0.0`. |
| **3. `AccumulationRegister`** | `AccumulationRegisterSpec` | Регистры накопления остатков (`balances` с закрытыми чекпоинтами `checkpoint_grain: Month`) и оборотов (`turnovers`); измерения `dimensions` и ресурсы `Money` (`i64`) / `QtyMicro` (`i64`) / `QtyScaled11` (`i128`). |
| **4. `InfoRegister`** | `InfoRegisterSpec` | Периодические (`slice_last` / `slice_first`) и непериодические регистры сведений на битемпоральной сетке `[valid_from, valid_to) × [tx_from, tx_to)` (прайсы, курсы, лимиты, учётная политика). |
| **5. `CalculationRegister`** | `CalculationRegisterSpec` | Регистры периодических расчётов с раздельными интервалами `action_period` и `registration_period`, базовыми измерениями и явным DAG вытеснения видов расчёта `displacing_calc_types` (ЗУП, распределение косвенных затрат). |
| **6. `Report`** | `SemanticReportSpec` | Схема аналитического отчёта СКД 2.0: дерево `SemanticQuery`, метрики `MetricRegistry`, строки `rpt_definition_line` и потоковый экспорт через `rust_xlsxwriter >= 0.105` (`constant_memory`, барьер `10^15-1` и экранирование формул `=+-@` в `crates/aifina-render`). |
| **7. `Role`** | `RoleSpec` | Позитивный набор способностей `AbilityKey`, предикатов **Google CEL**, правил `SoD` (`authz_sod_rule`) и привязки к активным персонам (`0` `deny-overrides`). |
| **8. `PrintTemplate`** | `PrintTemplateSpec` | Макет **`Typst 0.15.1`** (`.typ`) в `crates/aifina-render` со строгой схемой `sys.inputs`, профилем `PDF/A-2u` / `PDF/A-3u` (+ ~100 LOC XMP через `lopdf` + гейт `veraPDF`) и барьером `RenderSignaturePolicyGuard`. |
| **9. `FormLayout` (Управляемые формы 2.0)** | `FormSchema` / `UiSchemaV2` | Декларативные экраны (`AfPage`, `AfForm`, `AfDataGrid`, `AfReportSkd`, `AfWebViewSlot`), семантические слоты, двухуровневая проверка вложенности `allowedParents`/`allowedChildren` и формулы на **Google CEL** (`0` произвольного JS/HTML/CSS). |

### 2.2. Единый `FormSchema` Rust Builder API, декларативный `studio/*.aifina.yaml` и `IrKeyLedger`

```mermaid
flowchart LR
    VS["Визуальный редактор Studio / studio/*.aifina.yaml"]
    IR["AxiomaIR v2.0 / UiSchemaV2 (RFC 8785 JCS + JSON Schema 2020-12)"]
    KL["IrKeyLedger (ir_keys.json: неизменяемые UUIDv7/PrefixedUlid узлов)"]
    RS["crates/aifina-studio: FormSchema Rust Builder + Google CEL"]
    GK["PublishGatekeeper (allowedParents/Children + RefLock + GL Balance + QueryCost)"]
    UI["Два тонких рендерера: apps/aifina-client (Flutter Native) + apps/aifina-web (React 19)"]

    VS <-->|"1:1 Lossless"| IR
    RS <-->|"Генерация UiSchemaV2"| IR
    IR <--> KL
    IR --> GK --> UI
```

Все типовые экраны 9 Core и 5 Platform модулей и пользовательские расширения описываются декларативно через **`FormSchema` Rust Builder API** или **`studio/*.aifina.yaml`** ([Spec v2/03 §2.1](../specs/v2/03-studio-managed-forms-and-3level-sdk.md)):

```rust
// crates/aifina-studio/src/schema_builder.rs — эталонный Rust Builder API (генерирует UiSchemaV2 JSON)
FormSchema::new("docs.sales_invoice")
    .title("Счёт на оплату")
    .slot("doc.sales_invoice.header.right")
    .field(FieldDef::reference("party_id", "parties.party").label("Контрагент").required())
    .field(FieldDef::business_date("economic_date").label("Дата документа").required())
    .field(FieldDef::money("total_amount", "RUB").label("Итого").read_only())
    .table("lines", TableDef::new("InvoiceLine")
        .column("item_id", ColKind::Reference("stock.item"))
        .column("qty_scaled_11", ColKind::QtyScaled11)
        .column("price_minor", ColKind::Money)
        .column("vat_minor", ColKind::Money)
        .column("total_minor", ColKind::Money))
    .action(ActionDef::secondary("save_draft", "Сохранить"))
    .action(ActionDef::primary("post_doc", "Провести").command("docs.post_sales_invoice"))
    .build()?
```

```yaml
# studio/construction_site.aifina.yaml — Level 1 (0 строк кода, 0 ALTER TABLE ядра!)
schema: aifina.studio/v2
namespace: acme.construction

entity:
  name: site
  id_prefix: cst
  label: "Объект строительства"
  fields:
    code:    { type: string, unique: true, pattern: "^OBJ-[0-9]{4}$" }
    name:    { type: string, required: true }
    manager: { type: ref, target: parties.party, filter: { role: employee } }
    budget:  { type: money, currency: RUB, min_minor: "0" }

extend:
  - target: docs.sales_invoice
    module_link: { table: cst_link_invoice_site, field: site_id, ref: acme.construction.site, required: false }
    slot: doc.sales_invoice.header.right
    ui_nodes:
      - component: AfCard
        props: { title: "Строительный объект" }
        children:
          - component: AfEntityPicker
            props: { bind: "ext.site_id", entity: "acme.construction.site", label: "Объект" }
          - component: AfStatBadge
            props: { label: "Остаток бюджета", cel_expr: "site_budget_left(ext.site_id)" }
```

- **Замкнутая идентичность `IrKeyLedger` (`ir_keys.json`), имена `plg_<short>_<uid8>` и криптоаттестация `publishGates.attestation`:** узлы метаданных несут неизменяемый `IrUid` и **строго неизменяемый `kind`** (состояния `active | dual_write_promoting | deprecated_readonly | retired_tombstone`; `timeout_outcome = INFRA_RETRYABLE` для WASM-хуков; `step_semantics: compensable | pivot | retriable` + `compensation_period_policy` для саг `ScenarioSpec`). Физические таблицы промоутированных модулей получают детерминированные имена **`plg_<short>_<uid8>`** (`^plg_[a-z0-9_]{1,46}_[0-9a-f]{8}$`, `<= 63` байт), а гейты `PublishGatekeeper` подписываются сервером в **`publishGates.attestation`** (`verifierId`, `bundleAstSha256`, `signatureEd25519`).

### 2.3. Единый UI-каталог Управляемых форм 2.0 с проверкой `allowedParents` / `allowedChildren`

Каталог `aifina-studio` жёстко фиксирует допустимую иерархию компонентов (`allowedParents` / `allowedChildren`) — любое нарушение возвращает `UNALLOWED_PARENT` / `UNALLOWED_CHILD` на этапе `aifina check --json` и в обоих тонких рендерерах:

| Компонент (`UiSchemaV2` / A2UI 1.0) | Flutter Native (`apps/aifina-client`) | React 19 Web (`apps/aifina-web`) | Обязательные инварианты |
| :--- | :--- | :--- | :--- |
| **`AfPage`** (`<= 9` разделов, глубина `<= 2`, `<= 1` `primary`) | `AfPageScaffold` | `<AfPage />` | Бюджет композиции `AXF v1` (`aifina-ci L07`) |
| **`AfForm` / `AfSection` / `AfTabs` / `AfCard`** | Нативные виджеты Impeller/Skia | Семантический HTML/CSS DOM | Горячие клавиши `Ctrl+Enter` (провести), `Esc` (закрыть) |
| **`AfField`** (`text`, `money`, `date`, `qty`, `bool`, `enum`, `ref`) | `AfMoneyInput` (строковый `minor`), `AfEntityPicker` | `<AfMoneyInput />` (строковый `minor`), `<AfEntityPicker />` | `0` `double`/`number` для денег; формат `{"minor":"...","currency":"..."}` |
| **`AfDataGrid`** (100k+ строк, табличные части, ОСВ) | `AxDataGrid` поверх `RustOpaque<GridSession>` (окно 50–100 строк) | TanStack Table v9 / AG Grid (курсорная пагинация 100–300 строк) | `F2` edit, `F4` picker, `Ins`/`Del`, Excel copy/paste, `0` загрузки 100k строк разом |
| **`AfReportSkd` / `AfKpi` / `AfChart`** | Нативный рендерер `SemanticQuery` | React рендерер `SemanticQuery` | Drill-down до первичного документа `doc_01J...` |
| **`AfWebViewSlot`** (Escape Hatch 5%) | Разделяемый `CoreWebView2` (`TrySuspendAsync`) / `WKWebView` / WPE Texture + `aifina-ext://` | `<iframe sandbox>` (3rd-party) / MF 2.0 (1st-party `configs/*`) | Протокол `af-app-bridge` (MCP Apps SEP-1865 `ui://`) + возврат фокуса `Tab` |

---

## 3. Жизненный цикл без тупиков: Zero-DDL `cst_record` / `cst_module_link` и `Promote to Module`

### 3.1. Мгновенные кастомные сущности, `Module Links` и неблокирующие индексы

Выполнение `ALTER TABLE` по клику в облачном поде PG 19 запрещено из-за `ACCESS EXCLUSIVE` блокировок соседей ([ADR-061](../decisions/09-studio-sdk-agentools-and-ai.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md), [Spec v2/03 §2.2](../specs/v2/03-studio-managed-forms-and-3level-sdk.md)):
- **Пользовательские сущности (`cst_record` / `cst_*`):** живут в предсозданных `FORCE RLS` таблицах `cst_record` (`id` `cst_01J...`, `org_id`, `entity_type`, `data_json`, `created_at_ms`, `updated_at_ms`), `cst_entity_defs`, `cst_lines`, `cst_reg_movements`, `cst_ref_edges` и `studio_packages`, `studio_revisions`, `studio_index_jobs` (`storage_tier = 'zero_ddl_cst'`). Ключевые поисковые и темпоральные поля (`org_id`, `entity_key`, `id`, `is_sandbox`, `code`, `doc_number`, `business_date`, `status`, `is_sensitive`, `valid_from`, `valid_to`, `amount_minor`) вынесены в нативные колонки с B-Tree индексами.
- **Расширение системных сущностей (`cst_module_link` — `Module Links`):** декларация `extend[].module_link` создаёт связь в изолированной link-таблице `cst_module_link (id, org_id, source_entity, source_id, link_name, target_entity, target_id, ext_json)` — **`0` `ALTER TABLE` на таблицах ядра!** Новое поле/связь автоматически отражается в `GET /api/v1/openapi.json`, в `DocEvent.ext_json` для WASM-хуков Уровня 2A и в JSON-схеме Управляемых форм 2.0.
- **Неблокирующее индексирование:** в **PostgreSQL 19.0** фильтрация сразу работает по `GIN (data_json jsonb_path_ops)`, а для полей с `indexed: true` фоновый воркер `StudioIndexManager` по очереди `studio_index_jobs` строит частичный функциональный индекс `CREATE INDEX CONCURRENTLY ... ON cst_record (org_id, entity_type, ((data_json ->> 'field')))` с барьером `SET lock_timeout = '2s'`. В **SQLite `3.54+ STRICT`** мгновенно создаётся индекс по `json_extract(data_json, '$.field')`.

### 3.2. Детерминированная кнопка `Promote to Module` (`zero_ddl_cst -> dual_write_promoting -> plugin_physical`)

```mermaid
stateDiagram-v2
    [*] --> ZeroDdl: "Работа в cst_record / cst_module_link (storage_tier = zero_ddl_cst, 0 ALTER TABLE)"
    ZeroDdl --> Expand: "Promote to Module -> таблицы plg_{short}_{uid8} (<= 63B) + storage_tier = dual_write_promoting"
    Expand --> Backfill: "Phase 1 Dual-Write в CommandBus -> Phase 2 Batch Backfill по 1000 строк (сохранение PrefixedUlid)"
    Backfill --> Cutover: "Phase 3 Atomic Cutover (storage_tier = plugin_physical) после сверки копеек и count(*)"
    Cutover --> [*]
```

Сервис `PromoteToModuleService` (`aifina studio promote`) генерирует из `AxiomaIrBundle` строго типизированный Rust-модуль с физическими таблицами **`plg_<short>_<uid8>`** (`<= 63` байт, `ZeroDowntimeSqlLint`), парными политиками PG 19 `FORCE RLS` и переносит накопленные данные онлайн через персистентное состояние **`dual_write_promoting`** (`Dual-Write` -> батчевый бэкфилл со **100% сохранением первичных `PrefixedUlid`** и всех ссылок `fin_journal_entry` / `cst_ref_edges` -> атомарное переключение `storage_tier = 'plugin_physical'`).

---

## 4. Типобезопасный Rust Fluent Query DSL (`crates/aifina-analytics` поверх `SemanticQuery`)

### 4.1. Иммутабельный Fluent DSL, срезы регистров и `.with_child_aggregates()`

Крейт `crates/aifina-analytics` (`#![forbid(unsafe_code)]`, поверх `SemanticQuery` из `crates/aifina-ports`) полностью исключает сырой SQL в модулях ([ADR-060](../decisions/09-studio-sdk-agentools-and-ai.md)):

- **Виртуальные срезы регистров первого класса:**
  - `.slice_last(as_of)` / `.slice_first(period)` и коррелированный `.join_as_of_each(reg, |row| row.business_date)` (честный битемпоральный срез на дату каждого документа вместо единого `СрезПоследних(&КонецПериода)` 1С);
  - `.balance_and_turnovers(period)` (наряду с `.balances(at)` / `.turnovers(period)` и `GlRegister::trial_balance(...)`), раскрываемые компилятором в `UNION ALL` закрытого месячного чекпоинта `reg_*_checkpoints` и дельта-движений `reg_*_movements` с отсечкой нулей `HAVING` — без горячих таблиц текущих итогов 1С, блокирующих параллельное проведение.
- **Вложенная агрегация в стиле Malloy `.with_child_aggregates()` (1 SQL-проход без fan-out):** в типе `SourceQuery<TCols, TRootGrain>` плоский `JOIN` коллекций `1:N` статически запрещён. Каждая табличная часть подключается через `.with_child_aggregates(...)` и изолируется компилятором в предагрегированный CTE `WITH "__agg_<branch>" AS (SELECT org_id, document_id, SUM(...) ... GROUP BY org_id, document_id)` до `LEFT JOIN` с шапкой (`1:1`), устраняя удвоение сумм шапки (chasm trap) и ручные `ВТ ИНДЕКСИРОВАТЬ ПО`:

```rust
// crates/aifina-analytics — типобезопасный Rust Fluent Query DSL (0 raw SQL, 0 chasm trap)
let report_query = PurchaseDoc::query(period)
    .join_one(
        WarehouseStockReg::balance_and_turnovers(period),
        |doc, bal| doc.warehouse_id.eq(bal.warehouse_id),
    )
    .join_one(
        FxRateInfoReg::slice_last(as_of),
        |doc, fx| doc.currency.eq(fx.currency_code),
    )
    .with_child_aggregates(PurchaseDoc::GOODS_LINES, |agg, l| {
        ("goods_minor", agg.sum_money(l.amount_minor))
    })
    .with_child_aggregates(PurchaseDoc::FREIGHT_LINES, |agg, f| {
        ("freight_minor", agg.sum_money(f.amount_minor))
    });
```

### 4.2. Автоматическое протаскивание `FORCE RLS` и `is_sensitive` FLS и 2 целевых диалекта M1

```mermaid
flowchart TD
    Q["AST Fluent Query DSL (TRootGrain + изолированные CTE __agg_*)"]
    S["MandatorySecurityRewriter: org_id + is_sandbox + is_sensitive FLS (на обе ноги ГК Дт и Кт)"]
    C["QueryCostGuard: валидация покрытия SchemaIndex с лидирующим org_id"]
    T1["SQLite 3.54+ STRICT (sqlite3mc 2.7.1, WAL, ?1..?N, INTEGER копейки)"]
    T2["PostgreSQL 19 (sqlx 0.9 TenantTx, $1..$N, COLLATE C, ROLLUP/CUBE, парный FORCE RLS InitPlan)"]

    Q --> S --> C --> T1 & T2
```

1. **Прозрачная инжекция безопасности:** `MandatorySecurityRewriter` врезает `org_id = :__ctx_org_id`, `is_sandbox = :__ctx_sandbox` и предикат `is_sensitive` во все `FROM` и CTE. На проводках Главной книги фильтр `is_sensitive` отсекает **всю проводку целиком (обе корреспондирующие ноги Дт и Кт)** до агрегации, исключая вычисление зарплаты вычитанием из оборота счетов `20/26`, а закрытые правами поля FLS проецируются в `NULL`. Барьер `QueryCostGuard` блокирует запросы без покрывающего `SchemaIndex` (`ERR_QUERY_MISSING_INDEX`).
2. **Трансляция в 2 движка M1 (`0` `DuckDB` на M1):** единый AST компилируется без правок в **`SQLite 3.54+ STRICT`** и **`PostgreSQL 19` (`ROLLUP/CUBE` + Paired `FORCE RLS`)** — в соответствии с [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md) аналитический `DuckDB` отложен на Фазу 3+, а на M1 100% отчётов СКД 2.0 и сверки ОСВ работают на PG 19 / SQLite.

**Каноническая раскрытая форма SQL на PostgreSQL 19 (1 проход, `0` временных таблиц, защита зерна и `FORCE RLS InitPlan`):**

```sql
WITH "__agg_goods" AS (
  SELECT l.org_id, l.document_id, SUM(l.amount_minor) AS goods_minor
  FROM public.doc_line AS l
  WHERE l.org_id = $1 AND l.line_collection = 'goods'
  GROUP BY l.org_id, l.document_id
),
"__agg_freight" AS (
  SELECT f.org_id, f.document_id, SUM(f.amount_minor) AS freight_minor
  FROM public.plg_acme_fleet_freight_line AS f
  WHERE f.org_id = $1
  GROUP BY f.org_id, f.document_id
),
"__reg_stock" AS (
  SELECT org_id, warehouse_id,
         SUM(open_minor) AS opening_minor,
         SUM(in_minor)   AS receipt_minor,
         SUM(out_minor)  AS expense_minor,
         SUM(open_minor + in_minor - out_minor) AS closing_minor
  FROM (
    SELECT c.org_id, c.warehouse_id, c.balance_minor AS open_minor, 0::bigint AS in_minor, 0::bigint AS out_minor
    FROM public.reg_stock_checkpoints AS c
    WHERE c.org_id = $1 AND c.checkpoint_month = $2
    UNION ALL
    SELECT m.org_id, m.warehouse_id,
           CASE WHEN m.occurred_at < $3 THEN m.signed_minor ELSE 0 END,
           CASE WHEN m.occurred_at >= $3 AND m.occurred_at < $4 AND m.side = 'IN'  THEN m.amount_minor ELSE 0 END,
           CASE WHEN m.occurred_at >= $3 AND m.occurred_at < $4 AND m.side = 'OUT' THEN m.amount_minor ELSE 0 END
    FROM public.reg_stock_movements AS m
    WHERE m.org_id = $1 AND m.is_sandbox = $5 AND m.occurred_at >= $2 AND m.occurred_at < $4
  ) AS u
  GROUP BY org_id, warehouse_id
  HAVING SUM(open_minor) <> 0 OR SUM(in_minor) <> 0 OR SUM(out_minor) <> 0
)
SELECT d.id, d.number, d.total_minor,
       COALESCE(g.goods_minor, 0)   AS goods_minor,
       COALESCE(fr.freight_minor, 0) AS freight_minor,
       s.closing_minor
FROM public.doc_document AS d
LEFT JOIN "__agg_goods"   AS g  ON g.org_id  = d.org_id AND g.document_id  = d.id
LEFT JOIN "__agg_freight" AS fr ON fr.org_id = d.org_id AND fr.document_id = d.id
LEFT JOIN "__reg_stock"   AS s  ON s.org_id  = d.org_id AND s.warehouse_id = (d.ext ->> 'warehouse_id')
WHERE d.org_id = $1 AND d.doc_date >= $3 AND d.doc_date < $4;
```

---

## 5. Уровень 2 (WASM 2A, Apps 2B, SEP-1865), Уровень 3 (Headless OEM) и AI-First AX-гейт

### 5.1. Трек 2A — In-Process WASM-хуки (`crates/aifina-wasm-host`, `Wasmtime >= 49.0.3 / 51.x`, WASI 0.2 + Javy)

Расширения используют 4 типизированных контракта вместо `&Вместо`: `before-post` (чистая валидация), `on-post` (детерминированная композируемая `posting-delta` с батчевым `org-settings-jcs`, `0` N+1 SQL, исполнение внутри `SAVEPOINT sp_module_hook` с полным откатом транзакции документа при ошибке), `afterCommit` (асинхронно через Outbox + Standard Webhooks) и декларативный вклад в семантические слоты Управляемых форм 2.0.

- **Языки разработки 2A:** **Rust (`wasm32-wasip2`, Tier-1, 1.6 КБ – 1.2 МБ)** и **TypeScript/JS через Javy dynamic linking** (общий QuickJS-модуль в ядре, размер плагина `1–16 КБ`). **Запрещены** `componentize-js`, `componentize-py` и `dart2wasm`!
- **Единое встраивание (без `aifina-ffi` и без HTTP-sidecar):** `crates/aifina-wasm-host` линкуется напрямую в `aifina-server` (Cloud/On-Prem) и в `aifina-client-bridge` (Native FRB v2 Desktop/Mobile) с AOT-предкомпиляцией `.cwasm`, `component::InstancePre`, `PoolingAllocationConfig`, `memory_init_cow(true)`, `cranelift_nan_canonicalization(true)`, `relaxed_simd(false)` и **запретом WASI Preview 0/1** (закрывает CVE-2026-27572 / CVE-2026-27204).

| Параметр изоляции `aifina-wasm-host` | Контракт WIT (`contracts/wit/aifina-docs.wit`, `aifina:docs@1.0.0`) | Поведение при нарушении лимита |
| :--- | :--- | :--- |
| **Лимит инструкций (`fuel`)** | `<= 10 000 000` инструкций на хук (`consume_fuel`) | `Trap::OutOfFuel` -> `ROLLBACK TO SAVEPOINT sp_module_hook` + откат транзакции (`INFRA_RETRYABLE`) |
| **Линейная память (`RAM`)** | `<= 16 MiB` для синхронного хука (до `64 MiB` для пакетных процедур) | Отказ `memory.grow` -> безопасный откат без падения хоста |
| **Таймаут (`epoch`)** | `epoch_interruption <= 15 мс` | Прерывание исполнения -> RFC 9457 с полем `hint` |
| **ФС, сеть, часы, суммы** | `0` импортов WASI FS/Sockets/Clocks/Random; знаковые `s64` (`Money`) | Отказ линковки на этапе `aifina check` / `RegHub`; нарушение `Σ Dr == Σ Cr` отклоняется `fin_entry_seal` |

### 5.2. Трек 2B — Out-of-Process Apps, Escape Hatch SEP-1865 и Уровень 3 Headless OEM

1. **Трек 2B — Out-of-Process Apps (`aifina-api`):** OpenAPI 3.1.0, заголовок версии `AiFina-Version: 2026-10-01`, раскрытие связей `expand[]` (до 4 уровней), курсорная пагинация, `Idempotency-Key` (хранение **30 дней** в `cmd_receipt`). Исходящие события — **Standard Webhooks** (`webhook-id`, `webhook-timestamp`, `webhook-signature` с ротацией секретов) из **Transactional Outbox**. Синхронные `pre_enrich` разрешены **строго до открытия DB-транзакции** под per-app **Circuit Breaker** (`Closed` / `Open` / `Half-Open`, порог **35% ошибок** при минимуме **100 событий за 5 мин**, `cooldown = 2 мин`, таймаут `<= 3 с`; для async-вебхуков таймаут `20 с`).
2. **Трек 2 UI — Изолированный WebView / iframe (SEP-1865, 5% экранов):**
   - **Flutter Native (`apps/aifina-client`):** единый разделяемый пул `CoreWebView2Environment` (`TrySuspendAsync()`, `MemoryUsageTargetLevel.Low` на Windows) / `WKWebView` (`touchBlockingOnly` на macOS/iOS) / WPE Texture на Linux; офлайн-ассеты по `aifina-ext://` из подписанного `.afpkg`; JSON-RPC мост `af-app-bridge` (MCP Apps SEP-1865 `ui://`) с возвратом фокуса `Tab` через `FlutterFocus.postMessage`.
   - **React 19 Web (`apps/aifina-web`):** все 3rd-party виджеты `RegHub` строго в **`<iframe sandbox>`** (SEP-1865); `Module Federation 2.0` разрешён **только** для first-party `configs/*`.
3. **Уровень 3 — Чистый Headless OEM SDK:** (1) прямое подключение Rust-крейтов (`aifina-core`..`aifina-stock` + `packs/ru`) с общим `UnitOfWork`; (2) полиглотные нативные биндинги **Mozilla `UniFFI`** (Python, Swift, Kotlin, Go, C#, Node.js); (3) HTTP SDK через **Microsoft `Kiota`** и **`openapi-generator >= 7.25.0`** поверх `contracts/openapi/aifina-v1.openapi.json`.

### 5.3. AI-First AX-гейт: `Studio Co-Pilot`, `crates/aifina-cli`, `aifina-dev-mcp` (12 тулов) и `AgentBench`

- **`Studio Co-Pilot` + песочница `Studio Branch` (`is_sandbox = 1`):** по промпту строит `studio/*.aifina.yaml` / `UiSchemaV2` строго по `JSON Schema 2020-12` (с `additionalProperties: false` и Poka-Yoke суффиксами `*_id`, `*_minor`, `*_date`), проверяет `PublishGatekeeper` (`allowedParents`/`allowedChildren`, `GL Balance`), публикует ревизию с откатом `< 10 мс` и синтезирует компактные `ToolDescriptor` (`<= 64` симв.).
- **Артефакты AI-First AX ([Spec v2/03 §5](../specs/v2/03-studio-managed-forms-and-3level-sdk.md)):** `llms.txt` (`<= 50 000` симв.), `llms-full.txt`, `/.well-known/api-catalog` (RFC 9727), пакеты `SKILL.md`, автогенерация `AGENTS.md` + `CLAUDE.md` командой `aifina init`, единый RFC 9457 (`application/problem+json`) с полем **`hint`** везде и `Zero-Trust Context Injection` (`tenant_id`/`org_id`/`actor_id` никогда не принимаются от LLM).
- **Единый Rust CLI (`crates/aifina-cli`):** `aifina init`, `aifina add page`, `aifina add hook`, `aifina dev` (локальный SQLite + live-reload + инспектор), `aifina check --json` (SLA `<= 2 с`: WIT + UI Schema + OpenAPI + scopes + размер бандла), `aifina test` (запуск реального `.wasm`, проверка баланса, метрики `instructionCount`, `memoryUsageKiB`, `moduleSizeKiB`), `aifina replay <doc_id>`, `aifina inspect sdk`, `aifina pack`, `aifina publish`, `aifina upgrade <from> <to> --explain`, `aifina mcp dev`.
- **Локальный `aifina-dev-mcp` (`aifina mcp dev`, stdio без авторизации) — ровно 12 тулов (`< 20`):**
  1. `aifina_search_docs` — поиск по спецификациям и рецептам SDK;
  2. `aifina_get_schema` — получение JSON Schema / DDL сущностей и слотов;
  3. `aifina_inspect_sdk` — инспекция публичных трейтов, команд и портов Rust SDK;
  4. `aifina_plan_extension` — план расширения (L1 Studio YAML vs L2A WASM vs L2B App);
  5. `aifina_validate_studio_yaml` — проверка `studio/*.aifina.yaml`, `cst_module_link` и Google CEL;
  6. `aifina_validate_ui_schema` — проверка `UiSchemaV2`, `allowedParents`/`allowedChildren` и бюджета `AXF v1`;
  7. `aifina_validate_wit` — валидация WIT-контрактов `aifina:docs@1.0.0` / `aifina:tax@1.0.0` и лимитов WASM;
  8. `aifina_check_double_entry` — проверка сбалансированности `Σ Dr == Σ Cr` и инварианта `fin_entry_seal`;
  9. `aifina_run_tests` — быстрый прогон на `SQLite :memory: STRICT` и обязательный Dual-DB прогон на живом `PG 19 FORCE RLS`;
  10. `aifina_replay_hook` — точный replay снимка документа, версий `.atcp`, хуков и курсов;
  11. `aifina_explain_error` — разбор ошибки RFC 9457 с генерацией точного `hint`;
  12. `aifina_generate_fixture` — генерация детерминированных фикстур с префиксными ULID и строковыми деньгами.
- **Бенчмарк `AiFina AgentBench`:** автоматический прогон эталонных задач L1/L2/L3 (добавить поле + слот, написать WASM-хук проведения, собрать отчёт СКД) с замером `first_pass_rate` и числа шагов исправления.

---

## 6. Верификационные гейты домена

| Инвариант ([S05](../specs/safety/01-formal-accounting-and-tax-invariants.md)) | Критерий приёмки | Автоматический гейт (`aifina-ci` / `cargo test`) |
| :--- | :--- | :--- |
| **`INV-UI-SCHEMA-PARITY`** | Один `UiSchemaV2` JSON из `aifina-studio` идентично валидируется (`allowedParents`/`allowedChildren`) и рендерится в `apps/aifina-client` (Flutter Native) и `apps/aifina-web` (React 19) при `0%` бизнес-логики в UI. | `crates/aifina-studio` (`ui_schema_roundtrip`, `proptest`) + UI parity tests |
| **`INV-STUDIO-ZERO-LOCK`** | `0` синхронных `ALTER TABLE` для `cst_record`/`cst_module_link`; фоновые индексы с `CONCURRENTLY` + `lock_timeout='2s'`; `Promote to Module` сохраняет 100% `PrefixedUlid`. | `crates/aifina-studio` (`promote_to_module_ulid_parity`) |
| **`INV-QDSL-GRAIN-AND-FLS`** | `0` копеек fan-out на `.with_child_aggregates()`, паритет `SQLite 3.54+ STRICT == PG 19 FORCE RLS`, двухногая маскировка `is_sensitive` в ГК. | `crates/aifina-analytics` (`qdsl_dual_db_parity` + `qdsl_two_leg_sensitive_mask`) |
| **`INV-WASM-FUEL-SANDBOX`** | Превышение `fuel > 10M` или `RAM > 16/64 MiB` и любые вызовы ФС/сети прерываются за `<= 15 мс` с `ROLLBACK TO SAVEPOINT sp_module_hook`; `AgentBench` зелёный. | Adversarial-сьют `crates/aifina-wasm-host` + `aifina test` + `AiFina AgentBench` |
