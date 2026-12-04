# Домен 09: Платформа расширяемости AiFina Studio, Code-First SDK 2.0 и Fluent Query DSL

> **Статус:** `Wave 2 Finalized Domain Specification`
> **Решения ADR:** [DECISIONS.md](../DECISIONS.md), [ADR-001..ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [Кластер 03](../decisions/03-metadata-ledger-and-zero-reposting.md), [ADR-058..ADR-062](../decisions/09-studio-sdk-agentools-and-ai.md), [Кластер 10](../decisions/10-ecosystem-reghub-verification-and-swarm.md).
> **Связанные спецификации:** [S01 Паритет схем и RLS](../specs/S01-database-schema-parity-and-rls-matrix.md) ([DDL-00](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md), [DDL-01](../specs/ddl/01-control-plane-and-sdk-baseline-tables.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)), [S03 Контракты](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md) ([ATCP v2 и AxiomaIR](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md), [Stateless MCP 2026-07-28 и AgenTools](../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md)), [S04 Доступ и лицензирование](../specs/S04-access-personas-sod-and-3plane-licensing.md), [S05 Инварианты и Upstream PRs](../specs/S05-formal-invariants-golden-tax-and-upstream-prs.md) ([Формальные инварианты](../specs/safety/01-formal-accounting-and-tax-invariants.md), [Upstream PR Blueprint](../specs/safety/03-upstream-packages-pr-blueprint.md)).

---

## 1. Владение модулей и топология контура расширяемости

Контур заменяет конфигуратор «1С:Предприятие 8.3 / EDT» единым конвейером `No-Code Visual Studio <-> Studio Co-Pilot <-> axioma_dev_sdk 2.0`, соблюдая изоляцию `AxiomaContractsIsolated` и закон `Zero-Workaround` ([ADR-008](../decisions/01-platform-stack-rust-and-3-contours.md), [ADR-058..062](../decisions/09-studio-sdk-agentools-and-ai.md)).

| Модуль (логическое имя -> путь) | Слой и ограничения графа | Ключевые публичные классы и таблицы (аудит `erp-sdk`) | Зона ответственности |
| :--- | :--- | :--- | :--- |
| **`packages/axioma_ir`** (`erp-sdk/contracts/axioma_ir`) | Контрактный слой (`0` зависимостей от ORM/Flutter; `contractsThirdParty`) | `AxiomaIrNode` (`sealed`), `AxiomaIrBundle`, `IrUid` (`UUIDv7`), `IrKeyLedger`, `ProCodeHookRef`, кодек `Rfc8785Jcs` | Единая модель 9 примитивов метаданных `AxiomaIR v2.0` и генерация канонической `JSON Schema 2020-12`. |
| **`packages/axioma_query_dsl`** (`erp-sdk/contracts/axioma_query_dsl` + компилятор в `packages/axioma_data`) | Декларативный AST + компиляция поверх `SemanticQuery` | `SourceQuery<TCols, TRootGrain>`, `AxiomaQueryCompiler`, `MandatorySecurityRewriter`, `QueryCostGuard` (поверх `SemanticQuery`, `MetricRegistry`, `RollupBuilder`, `SchemaIndex`) | Иммутабельный Fluent Query DSL на Dart 3 records/sealed classes без `build_runner` (`D78`); трансляция в `SQLite 3 STRICT`, `PG 19` и `aifina-olap DuckDB`. |
| **`packages/axioma_dev_sdk`** (`erp-sdk/contracts/axioma_dev_sdk` + `axioma_module_api` + `axioma_cli` + `axioma_dev_runtime`) | Комплект разработчика модулей (`Dart ^3.13.0`) | `AxiomaModuleBuilder`, `CatalogDef<T>`, `DocumentDef<TDoc, TLine>`, `AccumulationRegisterDef`, `InfoRegisterDef`, `CalculationRegisterDef`, `PostingContributor<TDoc>`, `PageDef`, `FormBuilder`, `StudioAstPatcher` (`analyzer: 13.3.0`), `FakeAxiomaContext`, `PluginContractTests` | Декларативный Code-First API (`abstract base class`), автосборка `PluginManifest`, миграций `plg_*`, хирургический AST-синк и контроль ABI через `dart_apitool`. |
| **`packages/axioma_studio`** (`modules/studio` + `CstSchemaModule` в `packages/axioma_data`) | Среда визуальной разработки и Zero-DDL рантайм | `StudioVisualCanvas`, `StudioBranch` (`OverlaySandbox`), `StudioCoPilot` (`StudioVibeAgent`), `PromoteToModuleService`, `PublishGatekeeper`, `StudioIndexManager`; таблицы `cst_*`, `studio_*` | Визуальный холст, изолированные ветки `Studio Branch` (`is_sandbox = 1`), неблокирующие индексы и 3-фазный `Promote to Module` (`cst_* -> plg_*`). |
| **`packages/axioma_dev_mcp`** (`erp-sdk/contracts/axioma_dev_mcp`) | Локальный сервер IDE (`axioma mcp serve`) | Stateless MCP `2026-07-28` (`4` ресурса `axioma://*` + `10` инструментов) | Интеграция с Cursor, Claude Code и Antigravity CLI без раздувания контекстного окна (`14 < 20` примитивов). |
| **`crates/aifina-wasm-host`** (`crates/aifina-rs/crates/aifina-wasm-host`) | Вычислительный каркас Rust (`Edition 2024`, `rustc 1.99.1`) | Хост `wasmtime` (`WASI 0.2` Component Model `axioma:hooks@2.0.0`), оболочки `crates/aifina-ffi` (`@Native` FFI) и `crates/aifina-sidecar` (`Axum 0.8` + `bwrap --unshare-net --tmpfs /run`) | Песочница горяче-устанавливаемых хуков `module_hooks.wasm`, скомпилированных из **Rust (`wasm32-wasip2` + `wit-bindgen`, НЕ `dart2wasm`)**: `fuel <= 10M`, `RAM <= 16 MiB` (до `32 MiB` для фоновых трансформаций), `epoch <= 15 мс`, `0` ФС/сети/часов на всех ОС. |
| **`axioma_plugins` + `axioma_agentools`** (`erp-sdk/packages/axioma_plugins`, `packages/axioma_agentools`) | Ядро плагинов и транзакционный L3 AI-слой | `PluginRegistry`, `CompiledRegistry`, `ActivationStore`, `EntitlementGate`, `CompatGate`, `ManifestLoader`, `PermissionEnforcement`, `ContributionDispatcher`; `AxiomaToolCoordinator` (`L3`, `213/213` векторов), `AxiomaDescriptorSynthesizer` | Активация модулей `ext_plugin_org`, диспетчеризация типизированных расширений и синтез 4-строчных `ToolDescriptor` (`<= 64` симв.). В `dep_graph_check.dart` и `dep_matrix.dart` синхронно фиксируется `expectedCorePackages = 17` (удаляя `agentools_bridge`). |

---

## 2. Единое промежуточное представление `AxiomaIR v2.0` и изоморфная проекция

### 2.1. Девять примитивов метаданных `AxiomaIR v2.0`

Пакет `contracts/axioma_ir` задаёт замкнутую иерархию `sealed class AxiomaIrNode` внутри `AxiomaIrBundle` ([ADR-058](../decisions/09-studio-sdk-agentools-and-ai.md), [ATCP v2 и AxiomaIR](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)):

| Примитив `AxiomaIR v2.0` | Узел AST | Структурный состав и семантика рантайма |
| :--- | :--- | :--- |
| **1. `Catalog`** | `CatalogSpec` | Справочники элементов/групп, `CodePolicy`, битемпоральность `temporalMode: none \| effectiveDated` поверх `TemporalRepository`, типизированные `FieldSpec`, защита ссылок `cst_ref_edges`. |
| **2. `Document`** | `DocumentSpec` + `LineCollectionSpec` | Шапка и табличные части `1:N`, нумератор `sys_doc_sequence`, состояния `DRAFT -> POSTED -> REVERSED`, декларативные правила `DeclarativePostingRule` и ссылки `ProCodeHookRef`. |
| **3. `AccumulationRegister`** | `AccumulationRegisterSpec` | Регистры накопления остатков (`balances` с закрытыми чекпоинтами `checkpointGrain: .month`) и оборотов (`turnovers`); измерения `dimensions` и ресурсы `Money`/`Quantity` (`int64`). |
| **4. `InfoRegister`** | `InfoRegisterSpec` | Периодические (`sliceLast` / `sliceFirst`) и непериодические регистры сведений на битемпоральной сетке `[valid_from, valid_to) × [tx_from, tx_to)` (прайсы, курсы, лимиты, учётная политика). |
| **5. `CalculationRegister`** | `CalculationRegisterSpec` | Регистры периодических расчётов с раздельными интервалами `actionPeriod` и `registrationPeriod`, базовыми измерениями и явным DAG вытеснения видов расчёта `displacingCalcTypes` (начисления ЗП, премии, отпуска, распределение косвенных затрат). |
| **6. `Report`** | `SemanticReportSpec` | Схема аналитического отчёта СКД 2.0: дерево `axioma_query_dsl`, метрики `MetricRegistry`, строки `rpt_definition_line` и чанковый потоковый экспорт `AifinaRsXlsxWriter` (`StreamingOoxmlWriter`, `.xlsx`). |
| **7. `Role`** | `RoleSpec` | Позитивный набор способностей `AbilityKey`, предикатов `condition_axf`, правил `SoD` (`authz_sod_rule`) и привязки к активным персонам (`0` `deny-overrides`). |
| **8. `PrintTemplate`** | `PrintTemplateSpec` | Макет `Typst 0.15.1` (`.typ`) со строгой схемой `sys.inputs`, профилем `PDF/A-2u` / `PDF/A-3u` (`#pdf.attach`) и барьером `RenderSignaturePolicyGuard`. |
| **9. `FormLayout AXF`** | `AxfPageSpec` | Декларативная адаптивная сетка `AXF v1` (`list`, `detailSplit`, `dashboard`, `.slideOver`), слоты и клиентские реактивные формулы `AxfUiExpression` (`0` произвольного JS/HTML/CSS). |

### 2.2. Двусторонняя изоморфная проекция `No-Code Visual Studio <-> Dart Builder <-> JSON Schema`

```mermaid
flowchart LR
    VS["No-Code Visual Studio (Холст AXF, Справочники, Документы)"]
    IR["AxiomaIR v2.0 (Sealed AST + RFC 8785 JCS без дефолтов)"]
    JS["JSON Schema 2020-12 (Constrained Decoding и валидация)"]
    KL["IrKeyLedger (ir_keys.json: неизменяемые UUIDv7 узлов)"]
    SDK["axioma_dev_sdk 2.0 Dart Builder + StudioAstPatcher"]
    GK["PublishGatekeeper (AXF Budget + RefLock + GL Balance + QueryCost)"]

    VS <-->|"1:1 Lossless Patch"| IR
    IR <-->|"Изоморфная проекция"| JS
    IR <--> KL
    IR <-->|"axioma studio pull / push"| SDK
    IR --> GK
```

- **Трёхуровневая лестница расширяемости (`Tier 1..3`) и безупречный round-trip без затирания кода:**
  1. **Tier 1 (Декларативный `AxiomaIR v2` + `AxfExpr`):** справочники, поля, формы `AXF`, отчёты и `DeclarativePostingRule` — 100% обратимый обмен `Visual Studio <-> Studio Co-Pilot <-> axioma_dev_sdk 2.0`, горячая публикация без пересборки хоста (`zero_ddl_cst`).
  2. **Tier 2 (Горяче-устанавливаемый `module_hooks.wasm` на WASI 0.2 Component Model):** кастомные расчётные хуки (`ProCodeHookRef`), монтируемые в уже выпущенное приложение (`Studio` / `RegHub`), собираются **исключительно из Rust (`cargo build --target wasm32-wasip2` + `wit-bindgen`)** под мир WIT `axioma:hooks/posting-contributor-sandbox@2.0.0` (`axioma:hooks@2.0.0`) — **не через `dart2wasm`**, нацеленный на браузерный WasmGC! На холсте `Visual Studio` узлы `ProCodeHookRef` отображаются как защищённые read-only блоки.
  3. **Tier 3 (Нативный Dart `axioma_dev_sdk 2.0` `PostingContributor<TDoc>`):** внутрипроцессные доменные контрибьюторы, компилируемые AOT вместе с циклом релиза хоста (first-party `conf-*` и физические модули `plg_*` после `P12.3`).
  Сериализация `AxiomaIR` в `Rfc8785Jcs` опускает дефолтные свойства, давая минимальные Git-диффы. При вызове `axioma studio pull` патчер `StudioAstPatcher` (`package:analyzer`) точечно обновляет только изменённые аргументы `CatalogDef`/`DocumentDef`/`PageDef` под `Dart ^3.13.0`, не трогая комментарии, импорты и соседние функции.
- **Замкнутая идентичность `IrKeyLedger` (`ir_keys.json`), имена `plg_<short>_<uid8>` и криптоаттестация `publishGates.attestation`:** узлы метаданных несут неизменяемый `IrUid` (`UUIDv7`) и **строго неизменяемый `kind`** (проверяемый правилом `irKeyLedgerClosure`, состояния `active | dual_write_promoting | deprecated_readonly | retired_tombstone`; `DeclarativePostingRule` задаёт явные `roundingMode`, `nuPolicy` и `taxDiffCode`, `ProCodeHookRef` — `timeoutOutcome: INFRA_RETRYABLE`, а шаги саг `ScenarioSpec` — `stepSemantics: compensable | pivot | retriable` + `compensationPeriodPolicy`). Физические таблицы промоутированных модулей получают детерминированные имена **`plg_<short>_<uid8>`** (`^plg_[a-z0-9_]{1,46}_[0-9a-f]{8}$`, **`<= 63` байт**). Публикацию контролируют 4 гейта `PublishGatekeeper`, результат которых подписывается сервером в блоке **`publishGates.attestation`** (`verifierId`, `bundleAstSha256`, `signatureEd25519`).

**Эталонная декларация модуля на `axioma_dev_sdk 2.0` (`Dart ^3.13.0`, 0 `build_runner`):**

```dart
extension type const VehicleId(Ulid value) {}

final fleetModule = AxiomaModuleBuilder(
  key: 'acme.fleet',
  version: '2.1.0',
  title: 'Учёт автопарка и путевых листов',
)
  ..catalog(CatalogDef<VehicleId>(
    key: 'vehicle',
    temporalMode: .effectiveDated,
    codePolicy: const CodePolicy.prefixed('VEH-', digits: 5),
    fields: [
      FieldDef.text('plate_no', indexed: true, required: true),
      FieldDef.decimal('winter_norm_l100km', scale: 3, required: true),
    ],
  ))
  ..register(AccumulationRegisterDef.balances(
    key: 'fuel_tank_balance',
    checkpointGrain: .month,
    dimensions: [DimDef.ref('vehicle_id', target: 'acme.fleet.vehicle')],
    resources: [ResDef.qty('liters'), ResDef.money('cost_minor')],
  ))
  ..document(DocumentDef(
    key: 'waybill',
    lines: [
      LineCollectionDef('routes', fields: [
        FieldDef.qty('distance_km', required: true),
        FieldDef.ref('cost_direction_id', target: 'core.ref_direction'),
      ]),
    ],
    posting: const ProCodeHookRef(
      hookId: 'waybill_post_v1',
      dartSymbol: 'WaybillPostingContributor',
      wasmExport: 'contribute_waybill',
      maxInstructions: 10_000_000,
    ),
    form: PageDef.detailSplit(
      slots: [SlotBind.extFields(), SlotBind.pluginTabs()],
      visibleRules: {'winter_coeff': AxfUiExpression.parse('month(doc.date) in [11,12,1,2,3]')},
    ),
  ));
```

---

## 3. Жизненный цикл без тупиков: `Zero-DDL cst_*` и `Promote to Module`

### 3.1. Мгновенные кастомные поля и смарт-объекты `cst_*` с неблокирующими индексами

Выполнение `ALTER TABLE` по клику в облачном поде PG 19 запрещено из-за `ACCESS EXCLUSIVE` блокировок соседей ([ADR-061](../decisions/09-studio-sdk-agentools-and-ai.md), [DDL-04](../specs/ddl/04-studio-ai-seams-and-configurations-tables.md)):
- Доработка системных сущностей идёт через `ExtFieldRegistry` (`ext_field_def` + колонка `ext`), а новые смарт-объекты тенанта мгновенно работают поверх предсозданных `FORCE RLS` таблиц `cst_entity_defs`, `cst_records`, `cst_lines`, `cst_reg_movements`, `cst_ref_edges` и `studio_packages`, `studio_revisions`, `studio_index_jobs` (`storage_tier = 'zero_ddl_cst'`).
- Ключевые поисковые и темпоральные поля (`org_id`, `entity_key`, `id`, `is_sandbox`, `code`, `doc_number`, `business_date`, `status`, `is_sensitive`, `valid_from`, `valid_to`, `amount_minor`) вынесены в нативные колонки с B-Tree индексами, а пользовательские реквизиты лежат в `data_json`.
- В **PostgreSQL 19.0** фильтрация сразу работает по `GIN (data_json jsonb_path_ops)`, а для полей с `indexed: true` фоновый воркер `StudioIndexManager` по очереди `studio_index_jobs` строит частичный функциональный индекс `CREATE INDEX CONCURRENTLY ... ON cst_records (org_id, entity_key, ((data_json ->> 'field')))` с барьером `SET lock_timeout = '2s'` (учитывая отсутствие B-Tree по `VIRTUAL GENERATED` в PG 18/19). В **SQLite 3 (`STRICT`)** мгновенно создаётся индекс по `json_extract(data_json, '$.field')`.

### 3.2. Детерминированная кнопка `Promote to Module` (`zero_ddl_cst -> dual_write_promoting -> plugin_physical`)

```mermaid
stateDiagram-v2
    [*] --> ZeroDdl: "Работа в cst_* (storage_tier = zero_ddl_cst, 0 ALTER TABLE)"
    ZeroDdl --> Expand: "Promote to Module -> таблицы plg_{short}_{uid8} (<= 63B) + storage_tier = dual_write_promoting"
    Expand --> Backfill: "Phase 1 Dual-Write в CommandBus -> Phase 2 Batch Backfill по 1000 строк (сохранение Ulid)"
    Backfill --> Cutover: "Phase 3 Atomic Cutover (storage_tier = plugin_physical) после сверки копеек и count(*)"
    Cutover --> [*]
```

Сервис `PromoteToModuleService` (`axioma studio promote`) генерирует из `AxiomaIrBundle` строго типизированный пакет `axioma_dev_sdk 2.0` с физическими таблицами **`plg_<short>_<uid8>`** (`<= 63` байт, `PluginMigrator` + `ZeroDowntimeSqlLint`), парными политиками PG 19 `FORCE RLS` и переносит накопленные данные онлайн через персистентное состояние **`dual_write_promoting`** (`Dual-Write` -> батчевый бэкфилл со **100% сохранением первичных `Ulid`** и всех ссылок `fin_journal_entry` / `cst_ref_edges` -> атомарное переключение `storage_tier = 'plugin_physical'`).

---

## 4. Убийца псевдо-SQL 1С — типобезопасный `axioma_query_dsl`

### 4.1. Иммутабельный Fluent DSL без кодогенерации (`D78`), срезы регистров и `.withChildAggregates()`

Пакет `contracts/axioma_query_dsl` использует Dart 3 records, extension types и sealed classes без `build_runner` (`D78`) и полностью исключает сырой SQL в модулях (`AxiomaNoRawSql`, `AxiomaAnalyticsOnlySemanticQuery`, [ADR-060](../decisions/09-studio-sdk-agentools-and-ai.md)):

- **Виртуальные срезы регистров первого класса:**
  - `.sliceLast(asOf)` / `.sliceFirst(period)` и коррелированный `.joinAsOfEach(reg, onDate: (row) => row.businessDate)` (честный битемпоральный срез на дату каждого документа вместо единого `СрезПоследних(&КонецПериода)` 1С);
  - `.balanceAndTurnovers(period)` (наряду с `.balances(at:)` и `.turnovers(period:)` и `GlRegister.trialBalance(...)`), раскрываемые компилятором в `UNION ALL` закрытого месячного чекпоинта `reg_*_checkpoints` и дельта-движений `reg_*_movements` с отсечкой нулей `HAVING` — без горячих таблиц текущих итогов 1С, блокирующих параллельное проведение.
- **Вложенная агрегация в стиле Malloy `.withChildAggregates()` (1 SQL-проход без fan-out):** в типе `SourceQuery<TCols, TRootGrain>` плоский `JOIN` коллекций `1:N` статически запрещён. Каждая табличная часть подключается через `.withChildAggregates(...)` и изолируется компилятором в предагрегированный CTE `WITH "__agg_<branch>" AS (SELECT org_id, document_id, SUM(...) ... GROUP BY org_id, document_id)` до `LEFT JOIN` с шапкой (`1:1`), устраняя удвоение сумм шапки (chasm trap) и ручные `ВТ ИНДЕКСИРОВАТЬ ПО`:

```dart
final reportQuery = PurchaseDoc.query(period: period)
    .joinOne(WarehouseStockReg.balanceAndTurnovers(period),
        on: (doc, bal) => doc.warehouseId.eq(bal.warehouseId))
    .joinOne(FxRateInfoReg.sliceLast(asOf),
        on: (doc, fx) => doc.currency.eq(fx.currencyCode))
    .withChildAggregates(PurchaseDoc.goodsLines,
        measures: (agg, l) => (goodsMinor: agg.sumMoney(l.amount)))
    .withChildAggregates(PurchaseDoc.freightLines,
        measures: (agg, f) => (freightMinor: agg.sumMoney(f.amount)));
```

### 4.2. Автоматическое протаскивание `FORCE RLS` и `is_sensitive` FLS и 3 целевых диалекта

```mermaid
flowchart TD
    Q["AST axioma_query_dsl (TRootGrain + изолированные CTE __agg_*)"]
    S["MandatorySecurityRewriter: org_id + is_sandbox + is_sensitive FLS (на обе ноги ГК Дт и Кт)"]
    C["QueryCostGuard: валидация покрытия SchemaIndex с лидирующим org_id"]
    T1["SQLite 3 STRICT (WAL, ?1..?N, INTEGER копейки)"]
    T2["PG 19 ($1..$N, COLLATE C, парный FORCE RLS InitPlan)"]
    T3["aifina-olap DuckDB (векторный скан Arrow/Parquet закрытых периодов + горячая дельта)"]

    Q --> S --> C --> T1 & T2 & T3
```

1. **Прозрачная инжекция безопасности:** `MandatorySecurityRewriter` врезает `org_id = :__ctx_org_id`, `is_sandbox = :__ctx_sandbox` и предикат `is_sensitive` во все `FROM` и CTE. На проводках Главной книги фильтр `is_sensitive` отсекает **всю проводку целиком (обе корреспондирующие ноги Дт и Кт)** до агрегации, исключая вычисление зарплаты вычитанием из оборота счетов `20/26`, а закрытые правами поля FLS проецируются в `NULL`. Барьер `QueryCostGuard` блокирует запросы без покрывающего `SchemaIndex` (`ERR_QUERY_MISSING_INDEX`).
2. **Трансляция в 3 движка:** единый AST компилируется без правок кода в **`SQLite 3 STRICT`**, **`PG 19`** и аналитический контур **`aifina-olap DuckDB`** (`crates/aifina-olap`, [ADR-002](../decisions/01-platform-stack-rust-and-3-contours.md), сшивающий колоночные Parquet/Arrow срезы закрытых периодов холдингов `> 10–50 млн` строк с горячей дельтой открытого месяца).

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

## 5. Расширяемость без `&Вместо`, `aifina-wasm-host`, `Studio Co-Pilot` и `axioma_dev_mcp`

### 5.1. Типизированные события жизненного цикла и песочница `aifina-wasm-host` (WASI 0.2)

Перехваты `&Вместо` (1С) и `_inherit` (Odoo) запрещены ([ADR-058](../decisions/09-studio-sdk-agentools-and-ai.md), [ADR-059](../decisions/09-studio-sdk-agentools-and-ai.md)). Расширения используют только 4 типизированных контракта:
1. **`beforeValidate`** — чистая предвалидация и расчёт производных полей черновика до открытия пишущей транзакции БД.
2. **`augmentPostingLines`** — двухфазный `PostingContributor` (пакетный `prefetch` с **`0` N+1 SQL** + детерминированный `contribute`): `SAVEPOINT sp_module_hook` защищает пулированное соединение, а при любом нарушении `Σ debit == Σ credit`, превышении `fuel` или панике хука **откатывается вся транзакция проведения документа целиком (`ROLLBACK`, без частичного коммита документа без движений расширения)** с кодом `timeoutOutcome = INFRA_RETRYABLE`.
3. **`afterCommit`** (`AfterCommittedEvent`) — внешние вызовы и вебхуки строго за пределами транзакции БД через `DurableJobStorage` (`Transactional Outbox`) + `Circuit Breaker`.
4. **`augmentsForm`** — декларативный вклад в слоты `AXF v1` (`#ext_fields`, `#plugin_tabs`, `header.actions`, `.slideOver`) на выражениях `AxfUiExpression` в рамках `AXF 2D Composition Budget`.

**Рантайм `crates/aifina-wasm-host` (`wasmtime`, WASI 0.2 Component Model `axioma:hooks@2.0.0`, сборка хуков `cargo build --target wasm32-wasip2` + `wit-bindgen`, `0` `dart2wasm`):** работает идентично на Windows, macOS и Linux через `@Native` FFI (`libaifina_rs` в рабочем `Isolate` с `catch_unwind`) и в Cloud через `aifina-sidecar` под `bwrap --unshare-net --tmpfs /run`. Жёсткие квоты: **`fuel <= 10 000 000` инструкций** (`consume_fuel` + `epoch_interruption <= 15 мс`), потолок линейной памяти **`RAM <= 16 MiB`** для синхронного `module_hooks.wasm` (до `32 MiB` для фоновых трансформаций `RegHub`), **`0` доступа к ФС, сокетам сети и системным часам**, обмен строго с `int64` копейками (`0` `f64`).

| Параметр изоляции `aifina-wasm-host` | Контур `Standalone Desktop` / `On-Prem` (`aifina-ffi`) | Контур `Cloud SaaS` (`aifina-sidecar`) | Поведение при нарушении лимита |
| :--- | :--- | :--- | :--- |
| **Лимит инструкций (`fuel`)** | `<= 10 000 000` инструкций на хук документа | `<= 10 000 000` инструкций на хук документа | Ловушка `Trap::OutOfFuel` -> `ROLLBACK TO SAVEPOINT sp_module_hook` + `PluginHookFuelExceeded` |
| **Линейная память (`RAM`)** | `StoreLimits <= 32 MiB` (`16 MiB` синхронный хук) | `StoreLimits <= 32 MiB` + cgroup v2 memory cap | Отказ `memory.grow` -> безопасный откат `SAVEPOINT` без падения процесса хоста |
| **ФС, сеть, часы и энтропия** | `0` импортов WASI FS/Sockets/Clocks/Random | `0` импортов WASI + `bwrap --unshare-net --tmpfs /run` | Отказ линковки модуля ещё на стадии валидации `CompatGate` / `RegHub` |
| **Формат сумм на границе ABI** | Канонический JCS-буфер со знаковыми `int64` копейками | Канонический JCS-буфер со знаковыми `int64` копейками | Любое поле `float` или нарушение `Σ debit == Σ credit` отклоняется ядром `axioma_finance` |

### 5.2. AI-конструктор `Studio Co-Pilot` (`Studio Branch`) и локальный `axioma_dev_mcp` (10 инструментов)

- **`Studio Co-Pilot` (`StudioVibeAgent`) + песочница `Studio Branch` (`OverlaySandbox`):** по текстовому промпту строит `AxiomaIR` строго в рамках `JSON Schema 2020-12` внутри изолированной ветки `is_sandbox = 1` (`0` мутаций боевой ГК), проверяет `PublishGatekeeper`, показывает превью формы `AXF` и тестовых проводок Дт/Кт, публикует ревизию с откатом `< 10 мс` и синтезирует 4-строчные `ToolDescriptor` (`<= 64` симв.) через `AxiomaDescriptorSynthesizer` в `axioma_agentools` ([Stateless MCP 2026-07-28](../specs/contracts/04-stateless-mcp-2026-07-28-and-agentools-catalog.md)).
- **`axioma_dev_mcp` для Cursor / Claude Code / Antigravity CLI:** экспортирует **4 ресурса** (`axioma://sdk/docs/{topic}`, `axioma://core/catalog-and-slots`, `axioma://workspace/ir-snapshot`, `axioma://playground/last-error`) и ровно **10 инструментов**:
  1. `list_core_entities` — поиск базовых/модульных сущностей, ключей `Ulid` и измерений регистров;
  2. `inspect_extension_slots` — слоты системного экрана и свободный остаток `AXF 2D Budget`;
  3. `scaffold_catalog` — генерация `CatalogDef<T>`, форм `PageDef` и `UUIDv7` в `ir_keys.json`;
  4. `scaffold_document` — генерация `DocumentDef`, `PostingContributor` (`prefetch`+`contribute`), `.typ` макета и теста;
  5. `validate_axf_budget` — статическая проверка экранов и `AxfUiExpression` в `AxfCompiler`;
  6. `explain_query_plan` — компиляция `axioma_query_dsl` в `SQLite 3 STRICT` / `PG 19` / `DuckDB`, проверка `QueryCostGuard` и `EXPLAIN`;
  7. `preview_typst_print` — рендер `.typ` через `aifina-render` (`Typst 0.15.1` FFI, `< 30 мс`) с выдачей ошибок строк;
  8. `sync_studio_ir` — хирургический AST-синк `pull / push_dry_run` через `StudioAstPatcher`;
  9. `run_contract_tests` — быстрый итеративный прогон `PluginContractTests` на `SQLite :memory:` (`STRICT`) за `150–450 мс` при редактировании, и **обязательное прохождение на обоих движках (`SQLite :memory:` + живой `PostgreSQL 19 FORCE RLS` под ролью `axioma_app`)** перед сборкой/публикацией пакета;
  10. `verify_release_compat` — проверка семантического ABI в `dart_apitool`, `ZeroDowntimeSqlLint` и бюджета WASM.

---

## 6. Верификационные гейты домена

| Инвариант ([S05](../specs/safety/01-formal-accounting-and-tax-invariants.md)) | Критерий приёмки | Автоматический гейт |
| :--- | :--- | :--- |
| **`INV-IR-ROUNDTRIP`** | Цикл `SDK 2.0 <-> AxiomaIR JCS <-> Visual Studio` идемпотентен, сохраняет комментарии, `ir_keys.json` и `ProCodeHookRef`. | `ir_roundtrip_ast_patcher_test.dart` (`kiri_check`) |
| **`INV-STUDIO-ZERO-LOCK`** | `0` синхронных `ALTER TABLE` для `cst_*`; фоновые индексы с `CONCURRENTLY` + `lock_timeout='2s'`; `Promote to Module` сохраняет 100% `Ulid`. | Нагрузочный и миграционный тест `promote_to_module_ulid_test.dart` |
| **`INV-QDSL-GRAIN-AND-FLS`** | `0` копеек fan-out на `.withChildAggregates()`, паритет `SQLite STRICT == PG 19 == DuckDB`, двухногая маскировка `is_sensitive` в ГК. | Трёхдиалектный тест + `qdsl_two_leg_sensitive_mask_test.dart` |
| **`INV-WASM-FUEL-SANDBOX`** | Превышение `fuel > 10M` или `RAM > 32 MiB` и любые вызовы ФС/сети прерываются за `<= 15 мс` с `ROLLBACK TO SAVEPOINT sp_module_hook`. | Adversarial-сьют `crates/aifina-wasm-host` |
