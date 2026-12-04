# Кластер решений 09: Платформа расширяемости AiFina Studio, Code-First SDK 2.0, Fluent Query DSL, ядро AgenTools L3 и AI-Native Бухгалтерия (ADR-058 .. ADR-065)

> **Статус документа:** `Finalized Architecture Decisions (Session 2)`
> **Охват развилок и коллизий:** `DF-20`, `DF-21`, `DF-22`, `DF-23`, `C-01`, `C-03`, `C-06`, `C-16`, `C-21`, `C-22`, `C-23`, `C-24`.
> **Первичные источники:** отчёты Deep Research `#16` (`AiFina Studio`, `AxiomaIR`, `axioma_dev_sdk 2.0`, `axioma_query_dsl`), `#17` (`axioma_agentools` L3, `ScenarioRunner`, `ConfirmationService`), `#12` (Stateless MCP `2026-07-28`, 5 AI-агентов учёта, XPIA-защита, `ControLLM`, Air-Gap AI Pack) и ревизия исходников `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2 `erp-sdk`, §3 `agenthub`, §4 `packages/agentools`).
> **Связанные спецификации:** `plan/04-AI-MCP-UX-AND-EXTENSIBILITY.md`, `plan/DECISIONS.md`, `plan/specs/S01..S05`.

---

## ADR-058: Двунаправленное представление AxiomaIR v2.0 (Visual Studio ↔ AI Vibe-Builder ↔ Code-First SDK и изолированные WASM-хуки)

### Status
Accepted

### Context
В классической платформе «1С:Предприятие 8.3» и проприетарных low-code конструкторах существует фундаментальный разрыв (`DF-21`, `C-23`) между визуальной настройкой в браузере, генерацией доработок ИИ-агентом и профессиональной разработкой модулей в Git:
1. В 1С дерево метаданных распадается на тысячи многословных XML-файлов, перехваты расширений (`&Перед`, `&После`, `&Вместо`) разделяют адресное пространство процесса с ядром и тихо ломают баланс проводок при налоговых апгрейдах, а EDT требует 8–16+ ГБ ОЗУ.
2. В западных No-Code системах (Appsmith, ранний Retool) сериализация пиксельных координат холста и дефолтных свойств виджетов делает невозможным двусторонний обмен с кодом разработчика, а открытие сложного модуля в визуальном редакторе затирает ручную бизнес-логику.
3. Платформе AiFina 2.0 необходим единый канонический язык описания прикладных решений, который одинаково обслуживает визуальный холст `AiFina Studio`, синтез ИИ-конструктора `StudioVibeAgent` и строго типизированный код `axioma_dev_sdk 2.0`, гарантируя детерминированную изоляцию синхронных программных хуков проведения.

### Decision
1. **Единый пакет `contracts/axioma_ir` (`[UPSTREAM PR]` в `erp-sdk`) и трёхуровневая лестница расширяемости (`Tier 1..3`):**
   - **Уровень 1 — Декларативное ядро `AxiomaIR v2.0` + `AxfExpr` (100% lossless round-trip `Visual Studio ↔ AI Vibe-Builder ↔ Fluent Dart SDK`, горячая установка без компиляции):** замкнутая иерархия `sealed class AxiomaIrNode` (`AxiomaIrBundle`, `CatalogSpec`, `DocumentSpec`, `LineCollectionSpec`, `FieldSpec`, `RegisterSpec`, `AxfPageSpec`, `SemanticReportSpec`, `ScenarioSpec`, `DeclarativePostingRule`). Все клиентские условия видимости, обязательности и формулы значений по умолчанию записываются исключительно на безопасном типизированном AST `AxfUiExpression` / `AxfExpr` из `axioma_utils` (`src/expr/ui_expression.dart`, `0` произвольного JS/eval). При сериализации в JSON опускаются значения по умолчанию, а ключи канонизируются по `Rfc8785Jcs` (`ADR-003`), минимизируя диффы в Git и расход контекста LLM.
   - **Уровень 2 — Горяче-устанавливаемые изолированные WASM-хуки (`ProCodeHookRef` → `module_hooks.wasm`, сборка из Rust под `wasm32-wasip2`):** нетривиальная расчётная логика сторонних доработок `AiFina Studio` и модулей `RegHub` (распределение доставки с остатком в копейку, кастомные кросс-документные валидаторы), монтируемая на лету в уже выпущенный бинарник AiFina без его пересборки, компилируется **исключительно из Rust (`cargo build --target wasm32-wasip2` + `wit-bindgen`)** под интерфейс Component Model WIT **`axioma:hooks/posting-contributor-sandbox@2.0.0`** (`axioma:hooks@2.0.0`) в артефакт `module_hooks.wasm` (**НЕ через `dart2wasm`**, который ориентирован на браузерный WasmGC и JS-импорты, а не на линейную память автономного WASI 0.2 Component Model!) и отражается в `AxiomaIR` неизменяемой ссылкой `ProCodeHookRef` (`hookUid`, `hookId`, `dartSymbol`, `wasmExport`, `wasiWorld`, `sha256Wasm`, `maxInstructions`). В браузерном `AiFina Studio` такой узел рендерится как защищённый read-only блок: бизнес-аналитик свободно добавляет поля `FieldSpec`, вкладки `AXF` или макеты `Typst`, но физически не может повредить алгоритм разработчика.
   - **Уровень 3 — Нативные Dart-контрибьюторы `axioma_dev_sdk 2.0` (`PostingContributor<TDoc>`, цикл релиза хоста):** полнофункциональные внутрипроцессные модули на чистом `Dart ^3.13.0`, компилируемые AOT в состав релиза хост-приложения (типовые first-party конфигурации `conf-*` и выделенные корпоративные модули после `P12.3 Promote to Code Module` `plg_*`), благодаря чему разработчику и ИИ-агенту заранее очевидна граница между горячей установкой (`Tier 1` / `Tier 2`) и перевыпуском бинарного хоста (`Tier 3`).
2. **Детерминированное исполнение `module_hooks.wasm` внутри `aifina-wasm-host` и `SAVEPOINT`:**
   - Синхронный `PostingContributor` стороннего или кастомного модуля исполняется внутри крейта `crates/aifina-wasm-host` (`ADR-002`, `WASI 0.2` на `wasmtime`) без доступа к сети, часам и ФС с жёстким бюджетом **`<= 10 000 000` WASM-инструкций (`consume_fuel`)**, лимитом линейной памяти **`<= 16 MiB`** и таймером `epoch_interruption` (`<= 15 мс`).
   - Вызов хука и запись сформированных им движений оборачиваются ядром `CommandBus` в SQL `SAVEPOINT sp_module_hook`: при превышении лимита `10M` инструкций, панике или нарушении баланса проводок СУБД мгновенно исполняет `ROLLBACK TO SAVEPOINT sp_module_hook` без обрыва соединения, без зависания воркера и без удержания строковых блокировок базового документа (например, банковской выписки). Внешние интеграционные подписки (`AfterCommittedEvent`) выносятся строго за пределы транзакции в `DurableJobStorage` (`Transactional Outbox`) с `Circuit Breaker`.
3. **Реестр идентичности `IrKeyLedger` (`ir_keys.json` на `UUIDv7`) и хирургический `StudioAstPatcher` в `axioma_cli`:**
   - Каждому узлу `AxiomaIR` (`catalog`, `document`, `field`, `line_collection`, `register`, `page`, `slot`, `action`) при создании присваивается неизменяемый `IrUid` (`UUIDv7`), фиксируемый в `ir_keys.json` (`IrKeyLedger`, паттерн ServiceNow `keys.ts`). Переименование программного ключа поля в Dart при сохранении `IrUid` распознаётся как безопасный `RENAME` без потери данных; удаление декларации из кода при наличии `IrUid` в `ir_keys.json` распознаётся как намеренный `DELETE`, проверяется по графу ссылок `cst_ref_edges` (`is_posted_lock = 1`) и вместо разрушительного `DROP` переводит реквизит/сущность в `deprecated_readonly`. *(При этом физические PK строк в БД остаются 26-символьными `Ulid` по `ADR-004`.)*
   - В пакет `contracts/axioma_cli` добавляется `StudioAstPatcher` на базе официального `package:analyzer`: команда `axioma studio pull` не переписывает `.dart`-файлы целиком, а находит в AST целевые вызовы `CatalogDef`, `DocumentDef`, `PageDef`, патчит только изменённые аргументы декларативного ядра и форматирует узел под `Dart ^3.13.0`, сохраняя все комментарии, импорты и соседний код.
4. **Четыре обязательных инвариантных гейта публикации (`PublishGatekeeper`):** ни один пакет `AxiomaIrBundle` не может быть смонтирован в песочницу или опубликован без прохождения: (1) `AXF 2D Composition Budget` (`AxfCompiler`), (2) `Reference Lock Gate` (`cst_ref_edges`), (3) `GL Balance Gate` (`Σ debit == Σ credit` в `Money`), (4) `QueryCostGuard` (покрытие предикатов индексами с лидирующим `org_id`).

```mermaid
flowchart LR
    subgraph Studio["AiFina Studio (In-App: Аналитик и Внедренец)"]
        VC["Visual Canvas (Формы, Таблицы, Документы)"]
        VB["StudioVibeAgent (Plan -> Constrained Act)"]
    end

    subgraph CoreIR["Единое ядро AxiomaIR v2.0 (contracts/axioma_ir)"]
        IR["AxiomaIrBundle (Sealed Dart AST + RFC 8785 JCS)"]
        KEYS["IrKeyLedger (ir_keys.json: стабильные UUIDv7 узлов)"]
        GATES["PublishGatekeeper (AXF Budget + Ref Lock + GL Balance + QueryCost)"]
    end

    subgraph ProCode["Code-First Контур (IDE + Git: Tier 2 Rust WASI 0.2 и Tier 3 Dart AOT)"]
        SDK["axioma_dev_sdk 2.0 (Dart ^3.13.0 Метаданные + Tier 3 PostingContributor)"]
        PATCH["axioma_cli: StudioAstPatcher (AST-синк без затирания кода)"]
        WASM["Tier 2: Rust wasm32-wasip2 -> module_hooks.wasm (<= 10M инстр., <= 16 MiB)"]
    end

    subgraph Runtime["Исполняемый хост AiFina (PG 19 / SQLite WAL)"]
        HOST["CommandBus + SAVEPOINT + aifina-wasm-host (WASI 0.2)"]
    end

    VC <-->|"Lossless Patch"| IR
    VB -->|"JSON Schema 2020-12"| IR
    IR <--> KEYS
    IR <-->|"pull / push"| PATCH <--> SDK
    WASM -->|"ProCodeHookRef"| IR
    IR --> GATES --> HOST
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2): `contracts/axioma_cli` уже зависит от `analyzer: 13.3.0`, `axioma_contracts` и `axioma_module_api` (`ModuleArtifact`, `AxiomaCli`); `packages/axioma_utils` экспортирует `AxfUiExpression` (`src/expr/ui_expression.dart`); `packages/axioma_ui` экспортирует `AxfCompiler` и `CompiledAxf`; `contracts/axioma_contracts` изолирован от Flutter и ORM (`AxiomaContractsIsolated`).
- Новый контрактный пакет `contracts/axioma_ir` подчиняется правилу `contractsThirdParty` в `tools/dep_graph_check` (0 зависимостей от `axioma_core`, `axioma_data` или `flutter`).

### Rejected Alternatives
- **Прямая сериализация визуального холста в JSON с пиксельными координатами (подход Appsmith / старого Retool):** отвергнута — ломает адаптивную сетку `AXF v1`, порождает нечитаемые Git-диффы и исключает редактирование экранов программистом в IDE.
- **Перехват методов ядра через директивы `&Перед / &После / &Вместо` (1С `.cfe`) или `_inherit` (Odoo) внутри Dart VM:** отвергнут — нарушает память хоста, не позволяет прервать бесконечный цикл стороннего кода и ломает автоматические обновления `.atcp`.
- **Использование экспериментальных Dart Macros:** отвергнуто — работа над макросами в Dart SDK бессрочно остановлена; вся метаинформация извлекается детерминированно через reified generics, `hook/build.dart` и `axioma_cli`.

### Affected Modules & Phases
- **Модули:** `erp-sdk/contracts/axioma_ir` (`[UPSTREAM PR]`), `erp-sdk/contracts/axioma_cli` (`StudioAstPatcher`, `IrKeyLedger`), `crates/aifina-rs/crates/aifina-wasm-host`, `modules/studio`.
- **Фазы:** `Phase 00` (`contracts/axioma_ir`, `StudioAstPatcher`), `Phase 01` (`aifina-wasm-host`), `Phase 07` (`AiFina Studio` и `StudioVibeAgent`), `Phase 12` (`RegHub`).

---

## ADR-059: Строго типизированный Code-First axioma_dev_sdk 2.0 на Dart ^3.13.0 и локальный IDE-сервер axioma_dev_mcp

### Status
Accepted

### Context
Ревизия текущего `contracts/axioma_dev_sdk` и эталонного плагина `examples/example_plugin` (`ExamplePlugin extends AxiomaPlugin`) выявила критический дефицит эргономики разработчика (`C-23`, `DF-21`): сейчас автор модуля вынужден вручную дублировать строковый YAML-манифест под `ModuleManifestParser`, регистрировать команды с нетипизированным `Object? payload` и вручную описывать JSON-схемы MCP-инструментов. При этом в современных агентских IDE (Cursor, Antigravity, Claude Code) подключение раздутых MCP-серверов (>20 шумных тулов) или устаревшей документации из весов LLM приводит к галлюцинациям сигнатур SDK.

### Decision
1. **Единый декларативный Code-First API `axioma_dev_sdk 2.0` на `Dart ^3.13.0` (`[UPSTREAM PR]` в `contracts/axioma_dev_sdk` и `contracts/axioma_module_api`):**
   - Используются стабильные возможности `Dart ^3.13.0`: первичные конструкторы неизменяемых моделей, zero-cost идентификаторы `extension type const VehicleId(Ulid value)` и контекстные сокращения перечислений (`.effectiveDated`, `.month`), при полном запрете `build_runner` в горячем цикле (`D78`).
   - Утверждается канонический набор публичных конструкторов, служащих **единственным источником истины** модуля:
     - `AxiomaModuleBuilder(key:, version:, title:)` с методами `..permissions(...)`, `..catalog(...)`, `..register(...)`, `..document(...)`, `..page(...)`, `..slot(...)`, `..report(...)`, `..scenario(...)` — автоматически компилирует `AxiomaIrBundle`, валидный `PluginManifest` (`manifest.yaml` v2), `ir_keys.json` и `PluginSchemaMigration` (`plg_<key>_*`).
     - `CatalogDef<T>` — описание справочников (включая битемпоральный `temporalMode: .effectiveDated` поверх `TemporalRepository`), политики кодов `CodePolicy`, прав `CrudPerms` и типизированных реквизитов (`.text`, `.qty`, `.money`, `.decimal`, `.boolean`, `.ref`).
     - `AccumulationRegisterDef` (`.balances` и `.turnovers`) — декларация регистров накопления остатков и оборотов с измерениями (`dimensions`), ресурсами (`resources` в `Money`/`Quantity`) и шагом чекпоинтов (`checkpointGrain: .month`).
     - `DocumentDef<TDoc, TLine>` и `DocumentDef.composite<TDoc>` + `PostingContributor<TDoc>` + `TypstTemplateDef<TDoc>` — описание первичных документов, нумератора, табличных частей и двухстадийного проведения: обязательная декларативная стадия `prefetch` предзагружает срезы справочников и остатки регистров одним батчем (**`0` N+1 SQL-запросов внутри `contribute`!**), а стадия `contribute` формирует движения регистров и проводки ГК с автоматической проверкой `Σ debit == Σ credit` и `PeriodCloseService`.
     - `PageDef` (`detailSplit`, `list`, `dashboard`), `FormBuilder<TDoc>`, `TableBuilder<TDoc>` и `ActionBuilder<TTarget, TInput, TOut>` — единое дерево UI-схемы (по образцу Filament v5 Schema, но строго компилируемое в `AXF v1` без произвольного HTML/CSS): клиентские реактивные правила видимости `.visibleWhen(...)` исполняются на `AxfUiExpression` без серверных колбэков в колонках, а вспомогательные действия открываются боковой шторкой `.slideOver(...)` без каскада модальных окон.
     - Каждый зарегистрированный `CatalogDef`, `DocumentDef` и `ActionBuilder` автоматически порождает типизированный `CommandSpec<P, R>` для `CommandRegistry` и 4-строчный `ToolDescriptor` для `axioma_agentools`.
2. **Локальный MCP-сервер разработчика `axioma_dev_mcp` (Stateless MCP `2026-07-28`, ровно 4 ресурса и 10 инструментов):**
   - Чтобы удерживать точность планирования агентских IDE на максимуме (порог `< 20` активных примитивов), пакет `contracts/axioma_dev_mcp` (`axioma mcp serve`) экспортирует строго ортогональный набор:
     - **4 ресурса (`resources/read`):**
       1. `axioma://sdk/docs/{topic}` — документация и эталонные примеры, извлекаемые напрямую из установленной в `pubspec.lock` версии `axioma_dev_sdk` (`0` рассинхрона версий);
       2. `axioma://core/catalog-and-slots` — реестр всех доступных для ссылок сущностей ядра, субсчетов `RsbuAccounts`, событий `EventType` и разрешённых UI-слотов (`#plugin_tabs`, `#ext_fields`, `header.actions`);
       3. `axioma://workspace/ir-snapshot` — живой скомпилированный `AxiomaIrBundle` и `ir_keys.json` текущего пакета;
       4. `axioma://playground/last-error` — последний отказ PDP (`DecisionTrace`), нарушение баланса проводки или стек-трейс из локального стенда `DevPlayground`.
     - **10 инструментов (`tools/call`):**
       1. `list_core_entities` — поиск базовых и подключённых справочников/документов/регистров с точными Dart-типами `Ulid` и полями;
       2. `inspect_extension_slots` — инспекция доступных слотов системного экрана и свободного остатка 2D-бюджета `AXF`;
       3. `scaffold_catalog` — генерация `CatalogDef<T>`, экрана списка/карточки и регистрация `UUIDv7` в `ir_keys.json`;
       4. `scaffold_document` — генерация `DocumentDef` с ТЧ, `PostingContributor`, макетом `.typ` и контрактным тестом;
       5. `validate_axf_budget` — компиляция экранов модуля через `AxfCompiler` с проверкой лимитов композиции до запуска UI;
       6. `explain_query_plan` — компиляция выражения `axioma_query_dsl` в SQL (PG 19 + SQLite), запуск `QueryCostGuard` и возврат `EXPLAIN QUERY PLAN`;
       7. `preview_typst_print` — проверка вёрстки `.typ` шаблона через `aifina-render` с выдачей строк ошибок;
       8. `sync_studio_ir` — двусторонний синк (`pull` / `push --dry-run`) через `StudioAstPatcher`;
       9. `run_contract_tests` — быстрый итеративный прогон контрактного и балансового тест-сьюта модуля на `SQLite :memory:` (`STRICT`) за `< 500 мс` во время правки кода, и **обязательный блокирующий двухбазовый гейт (`SQLite :memory:` + живой `PostgreSQL 19 FORCE RLS` под ролью `axioma_app`)** перед упаковкой или публикацией любого пакета расширения;
       10. `verify_release_compat` — семантический ABI-дифф через `dart_apitool 0.23.2` против прошлой версии и проверка миграций `ZeroDowntimeSqlLint`.
3. **Мгновенный цикл `axioma_cli 2.0` + `DevPlayground`:** `axioma create module <plg_key>` сразу создаёт `AGENTS.md`, `CLAUDE.md`, `.mcp.json` и шаблон крейта Rust-хука (`wasm32-wasip2` + `wit-bindgen`); `axioma dev` поднимает Flutter-стенд с переключением активных персон (`Owner` / `Chief Accountant`) в 1 клик поверх расширенного `FakeAxiomaContext`; `axioma test` выполняет быстрый `PluginContractTests` на `SQLite :memory:` за `150–350 мс`, а `axioma test --release-gate` (вызываемый автоматически перед `axioma build` / `publish`) прогоняет идентичный сьют на **обоих движках (`SQLite :memory:` и `PostgreSQL 19 FORCE RLS`)**.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2): `contracts/axioma_dev_sdk` уже реэкспортирует `axioma_cli`, `axioma_contracts`, `axioma_dev_runtime` (`FakeAxiomaContext`, `PluginContractTests`, `PluginContractReport`) и `axioma_module_api` (`PluginManifest`, `ModuleManifestParser`, `AxiomaPlugin`, `ModuleRegistration`). В `packages/axioma_core` живыми контрактами являются `CommandSpec<P, R>`, `CommandRegistry`, `AxfActionBinding` и `McpToolBinding`.
- Все классы расширения в `axioma_module_api` маркируются модификатором `abstract base class` (разрешён только `extends`, запрещён `implements`), что защищает бинарную и поведенческую совместимость при минорных апгрейдах SDK.

### Rejected Alternatives
- **Сохранение ручного редактирования `manifest.yaml` и `Object?` хендлеров команд:** отвергнуто из-за рассинхронизации схем между UI, `CommandBus` и MCP.
- **Серверные замыкания на Dart внутри колонок таблиц (антипаттерн stateful closures в раннем Filament):** отвергнуто — разрушает stateless-рендеринг `AXF` и порождает N+1 запросы к БД.
- **Экспорт всех 128+ доменных тулов в `axioma_dev_mcp`:** отвергнут — деградирует выбор инструмента кодовыми агентами в IDE.

### Affected Modules & Phases
- **Модули:** `erp-sdk/contracts/axioma_dev_sdk`, `erp-sdk/contracts/axioma_module_api`, `erp-sdk/contracts/axioma_dev_runtime`, `erp-sdk/contracts/axioma_cli`, `erp-sdk/contracts/axioma_dev_mcp` (`[UPSTREAM PR]`).
- **Фазы:** `Phase 00` (ядро билдеров `axioma_dev_sdk 2.0` и `PluginContractTests`), `Phase 07` (связка со `Studio`), `Phase 08` (`axioma_dev_mcp`), `Phase 12` (портал партнёров `RegHub`).

---

## ADR-060: Типизированный Fluent Query & Register DSL (axioma_query_dsl → AxiomaQueryCompiler) взамен псевдо-SQL 1С

### Status
Accepted

### Context
В «1С:Предприятие 8.3» и даже в «1С:Элемент» аналитика и выборки строятся на строковом кириллическом псевдо-SQL с ручными временными таблицами (`ВЫБРАТЬ ... ПОМЕСТИТЬ ВТ ... ИНДЕКСИРОВАТЬ ПО`) и виртуальной таблицей `СрезПоследних(&Дата)` (`DF-22`, `C-23`). Это порождает четыре системных класса дефектов:
1. Опечатки в именах полей и несовпадение типов не ловятся компилятором до рантайма, а пропущенный `ИНДЕКСИРОВАТЬ ПО` вешает СУБД полным сканированием.
2. `СрезПоследних(&КонецПериода)` берёт единый срез на дату отчёта вместо даты каждого первичного документа в соединении.
3. При плоском `LEFT JOIN` шапки документа с двумя табличными частями (`Товары` + `Услуги`) возникает тихое декартово удвоение сумм (**fan-out / chasm trap**), завышающее выручку и доставку без единой ошибки SQL.
4. Разрешение сырого SQL или прямого доступа к таблицам сторонним модулям привело бы к обходу `PDP` и косвенной утечке зарплатной тайны (`is_sensitive = true` на счёте `70`) через корреспондирующие обороты затратных счетов (`20/26/44`).

### Decision
1. **Контрактный пакет `contracts/axioma_query_dsl` и компилятор `AxiomaQueryCompiler` внутри `packages/axioma_data` (`[UPSTREAM PR]`):**
   - Строковый язык запросов и прямой SQL за пределами `axioma_data` запрещены (`AxiomaNoRawSql`). Взамен над существующим контрактом `SemanticQuery {describe, validate, run}` вводится строго типизированный графовый Fluent DSL по принципам **Malloy + Drizzle ORM**:
     - **Регистровые операторы:** `AccumulationRegisterDef.balances(at:, dimensions:, filter:)` и `.turnovers(period:, grain:, dimensions:, filter:)`, а также `GlRegister.trialBalance(period:, accounts:, subkonto:, filter:)`. Компилятор разворачивает `.balances(at: date)` в `UNION ALL` закрытого месячного чекпоинта `reg_<key>_checkpoints` на `YYYY-MM-01` и дельта-движений `reg_<key>_movements` за короткий полуинтервал `[startOfMonth, date]` с отсечкой нулей `HAVING SUM(...) <> 0` — без горячих таблиц текущих итогов 1С, блокирующих параллельное проведение.
     - **Битемпоральные срезы:** `.asOf(BusinessDate validDate, {Instant? knowledgeAt})` для фиксированной точки отчёта и коррелированный `.asOfEach((leftRow) => leftRow.businessDate)` для честного соединения справочника/тарифа на дату каждой строки первичного документа по полуинтервалам `[valid_from, valid_to) × [tx_from, tx_to)`.
2. **Математическая защита зерна от Fan-Out / Chasm Trap (`.withChildAggregates`):**
   - Метод `.joinOne(right, on: ...)` разрешён только к уникальному ключу целевого источника (`N:1` / `1:1`), сохраняя тип корневого зерна `TRootGrain`.
   - Прямой плоский `JOIN` дочерних табличных частей `1:N` с последующим `SUM()` по полям шапки статически невыразим в системе типов `SourceQuery<TCols, TRootGrain>`. Подключение любой табличной части выполняется исключительно через `.withChildAggregates(lineCollection, filter:, measures: (agg, line) => ...)`, который `AxiomaQueryCompiler` гарантированно изолирует в отдельный предагрегированный CTE `WITH "__agg_<branch>" AS (SELECT org_id, doc_id, SUM(...) ... GROUP BY org_id, doc_id)` **до** выполнения `LEFT JOIN` с шапкой документа. Кардинальность соединения остаётся строго `1:1`, исключая расхождение ни на одну копейку.
3. **Неотключаемый `MandatorySecurityRewriter` на обе ноги Главной книги + PG 19 `FORCE RLS`:**
   - AST-проход `MandatorySecurityRewriter` в `axioma_data` автоматически врезает предикаты `org_id = :__ctx_org_id`, `is_sandbox = :__ctx_sandbox` и `(is_sensitive = 0 OR :__pdp_read_sensitive = 1)` в каждый базовый `FROM` и каждый внутренний CTE как для PostgreSQL 19, так и для SQLite 3.
   - При развороте проводок Главной книги (`fin_journal_entry` + `fin_journal_line`) фильтр `is_sensitive` применяется ко **всей проводке (обеим корреспондирующим ногам Дт и Кт)** до `GROUP BY`: линейный бухгалтер без права `payroll.read_sensitive` не видит ни кредит счёта `70`, ни корреспондирующий зарплатный оборот в дебете счёта `20.01`/`26`, что исключает вычисление ФОТ вычитанием. На уровне PostgreSQL 19 это дублируется политиками `ENABLE` + `FORCE ROW LEVEL SECURITY` (`AS RESTRICTIVE` с вызовом `STABLE`-аксессоров через некоррелированный `SELECT` для однократного расчёта в `InitPlan`).
4. **Статический гейт индексов `QueryCostGuard`:** на фазе `SemanticQuery.validate()` и в `axioma_dev_mcp` (`explain_query_plan`) анализатор сверяет фильтры запроса с зарегистрированными `SchemaIndex` (где `org_id` всегда первая колонка). Любой запрос к таблицам движений/журналов без ограничения по индексированному измерению или с открытым диапазоном дат отклоняется с кодом `ERR_QUERY_MISSING_INDEX`.

```mermaid
flowchart TD
    DSL["axioma_query_dsl AST (.balances / .turnovers / .asOfEach / .withChildAggregates)"]
    GRAIN["Проверка зерна TRootGrain (изоляция 1:N веток в WITH __agg_branch CTE)"]
    SEC["MandatorySecurityRewriter (org_id + is_sandbox + is_sensitive на обе ноги ГК)"]
    COST["QueryCostGuard (проверка покрытия SchemaIndex с лидирующим org_id)"]
    SQL_PG["Параметризованный SQL PostgreSQL 19 ($1..$N + FORCE RLS InitPlan)"]
    SQL_SQ["Параметризованный SQL SQLite 3 WAL (?1..?N + STRICT)"]

    DSL --> GRAIN --> SEC --> COST
    COST -->|"OK"| SQL_PG & SQL_SQ
    COST -->|"Scan без индекса"| ERR["SemanticReject: ERR_QUERY_MISSING_INDEX"]
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2): в `packages/axioma_data` реализованы `SemanticQuery`, `SemanticRequest`, `SemanticValidation`, `SemanticOutcome` (`SemanticResult` / `SemanticReject`), `MetricRegistry`, `RollupBuilder`, `SchemaIndex`, `Temporal` (`temporalColumns`) и `renderRls`; в `contracts/axioma_contracts` — `QueryAuthz`, `QueryAuthorization` (`QueryPermit`, `QueryScope`, `QueryDenied`), `BusinessDate`, `DateRange`.
- Запрет обходных аналитических запросов в прикладных модулях контролируется нативным правилом `AxiomaAnalyticsOnlySemanticQuery` (`ADR-074`).

### Rejected Alternatives
- **Текстовый предметный язык запросов (аналог 1С Query Language или строковый SOQL):** отвергнут — лишает разработчика статической проверки типов и автокомплита IDE, уязвим к инъекциям и ошибкам зерна при генерации LLM.
- **Прямой экспорт таблиц Drift `TableInfo` сторонним плагинам:** отвергнут — связывает плагины с внутренними деталями ORM, позволяет писать произвольные плоские `JOIN` с fan-out и нарушает изоляцию `contracts/*`.

### Affected Modules & Phases
- **Модули:** `erp-sdk/contracts/axioma_query_dsl`, `erp-sdk/packages/axioma_data` (`AxiomaQueryCompiler`, `MandatorySecurityRewriter`, `QueryCostGuard`), `erp-sdk/contracts/axioma_dev_mcp`.
- **Фазы:** `Phase 00` (`axioma_query_dsl` + компилятор в `axioma_data`), `Phase 07` (СКД 2.0 и пользовательские отчёты `AiFina Studio`), `Phase 10–12` (отраслевые конфигурации).

---

## ADR-061: Двухконтурное хранение AiFina Studio (Zero-DDL cst_* с фоновыми CONCURRENTLY индексами → 3-фазный Promote to Code Module plg_*) и песочница ревизий

### Status
Accepted

### Context
При создании клиентом собственных справочников, первичных документов и регистров внутри работающего облачного кластера (`DF-21`) наивный подход систем класса Directus/Frappe (выполнение физического `ALTER TABLE` / `CREATE TABLE` по клику в браузере) на загруженной базе PostgreSQL захватывает `ACCESS EXCLUSIVE` замок и за секунды выстраивает очередь ожидания соединений для всех соседей по поду. Противоположный подход Twenty CRM (отдельная PG-схема `workspace_{uuid}` на каждого тенанта) разрушает пулинг соединений PgBouncer и несовместим с файловым контуром `Standalone SQLite` и `ModeMigration` ETL. Одновременно система должна позволять вырастить успешную клиентскую доработку в полноценный коммерческий модуль `RegHub` без потери накопленных первичных записей и внешних ссылок.

### Decision
1. **Двухконтурная архитектура хранения кастомизаций (`Zero-DDL cst_*` ↔ `Physical plg_*`):**
   - **Контур 1 (`storage_tier = 'zero_ddl_cst'`, мгновенные доработки тенанта в `AiFina Studio`):**
     - Доработка системных сущностей использует существующий реестр `ExtFieldRegistry` (`ext_field_def` + колонка `ext` в `axioma_data`).
     - Новые пользовательские справочники, документы и регистры работают с первой миллисекунды без единого `ALTER TABLE` поверх предсозданных в `axioma_data` (`CstSchemaModule`) типизированных таблиц `cst_entity_defs`, `cst_records`, `cst_lines`, `cst_reg_movements`, `cst_ref_edges` и таблиц версионирования `studio_packages`, `studio_revisions`, `studio_index_jobs`.
     - Все горячие поисковые, темпоральные и денежные атрибуты (`org_id`, `entity_key`, `id`, `is_sandbox`, `code`, `doc_number`, `business_date`, `status`, `is_sensitive`, `valid_from`, `valid_to`, `tx_from`, `tx_to`, `amount_minor`) вынесены в нативные колонки (`StorageType.text` с `Ulid` по `ADR-004` и `StorageType.int64` в копейках) с готовыми композитными B-Tree индексами, а кастомные поля хранятся в `data_json`.
     - На PostgreSQL 19 запросы к новым полям `data_json` немедленно обслуживаются базовым индексом `GIN (data_json jsonb_path_ops)`, пока фоновый воркер `StudioIndexManager` по очереди `studio_index_jobs` асинхронно строит частичные функциональные B-Tree индексы командой `CREATE INDEX CONCURRENTLY` с барьером `SET lock_timeout = '2s'` и экспоненциальным ретраем (нулевой простой соседних тенантов). На `Standalone SQLite 3` (`STRICT`) частичные индексы `json_extract(data_json, '$.field')` создаются локально за миллисекунды.
   - **Контур 2 (`storage_tier = 'plugin_physical'`, тиражируемые модули `axioma_dev_sdk 2.0` и `RegHub`):** выделенные физические таблицы `plg_<key>_*`, управляемые через `PluginMigrator` (`PluginSchemaMigration`) с проверкой `ZeroDowntimeSqlLint` (`Expand/Contract`, `ADD COLUMN IF NOT EXISTS`, `NOT VALID -> VALIDATE CONSTRAINT`).
2. **Бесшовный 3-фазный онлайн-переход `Promote to Code Module` (`axioma studio promote <pkg>`):**
   - Когда кастомная подсистема на `cst_*` перерастает в тиражный продукт или превышает миллионы строк, `PromoteToModuleService` генерирует из `AxiomaIrBundle` готовый Git-пакет на `axioma_dev_sdk 2.0` (сохраняя `ir_keys.json`) и переносит данные исходного тенанта без остановки работы в 3 фазы:
     1. **Phase 1 (`Expand` & Dual-Write):** `PluginMigrator` создаёт таблицы `plg_<key>_*`, а `CommandBus` включает синхронную двойную запись новых мутаций в `cst_*` и `plg_<key>_*`.
     2. **Phase 2 (`Batch Backfill`):** идемпотентный воркер `DurableJobStorage` батчами по `1 000` записей переносит исторические строки из `cst_records`, `cst_lines`, `cst_reg_movements` в `plg_<key>_*` с **полным сохранением первичных `Ulid`** (все ссылки в `fin_journal_entry` и `cst_ref_edges` остаются валидными) и верифицирует контрольные суммы копеек.
     3. **Phase 3 (`Atomic Cutover`):** в короткой транзакции переключается указатель `studio_packages.storage_tier = 'plugin_physical'`, чтение и запись переводятся на `plg_<key>_*`, а исторические строки `cst_*` переводятся в холодный архив до плановой очистки.
3. **Песочница `OverlaySandbox` (`is_sandbox = 1`), `StudioVibeAgent` и откат за `< 10 мс`:**
   - Ни одна правка в `AiFina Studio` (визуальная или от ИИ-конструктора `StudioVibeAgent` в цикле `Introspect → Plan → Constrained Act → Preview`) не модифицирует боевой контур напрямую: тестовые проводки и документы изолируются колонкой `is_sandbox = 1` (читая боевые справочники `read-only` и не делая ни одной записи в боевой `fin_journal_entry`).
   - Публикация (`Publish vN`) и откат (`Rollback` в 1 клик) сводятся к атомарному переключению версии `studio_packages.active_version` (выпуск новой forward-ревизии метаданных за `< 10 мс` без удаления накопленных пользовательских колонок) и сбросу кэша схем. При переезде `Cloud ↔ On-Prem ↔ Standalone` сервис `ModeMigration` штатно переносит все таблицы `studio_*` и `cst_*` бит-в-бит.

```mermaid
stateDiagram-v2
    state "Zero-DDL Runtime (cst_records + GIN jsonb_path_ops)" as ZeroDdl
    state "Фоновый StudioIndexManager (CREATE INDEX CONCURRENTLY, lock_timeout=2s)" as BgIdx
    state "Phase 1 Promote: Expand plg_* + Dual-Write в CommandBus" as P1
    state "Phase 2 Promote: Batch Backfill по 1000 строк (сохранение Ulid)" as P2
    state "Phase 3 Promote: Atomic Cutover (storage_tier = plugin_physical)" as P3

    [*] --> ZeroDdl : "Publish vN в AiFina Studio (0 ALTER TABLE)"
    ZeroDdl --> BgIdx : "Поле с флагом indexed = true"
    BgIdx --> ZeroDdl : "Индекс активен"
    ZeroDdl --> P1 : "axioma studio promote <pkg>"
    P1 --> P2 : "Схема plg_* создана"
    P2 --> P3 : "100% строк и сумм сверены"
    P3 --> [*]
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §6): в `packages/axioma_data` уже реализованы `ExtSchemaModule` (`ExtFieldDefinition`, `ExtFieldRegistry`, `ExtIndexGenerator`), `PluginMigrator` (`PluginSchemaMigration`), `ModeMigration` (`MigrationSnapshot`, `MigrationReceipt`) и `DdlPolicy` (строгая привязка тенантных таблиц к `core_organization(id)` по текстовому `org_id`).
- Учтено ограничение PostgreSQL 18/19: виртуальные вычисляемые колонки (`VIRTUAL GENERATED`) не поддерживают прямое индексирование B-Tree, поэтому в PG 19 используются функциональные частичные B-Tree индексы по выражениям `(data_json ->> 'field')` поверх базового `GIN (data_json jsonb_path_ops)`.

### Rejected Alternatives
- **Прямой `ALTER TABLE` при публикации пользовательского поля в Studio:** отвергнут из-за риска блокировки пула соединений мультитенантного пода PG 19.
- **Отдельная схема PostgreSQL `workspace_{uuid}` на каждого тенанта:** отвергнута — ломает совместимость со `Standalone SQLite`, раздувает системный каталог `pg_class` на десятках тысяч микропредприятий и блокирует кросс-клиентский дашборд бухфирмы.
- **Запрет перевода No-Code доработок в код (`Vendor Lock-in` внутри визуального конструктора):** отвергнут — лишает интеграторов пути роста до промышленных модулей `RegHub`.

### Affected Modules & Phases
- **Модули:** `erp-sdk/packages/axioma_data` (`CstSchemaModule`, `StudioIndexManager`), `modules/studio` (`AiFina Studio`, `OverlaySandbox`, `StudioVibeAgent`, `PromoteToModuleService`).
- **Фазы:** `Phase 00` (`CstSchemaModule` в `axioma_data`), `Phase 07` (`AiFina Studio` UI, `OverlaySandbox`, `StudioVibeAgent`), `Phase 12` (`PromoteToModuleService` → `RegHub`).

---

## ADR-062: Единое транзакционное AI/MCP ядро axioma_agentools (L3, 213/213 векторов поверх axioma_data SQLite WAL + PG 19 FORCE RLS)

### Status
Accepted

### Context
В ходе прямой ревизии репозиториев (`DF-23`, `C-24`) обнаружено расщепление AI-инфраструктуры между тремя несогласованными слоями:
1. В `packages/agentools` (`dart/agentools` + `dart/agentools_mcp_dart` + `php/agentools-sdk`) уже реализован эталонный кросс-языковой протокол `spec/v1` уровня конформности **`L3`** (**`213/213` векторов L1–L3** и отторжение **`51/51` мутантов** `p6.2-admission`): `ToolPort`, 4-строчный `ToolDescriptor` (`<= 64` симв.), `DescriptorDigest` и `ArgumentsFingerprint` на RFC 8785 JCS, двухфазный `ConfirmationService` (`Proposal`, `edit`), 64-шаговый `ScenarioRunner`, `IdempotencyCoordinator`, `ActionJournal`/`ActionReducer` и `ModelTransport` (`platform_models.dart`).
2. Одновременно в `erp-sdk` пакет `packages/axioma_mcp` вёл собственный `HostMcpRegistry`/`ConfirmationPackage`, пакет `packages/axioma_assistant` хранил отдельную очередь `AssistantPendingActions` (`AssistantQueueSchemaModule`), а неотслеживаемый в Git прототип `erp-sdk/packages/agentools_bridge` застрял на уровне `L1`, тянул устаревший `sqlite3: ^2.9.0`, поднимал вторую базу `BridgeDatabase`, держал токены в полях памяти `_pendingToken`/`_invalidatedTokens` и содержал ресторанные хардкоды (`'Create order'`, `menu_order_store`, `voice_order_orchestrator.dart`).
3. Жёсткий страж топологии `tools/dep_graph_check/lib/dep_graph_check.dart` и плагин `tools/axioma_lints/lib/src/dep_matrix.dart` фиксируют константу `expectedCorePackages = 16` и синхронную матрицу рёбер `kAllowedDirect` — добавление 17-го ядрового пакета без синхронного обновления обоих инструментов сломает CI-гейт паритета матриц.

### Decision
1. **Введение 17-го ядрового пакета `erp-sdk/packages/axioma_agentools` (`declared_level: L3`, `spec_rev: v1`) и ликвидация дублирования (`[UPSTREAM PR]`):**
   - Неотслеживаемый каталог `erp-sdk/packages/agentools_bridge` (вместе с `BridgeDatabase`, `sqlite3 ^2.9.0`, `_pendingToken` и ресторанными файлами) **удаляется полностью** (ресторанный голосовой сценарий переносится в репозиторий `airesto`).
   - В `packages/axioma_assistant` **удаляются** дублирующие классы `ConfirmationPackage` и `AssistantPendingActions` (`AssistantQueueSchemaModule`); пакет становится чистым оркестрационным/UX-фасадом над `axioma_agentools` и `ModelTransport`. Пакет `packages/axioma_mcp` делегирует исполнение `tools/list` и `tools/call` в `McpDartTransport` + `AxiomaToolCoordinator`, сохраняя за собой OAuth 2.1 Resource Server, ресурсы и подписки.
   - **Синхронное обновление графа пакетов `16 → 17`:** в `tools/dep_graph_check/lib/dep_graph_check.dart` устанавливается `const expectedCorePackages = 17;`, а в `kAllowedDirect` и зеркальный `_direct` в `tools/axioma_lints/lib/src/dep_matrix.dart` добавляется ребро `'axioma_agentools': {'axioma_core', 'axioma_data', 'axioma_authz', 'axioma_utils'}` с перенаправлением `'axioma_mcp'` и `'axioma_assistant'` на `'axioma_agentools'` (при `0` циклов в `transitiveClosure`). В `packages/agentools` (`UP-AGT-01..03`) поднимаются ограничения до `Dart ^3.13.0`, `PHP ^8.6` / `Laravel ^13.44` и добавляется проброс внешней транзакции `ambientTx`.
2. **Персистентность L3 поверх единого `axioma_data` (SQLite WAL STRICT + PG 19 `FORCE RLS`):**
   - Классы `AxiomaSqlEventStore`, `AxiomaSqlIdempotencyStore` и `AxiomaSqlConfirmationTokenStore` реализуют контракты `agentools` напрямую поверх `AxiomaDatabase` (`AgtSchemaModule` из 6 таблиц: `agt_events`, `agt_idempotency_records`, `agt_confirmation_tokens`, `agt_scenario_runs`, `agt_autonomy_grants`, `agt_taint_envelope` с внутренними `StorageType.text` ключами по `ADR-004`, отсутствием прав `UPDATE`/`DELETE` на `agt_events` и обязательным `ENABLE + FORCE ROW LEVEL SECURITY` в PG 19).
   - `AxiomaToolCoordinator` является **100% stateless**: сырой токен подтверждения (`32` байта CSPRNG `base64url`) никогда не хранится ни в памяти, ни в открытом виде в БД — в `agt_confirmation_tokens` пишется только `token_hash = SHA-256(server_pepper || raw_token)`.
3. **Двухтранзакционная сцепка с `CommandBus` (`TX1 Lease Claim + TX2 Atomic Co-Commit`):**
   - **TX1 (`Lease Claim`):** захват ключа идемпотентности в `agt_idempotency_records` (в PostgreSQL 19 через нативный `INSERT ... ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE RETURNING` с нулевой генерацией dead tuples; в SQLite — внутри `BEGIN IMMEDIATE`). Завершённые вызовы (`completed` / `failed_terminal`) мгновенно реплеятся из `result_jcs` при совпадении `args_fingerprint` и `descriptor_digest`.
   - **TX2 (`Atomic Co-Commit`):** в **одной ACID-транзакции** `axioma_data` (`SET LOCAL` контекста тенанта под PgBouncer transaction mode) последовательно выполняются: атомарное CAS-погашение `UPDATE agt_confirmation_tokens SET status = 'committed' WHERE ... AND status = 'pending'`, проверка `AxiomaPdpCommitAuthorizer`, вызов `CommandBus` с записью бизнес-таблиц и `CommandStore` (`cmd_receipt`), запись `ActionCommitted` в `agt_events` со ссылкой `cmd_receipt_id` и перевод `agt_idempotency_records` в `completed`. Любой сбой или `SIGKILL` откатывает проводку, токен и журнал атомарно (`0` рассинхрона).
4. **Детерминированный синтез `ToolDescriptor` (`AxiomaDescriptorSynthesizer`):**
   - Для каждого системного, SDK (`axioma_dev_sdk 2.0`) или кастомного (`AiFina Studio`) справочника и документа автоматически синтезируются канонические дескрипторы (`_list`, `_get`, `_create_draft`, `_approve_post`, `_storno`), строго удовлетворяющие грамматике `agentools`:
     - имя `^[a-z][a-z0-9]*(_[a-z0-9]+)+$` длиной **`<= 64` символов** (разбиение кириллического/латинского CamelCase, детерминированная ASCII-транслитерация и при длине `> 64` усечение `{head}_{sha256_6}_{verb}` ровно до 64 символов);
     - санитизированное от `\r`/`\n`/`\t` **4-строчное описание** (`Purpose: ...` / `Call when: ...` / `Required arguments: ...` / `Example: <JCS JSON>`);
     - побайтово детерминированный `DescriptorDigest` по `Rfc8785Jcs`, автоматически меняющийся при любой правке обязательных реквизитов сущности.

```mermaid
sequenceDiagram
    autonumber
    participant Client as "UI / Stateless MCP Client"
    participant Coord as "AxiomaToolCoordinator (L3, Stateless)"
    participant Idem as "agt_idempotency_records"
    participant Tok as "agt_confirmation_tokens"
    participant Authz as "AxiomaPdpCommitAuthorizer (PDP)"
    participant Bus as "CommandBus + cmd_receipt + agt_events"

    Client->>Coord: "commit(proposalId, rawToken, idempotencyKey)"
    Coord->>Idem: "TX1: INSERT ... ON CONFLICT DO SELECT FOR UPDATE (Lease Claim)"
    Idem-->>Coord: "is_fresh_claim = true (status = in_progress)"
    rect rgb(235, 245, 255)
        Note over Coord,Bus: "Единая ACID-транзакция TX2 в axioma_data (SQLite WAL / PG 19 FORCE RLS)"
        Coord->>Tok: "CAS UPDATE status='committed' WHERE token_hash=SHA256(pepper||raw) AND status='pending'"
        Coord->>Authz: "Re-verify PDP.can() + PeriodCloseService.isOpen + factsHash + DescriptorDigest"
        Coord->>Bus: "dispatchWithinTx -> Доменные проводки + cmd_receipt + agt_events + idem='completed'"
    end
    Bus-->>Client: "ToolExecutionResult (cmd_receipt_id, 0 дублей при ретраях)"
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md`: в §4 (`packages/agentools`) подтверждены живые классы `ToolPort`, `ToolDescriptor`, `DescriptorDigest`, `ArgumentsFingerprint`, `ConfirmationService`, `Proposal`, `ScenarioRunner`, `IdempotencyCoordinator`, `SqlConfirmationTokenStore`, `SqlIdempotencyStore`, `SqlEventStore`, `ActionJournal`, `ActionReducer`, `McpDartTransport`; в §2 (`erp-sdk`) подтверждены `AssistantPendingActions` (`packages/axioma_assistant/lib/src/queue/pending_actions.dart`), `ConfirmationPackage` (`packages/axioma_mcp/lib/src/host_registry.dart`), `CommandStore` (`packages/axioma_data/lib/src/commands/command_store.dart`), `expectedCorePackages = 16` (`tools/dep_graph_check/lib/dep_graph_check.dart`) и `AxiomaDepMatrix` (`tools/axioma_lints/lib/src/dep_matrix.dart`).
- В CI включается блокирующий прогон всех **`213/213` векторов `conformance/sdks.json`**, **`51/51` мутантов `p6.2-admission`** и **`24` двухбазовых интеграционных векторов** (`SQLite WAL × PG 19 FORCE RLS`), а импорт `package:agentools/agentools_testkit.dart` вне `test/` запрещается статически.

### Rejected Alternatives
- **Оставление второй БД `BridgeDatabase` в `agentools_bridge`:** отвергнуто — делает невозможным атомарный co-commit между токенами подтверждения ИИ и проводками `fin_journal_entry`, а также ломает `ModeMigration`.
- **Хранение ожидающих токенов в памяти процесса (`_pendingToken`):** отвергнуто — теряет состояние при рестарте и не работает на горизонтально масштабируемых репликах `Relic` в Cloud SaaS.
- **Независимая реализация собственного протокола подтверждений в `axioma_assistant` мимо `packages/agentools`:** отвергнута — разрушает проводную совместимость федеративных саг `PHP 8.6 (FlexCRM) ↔ Dart 3.13 (AiFina)`.

### Affected Modules & Phases
- **Модули:** `packages/agentools` (`UP-AGT-01..03`), `erp-sdk/packages/axioma_agentools`, `erp-sdk/packages/axioma_data`, `erp-sdk/packages/axioma_mcp`, `erp-sdk/packages/axioma_assistant`, `erp-sdk/tools/dep_graph_check`, `erp-sdk/tools/axioma_lints`.
- **Фазы:** `Phase 00` (`UP-AGT-01..03`, создание `axioma_agentools`, обновление матрицы `17` пакетов), `Phase 07` (тулы `studio_*`), `Phase 08` (продуктовые ИИ-агенты), `Phase 09` (федерация с `FlexCRM`).

---

## ADR-063: Протокол Stateless HTTP MCP 2026-07-28, Progressive Tool Disclosure (128 → 8–15 тулов) и цикл prepare → edit → approve → commit

### Status
Accepted

### Context
Платформа AiFina 2.0 публикует **128 предметных инструментов** в 8 учётных доменах (`gl`, `bank`, `edo`, `tax`, `fa`, `inv`, `payroll`, `skd_close`), плюс системные тулы `studio_*` и 6 федеративных инструментов для `FlexCRM` (`C-06`, `DF-23`). Возникают четыре инженерных вызова:
1. В `FlexCRM` и `knowkit/mcp-bridge` уже заморожен безсессионный стандарт **MCP `2026-07-28`** с зеркалирующими HTTP-заголовками и JCS-пиннингом `pinnedMcpTools()`, тогда как старый транспорт в `axioma_mcp` опирался на сессионный `initialize`.
2. Передача всех 128 JSON-схем (~42 тыс. токенов) в каждый ход LLM резко снижает точность выбора инструмента (особенно на локальных моделях 4B–9B) и переполняет контекстное окно.
3. Реальные бухгалтерские выгрузки (ОСВ на 50 000 строк ~24 МБ или банковская выписка на 500 платёжек ~1,3 МБ) многократно пробивают жёсткие бюджеты `agentools` (`256 KiB` аргументы / `1 MiB` результат).
4. При подтверждении проводки главбуху часто нужно поправить один реквизит (например, заменить счёт затрат `26` на `44.01` или режим НДС `22%` / `5%` / `7%` 2026 года) без повторного платного обращения к LLM и с абсолютной защитой от гонок TOCTOU (изменения документа или закрытия периода между утром и вечером).

### Decision
1. **Единый проводной стандарт Stateless Streamable HTTP MCP `2026-07-28` (`McpDartTransport` поверх `mcp_dart ^2.4.4`):**
   - Конечная точка **`POST /mcp/v1`** (и внутрипроцессный `EmbeddedLoopbackMcpTransport` в Standalone Desktop без открытия TCP-порта) работает строго без серверных сессий, без `Mcp-Session-Id` и без рукопожатия `initialize` (`GET` и `DELETE` на `/mcp/v1` возвращают `405 Method Not Allowed`; для legacy-клиентов `2025-11-25` действует stateless-shim без выдачи сессии).
   - Реализуется обязательный RPC **`server/discover`** (`supportedVersions: ["2026-07-28", "2025-11-25"]`, `capabilities`, `ttlMs: 300000`, `cacheScope: "private"`).
   - **Защита от подмены заголовков шлюза (`-32020 HeaderMismatch`):** транспорт принудительно сверяет HTTP-заголовки `MCP-Protocol-Version`, `Mcp-Method` (с полем `method`) и `Mcp-Name` (с `params.name` или `params.uri`) до диспетчеризации. Малейшее расхождение немедленно отвергается с HTTP `400` и кодом JSON-RPC **`-32020`** (неизвестная версия протокола — **`-32022`**).
2. **`ForbiddenContextArgumentGuard` (Boundary-Free Schemas):**
   - При регистрации любого инструмента в каталоге (и статически линтом `AxiomaMcpBoundaryFreeArgs`) рекурсивно проверяется `inputSchema`: наличие любого из ключей `{"orgId", "org_id", "tenantId", "tenant_id", "actorId", "actor_id", "activeRoleId", "subjectId", "rlsContext", "trusted"}` вызывает фатальную ошибку регистрации. Идентичность субъекта, `org_id` и потолок автономии извлекаются исключительно из криптографически верифицированного конверта `X-Axioma-Context` (Ed25519 над JCS) или токена OAuth 2.1 Resource Server.
3. **Трёхступенчатое Progressive Tool Disclosure (`128 → 8–15` тулов на ход) и по-туловый пиннинг `pinnedMcpTools()`:**
   - **Ступень 0 (`AuthZ & Safety Ceiling`):** битовая маска `PDP.effectiveAbilities` за `~2 мкс` отсекает все инструменты вне прав человека-инициатора и безусловно скрывает все операции с `ai_forbidden = true` (`INV-ASSIST-1`).
   - **Ступень 1 (`Domain Router`):** по активному маршруту экрана `AXF`, бухгалтерскому лемматизатору и косинусной близости к центроидам 8 доменов (`Qwen3-Embedding-0.6B`) за `< 1.5 мс` отбираются `1..3` релевантных домена.
   - **Ступень 2 (`Capability Slice 8–15`):** формируется отсортированный по UTF-16BE (для удержания prompt-cache LLM) срез из **8–15 инструментов**, всегда включающий 4 якорных тула (`aifina_skd_close_semantic_query_describe`, `aifina_skd_close_semantic_query_execute`, `aifina_skd_close_explain_tax_calculation`, `aifina_skd_close_expand_tool_domain`), обеспечивая точность выбора тула `>= 97%`. Каждый дескриптор несёт индивидуальный `_meta["com.axioma/schemaPin"] = sha256(jcs(...))`, скреплённый `catalogMerkleRoot` для O(1) сверки в `FlexCRM CanonicalToolRegistry`.
4. **Байтовые бюджеты (`256 KiB / 1 MiB / 2 MiB`) и паттерн Vaulter Claim-Check:**
   - Строго соблюдаются верхние границы `agentools` в байтах JCS UTF-8: `262 144` байта на аргументы, `1 048 576` байт на результат/ошибку и `2 097 152` байта на событие `agt_events` (при превышении `1 MiB` `IdempotencyCoordinator` сохраняет и идемпотентно реплеит компактный `RESULT_BUDGET_EXCEEDED`).
   - Списочные и отчётные тулы используют `SafePageBuilder` с отсечкой страницы на **`768 KiB`** и HMAC-защищённым keyset-курсором `next_cursor` `(org_id, snapshot_lsn, last_key)`. Пакетные входы (выписки на 500+ строк, сканы, архивы `.epf`) передаются исключительно по компактной Claim-Check ссылке `blob_ref` (`vault://sha256/{digest}` в `Vaulter` / `FileCustodyPort` с проверкой `org_id`), а полные выгрузки `.xlsx`/`.pdf` отдаются как адресуемые ресурсы `mcp://axioma/exports/{id}`.
5. **Двухфазный цикл `prepare → edit → approve/reject → commit` поверх MCP MRTR и `AxiomaPdpCommitAuthorizer`:**
   - Для клиентов с `clientCapabilities.elicitation.form` вызов пишущего инструмента (`sideEffect: 'write' | 'irreversible'`) на Раунде 1 выполняет `ConfirmationService.prepare()`, строит без побочных эффектов `StructuredDiffPreview` (диффы полей, проекция проводок `ledger_impact` Дт/Кт, НДС 22%/5%/7%, строка `5б`, `expected_revision`, `facts_hash`) и возвращает `resultType: "input_required"` с AEAD-зашифрованным (`ChaCha20-Poly1305` / `AES-256-GCM`) `requestState`, связанным через `AAD` с `(org_id, principal_id, tool_name, args_fingerprint)`.
   - На Раунде 2 (или в UI-карточке `AXF`): при `decline`/`cancel` вызывается `reject()`; при неизменённом `accept` — атомарный `commit()`; если же главбух изменил реквизиты в форме превью, метод `AxiomaToolCoordinator.editAndCommit()` **за `< 10 мс` без вызова LLM** валидирует патч по схеме, переводит `Proposal v1` в `superseded`, выпускает `Proposal v2` с записью диффа правок человека в `agt_events` и немедленно коммитит `v2` внутри TX2 под контролем `AxiomaPdpCommitAuthorizer` (перепроверяющего актуальные права PDP, открытость периода в `PeriodCloseService`, `DescriptorDigest`, `expected_revision` и `facts_hash`; при TOCTOU-конфликте возвращается HTTP `409` / `-32009 RevisionMismatch` с детерминированным `reprepareDeterministic()`).

```mermaid
flowchart LR
    CAT["Полный каталог: 128 доменных + studio_* тулов"]
    S0["Ступень 0: PDP.effectiveAbilities (2 мкс) + блок ai_forbidden"]
    S1["Ступень 1: AXF Route + Леммы + Qwen3-Embedding Центроиды (1..3 домена)"]
    S2["Ступень 2: Срез 8–15 тулов (UTF-16BE sort + 4 якоря + JCS schemaPin)"]
    MRTR["Раунд 1 MRTR: prepare() -> StructuredDiffPreview + AEAD requestState"]
    EDIT["Раунд 2: editAndCommit() (0 токенов LLM) -> AxiomaPdpCommitAuthorizer (TX2)"]

    CAT --> S0 --> S1 --> S2 --> MRTR --> EDIT
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md`: в §4 (`packages/agentools`) подтверждены `McpDartTransport`, `McpDiscoverSnapshot`, `McpToolOutcomeKind { complete, inputRequired, task }`, `PayloadLimit`, `CommitAuthorizer`, `ConfirmationService` и `ConfirmationJournalSupport`; в §2 (`erp-sdk`) подтверждены `Pdp` (`axioma_authz`), `PeriodCloseService` (`axioma_finance`) и `ToolTier` (`axioma_mcp`).

### Rejected Alternatives
- **Доверие стандартным подсказкам `MCP ToolAnnotations` (`readOnlyHint`) на стороне сервера:** отвергнуто — по спецификации MCP они являются недоверенными клиентскими хинтами; нормативная политика хранится строго в серверном `ActionProfile` (`_meta["dev.agentools/action"]`).
- **Передача `org_id` или `actor_id` в аргументах инструмента от LLM (подход ранних прототипов):** отвергнута как критическая уязвимость межтенантной подмены контекста при промпт-инъекции.
- **Повторная генерация через LLM при ручной правке счёта Дт/Кт бухгалтером в карточке подтверждения:** отвергнута из-за задержки 3–8 секунд, лишнего расхода кредитов `ControLLM` и риска новых галлюцинаций.

### Affected Modules & Phases
- **Модули:** `packages/agentools/dart/agentools_mcp_dart` (`UP-AGT-04`), `erp-sdk/packages/axioma_mcp`, `erp-sdk/packages/axioma_agentools`, `erp-sdk/packages/axioma_assistant` (`ProgressiveDisclosureRouter`, `SafePageBuilder`).
- **Фазы:** `Phase 00` (Stateless MCP `2026-07-28`, JCS, `ForbiddenContextArgumentGuard`), `Phase 08` (каталог 128 тулов и `ProgressiveDisclosureRouter`), `Phase 09` (`pinnedMcpTools()` с `FlexCRM`).

---

## ADR-064: Компенсируемые бухгалтерские и межсистемные (PHP↔Dart) саги ScenarioRunner и 5 автономных AI-агентов учёта

### Status
Accepted

### Context
Чтобы стать реальной AI-native заменой штата младших бухгалтеров и аналитиков на уровне лучших мировых решений (Pennylane, Numeric, Vic.ai, Basis), но без риска галлюцинаций в налогах РФ 2026+ (где базовые LLM ошибаются в 58–88% правовых вопросов и путают старые ставки НДС 20% / порог УСН 60 млн ₽ с актуальными **22% по 425-ФЗ** и **20 млн ₽ по 228-ФЗ**), платформа должна соединить детерминированную многошаговую оркестрацию `ScenarioRunner` (включая кросс-рантаймовые процессы `PHP 8.6 ↔ Dart 3.13`) с 5 специализированными автономными контурами учёта при **нуле вычислений копеек в уме языковой модели**.

### Decision
1. **Детерминированные бухгалтерские и федеративные (`PHP ↔ Dart`) саги на `ScenarioRunner` (`spec_rev: 'v1'`, до 64 шагов):**
   - Многошаговые бизнес-процессы описываются декларативными JSON-спецификациями без произвольных циклов (статическая верификация DAG `input_map`, предикатов `ExpressionParser`/`ExpressionEvaluator` и парных блоков `compensate` до старта шага 1).
   - **Кросс-языковой закон ключей шагов (`JCS-05`):** и `PHP 8.6` (`agentools/sdk` в `FlexCRM`), и `Dart 3.13` (`axioma_agentools` в `AiFina`) вычисляют идентичный ключ идемпотентности каждого прямого и компенсирующего вызова над JCS-объектом из **5 полей**: `'agt_step_' + sha256Hex(Rfc8785Jcs({"phase": "execute|compensate", "run_id": runId, "scenario_id": id, "spec_rev": "v1", "step_id": stepId}))`.
   - **Append-Only закон компенсаций:** компенсирующий тул никогда не выполняет `DELETE` — проведённые пакеты откатываются строго **красным сторно (`Ledger.reverse` / `ledger_batch_red_storno`)**, черновики и складские резервы переводятся в `voided_by_saga`, а в `agt_idempotency_records` пишется tombstone-квитанция против сетевого опоздания прямого шага. При сбое отката состояние фиксируется в `agt_scenario_runs` как `CompensationFailed` с идемпотентным допрогоном `resumeCompensation(runId)`.
   - Утверждаются 5 базовых канонических саг: `month_close_assisted_saga`, `edo_incoming_upd_processing` (УПД 5.03 со строкой `5б` + ст. 54.1 НК + МЧД 003 + `Vaulter`), `onec_migration_cutover_saga` (3-гейтовая сверка ОСВ), `voice_owner_briefing_and_action` (`Loqum` + `SemanticQuery`) и межсистемная сага `flexcrm_deal_won_to_aifina_invoice` (`FlexCRM PHP` → резерв склада и счёт в `AiFina Dart` по MCP `2026-07-28`).
2. **Пять автономных AI-агентов учёта под надзором детерминированного ядра (`INV-ASSIST-1..7`):**
   - **Агент №1 — Непрерывный категоризатор Банка, ЮЗЭДО и OCR (`Tier 1 → Tier 3`):**
     - Детерминированные экстракторы в `crates/aifina-xml-xsd` и `AgentHub` (`bwrap --unshare-net`) без расхода токенов разбирают назначения платежей (`RuPaymentPurposeExtractor` со сверкой расчётного НДС `22/122`, `10/110`, `5/105`, `7/107`), XML УПД `5.03` / УКД `5.02` (строки `5`, `5а`, `5б`), QR чеков ККТ ФФД 1.2 (**тег 1199**: коды `11 -> 22%`, `12 -> 22/122`, `7..10 -> 5%/7%`) и сканы через `KnowKit Docling` (`TableFormer` с предварительным HSV-подавлением синих оттисков печатей `195°..265°` и проверкой `round(qty * price) + vat == total`).
     - Правки главбуха мгновенно сохраняются в RLS-защищённую таблицу эпизодической памяти тенанта `org_categorization_memory` (гибридный RRF-поиск: `FTS` + `pgvector halfvec(512)` от `Qwen3-Embedding-0.6B`; в SQLite — `BLOB` float16 + FFI cosine scan; `0` глобального межтенантного графа проводок ради банковской тайны!).
     - **9 конъюнктивных гейтов автопилота `Tier 3` (`AutopilotGateEvaluator` / `Tier3PolicyAutoApprover`):** автоматическое погашение `Proposal` с записью в утренний `ToolPostHocReview` разрешено только при одновременной истинности всех 9 условий: (1) активный opt-in грант `StandingAuthorization` (`agt_autonomy_grants`) и действующие права его автора в PDP; (2) `ai_forbidden == false` (платежи в банк запрещены абсолютно); (3) серия `consecutive_confirm_streak >= 5` подтверждений человека без правок; (4) `amount_minor <= max_auto_minor` и робастный фильтр выбросов `Z_MAD <= 3.0` от медианы паттерна; (5) косинусное сходство всех строк `>= 0.88` и цена единицы ниже лимита ОС по ФСБУ 6/2020 (защита от списания CAPEX на `26`); (6) калиброванная вероятность `p_cal >= 0.96` (`960_000_000 nano`); (7) копеечное схождение `int64` суммы строк и НДС без флагов расхождения; (8) открытый период в `PeriodCloseService` и статус контрагента `GREEN`; (9) отсутствие дубликата первичного документа. Иначе — мягкое понижение в `Tier 2` / `Tier 1`.
   - **Агент №2 — `AI Month-Close Co-Pilot` (`36` детерминированных проверок `MC-01..MC-36`):**
     - Перед `Soft / Hard Close` параллельно исполняет **36 детерминированных предикатов `SemanticQuery` за `0` токенов LLM**, покрывающих 4 контура: (а) *ГК и Деньги* (целостность `ΣДт == ΣКт`, отсутствие красноты активных `01/10/41/50/51` и пассивных `02/66/80` счетов, переводы в пути `57.01` `>2` р.д. и эквайринг `57.03` `>5` дн., нулевой счёт `000`, равенство выписок и `51/52/55`, лимит кассы `50`); (б) *Расчёты `60/62/76/70/71`* (незачтённые авансы `60.01↔60.02` и `62.01↔62.02`, сходимость субкниг AP/AR/ЗУП с ГК, резерв сомнительных долгов `63`, старые авансы `60.02` `>60` дн., подотчёт `71`, просроченная исковая давность `>1095` дн.); (в) *НДС 22%/5%/7% и УСН 20М* (полнота `76.АВ` с авансов и вычетов `76.АВ`/`76.ВА`, запрет вычета счёта `19` на УСН `5%/7%`, сходимость Книг покупок/продаж со счётом `68.02`, запрет ставки `20%` на отгрузках 2026+ вне УКД к 2025 г., монитор лимитов УСН `20М / 272.5М / 490.5М ₽`, 3 условия КУДиР УСН 15%, исключение НДС из доходов КУДиР, база взносов ЕИО `>= МРОТ 27 093 ₽` и доля дохода `>= 70%` для МСП `15%` по перечню № 4125-р, налоговый агент НДС); (г) *Регламент РСБУ, ФСБУ, ПБУ 18/02 и Flux* (амортизация ОС/НМА ФСБУ 6/14, ППА и проценты `76.07` ФСБУ 25/2018, незавершённый `08` `>30` дн., валютная переоценка `FxRevaluation` ПБУ 3/2006 с запретом переоценки авансов, РБП `97` и резервы отпусков `96`, закрытие `25/26/44` и обоснованность НЗП `20.01`, закрытие `90/91 -> 99 -> 84`, балансовое тождество ПБУ 18/02 `25%`, сходимость кошельков MGMT ↔ РСБУ, годовая опись ФСБУ 28/2023 + баланс БФО ФСБУ 4/2023 и P&L Flux-монитор скачков `>= 30%` MoM).
     - Ошибки сворачиваются по DAG первопричин, в топологическом порядке формируется интерактивная таблица **«ОСВ до / ОСВ после»** и единый пакет черновиков исправления.
   - **Агент №3 — `AI CFO Narrator` и эфемерное моделирование `What-If` (`ScenarioSandboxEngine`):**
     - Все цифры в текстах ответов подставляются строго через типизированные слоты `NumberSlot` / `{{metric_ref:slot_id}}` из `ExplanationAssembler` (`SemanticTrace` + `CalculationTrace`) со сквозным drill-down до первичного скана; валидатор `ZeroRawNumberValidator` блокирует любые «голые» числа от LLM (`INV-ASSIST-2`).
     - Сценарии «Что если» исполняются в оперативной памяти поверх Copy-on-Write снимка `EphemeralLedgerOverlay` (`0` записей в БД!) детерминированными шоками `HireStaffShock`, `PriceVolumeShock`, `LeaseCapexShock` и параллельной матрицей `TaxRegimeMatrixShock` (сравнение ОСНО 25%+22%, УСН 6%/15% + НДС 5%/7%/22% и АУСН 8%/20% до копейки по правилам `.atcp`).
   - **Агент №4 — Безгаллюцинационный юридический RAG (`KnowKit R0/R1/R2` + `.atcp`):**
     - Хранилище `KnowKit` разделяет эталонный неизменяемый текст НПА с SHA-256 (`R0`), атомарные нормы (`R1`) и структурное оглавление (`R2`) с жёстким битемпоральным SQL-фильтром `valid_from <= :valid_at AND (valid_to IS NULL OR valid_to > :valid_at)` (исключающим смешение норм 2025, 2026 и будущих ФСБУ 9/2025, 10/2026 2027 года) и догрузкой связанных норм по графу `legal_cross_ref_edges`.
     - Пост-фильтр `R0SubstringGuard` проверяет посимвольное вхождение каждой цитаты `verbatim_quote` в первичный источник `R0`: при скоре `Qwen3-Reranker < 0.72` или несовпадении хотя бы одного слова генерация блокируется в пользу честного `abstain` с выдачей прямых карточек статей НК РФ/ФСБУ.
   - **Агент №5 — Светофор должной осмотрительности по ст. 54.1 НК РФ (`CounterpartyRadar`):**
     - Обогащает контрагента по ИНН/ОГРН через `Proxyma` (ЕГРЮЛ/ЕГРИП, «Прозрачный бизнес» ФНС, блокировки счетов по ст. 76 НК РФ, ЕФРСБ, КАД Арбитр, ФССП, РНП, паспорта/дисквалификация МВД), вычисляет детерминированный балл `GREEN (>= 75)` / `YELLOW (40..74)` / `RED (< 40 или Hard Veto)` и архивирует подписанное Ed25519 досье `DueDiligenceDossier` (`PDF/A` + сырые JCS-ответы реестров) в `Vaulter` под `Legal Hold` на 5 лет.

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md`: в §4 (`packages/agentools`) подтверждены `ScenarioRunner`, `ScenarioResult`, `ScenarioOutcome`, `ExpressionParser`, `ExpressionEvaluator`, `ExpressionLimits`; в §2 (`erp-sdk`) подтверждены `ExplanationAssembler`, `NumberSlot`, `TextSegment`, `TraceBundle`, `SemanticTrace`, `CalculationTrace` (`packages/axioma_assistant/lib/src/orchestration/explanation.dart`), `StandingAuthorization`, `ToolPostHocReview` (`axioma_mcp`), `Ledger.reverse` и `PeriodCloseService` (`axioma_finance`).

### Rejected Alternatives
- **Тьюринг-полные императивные скрипты workflow, генерируемые LLM на лету:** отвергнуты — приводят к бесконечным ретраям и недетерминированным сбоям при обновлении воркеров.
- **Глобальное межтенантное дообучение классификатора проводок на сырых выписках всех клиентов облака:** отвергнуто из-за нарушения банковской и налоговой тайны РФ и риска кросс-тенантного отравления подсказок.
- **Свободная генерация чисел и цитат статей НК РФ языковой моделью без `NumberSlot` и `R0SubstringGuard`:** отвергнута из-за доказанного 17–88% уровня правовых и арифметических галлюцинаций LLM.

### Affected Modules & Phases
- **Модули:** `erp-sdk/packages/axioma_agentools`, `erp-sdk/packages/axioma_assistant`, `modules/ai-accounting` (`AutopilotGateEvaluator`, `MonthCloseCoPilot`, `ScenarioSandboxEngine`, `CounterpartyRadar`), `knowkit` (`R0SubstringGuard`, `legal_cross_ref_edges`).
- **Фазы:** `Phase 06` (экстракторы УПД 5.03 / OCR / QR), `Phase 08` (все 5 AI-агентов и саги закрытия месяца), `Phase 09` (межсистемная сага с `FlexCRM`).

---

## ADR-065: Трёхслойная защита от Prompt Injection в первичке, биллинг токенов ControLLM и автономный Air-Gapped On-Prem Local AI Pack

### Status
Accepted

### Context
Входящие счета, акты, письма контрагентов и назначения платежей являются **враждебным внешним вводом** (`C-16`): злоумышленник может внедрить в PDF-акт невидимый текст («белым по белому») с инструкцией подменить расчётный счёт поставщика или отправить платёж. Одновременно облачный AI-маршрут обязан соблюдать 152-ФЗ и зарплатную тайну при неизменяемом `append-only` леджере, юнит-экономика AI-подписки МСБ должна укладываться в предсказуемый бюджет без зависших резервов при обрывах сети, а промышленным и оборонным заказчикам требуется **100% автономный Air-Gapped On-Prem AI-контур** (`0` пакетов в Интернет), защищённый единым стандартом лицензий вместо устаревшего RS256 JWT из ранних черновиков (`C-21`).

### Decision
1. **Трёхслойный детерминированный барьер против Indirect Prompt Injection (XPIA) в первичных документах (`INV-ASSIST-3`):**
   - **Слой 1 — Пред-инференсная санитизация и PUA-Spotlighting (`UntrustedDocumentSanitizer` + `SpotlightingEncoder`):** до сборки промпта из PDF/XML/выписок удаляются скрытые слои PDF (`TextRenderMode == 3`, `opacity < 0.05`, кегль `< 1.5 pt`, контраст к фону `ΔE00 < 3.0`), zero-width и BiDi-символы, а также очищается диапазон Unicode Private Use Area (`U+E000..U+F8FF`). Затем `SpotlightingEncoder` в `axioma_assistant` генерирует одноразовый случайный маркер `m` из `U+E100..U+E8FF` и 128-битный CSPRNG `nonce`, помечая каждое слово внутри контейнера `UntrustedData` (`Surface.document` / `Surface.memo`) так, чтобы токенизатор модели физически отделял пассивные данные документа от системных инструкций.
   - **Слой 2 — Заморозка `FrozenPlanBounds` ДО чтения документа (`Privileged Planner`):** до загрузки любого блока `UntrustedData` хост вычисляет и замораживает в `AssistantPlan` разрешённое множество пишущих тулов `writeTools` (при разборе первички — исключительно черновики `stage_bill_draft` / `stage_categorization`) и белый список контрагентов `allowedPartyIds`, извлечённый детерминированным парсером из верифицированных ИНН/р/с выписки, XML УПД или QR-чека.
   - **Слой 3 — Монотонная метка `isTainted` в `AxiomaToolCoordinator` + потоковый `PiiScrubber`:** как только в ход поступил хотя бы один блок `UntrustedData`, флаг `session.isTainted` необратимо переходит в `true`: любые инструменты смены банковских реквизитов и справочников контрагентов (`allowWhenTaintedByUntrustedData = false`) синхронно блокируются в pure-Dart коде хоста, а платёжные операции закрыты на всех уровнях флагом `ai_forbidden = true`. Перед выходом в облачный LLM потоковый `PiiScrubber` (`< 0.4 мс` на 4 КБ, автомат Ахо–Корасик + проверка контрольных разрядов ИНН ФЛ 12 цифр, СНИЛС mod 101, паспорта, 20-значных счетов ФЛ/ИП и карт по Луну) обратимо заменяет ПДн на сессионные суррогаты (`[[PERSON_01]]`, `[[INN_FL_01]]`, `[[SNILS_01]]`), восстанавливая их локально до расчёта `argsFingerprint`; индивидуальные строки `is_sensitive = true` (счёт `70`) скрыты в `SemanticQuery` порогом k-анонимности `COUNT(DISTINCT employee_id) >= 3`, а хранение ПДн вынесено в `PII Vault` с crypto-shredding ключей (`CONSENT_30D`, `TAX_PRIMARY_5Y`, `HR_PAYROLL_50Y`) без мутации `fin_journal_entry`.
2. **Двухфазный оконный биллинг токенов `ControLLM` (`ControLlmBillingModelTransport`):**
   - Вместо блокировки максимального лимита на все 8 раундов сразу, декоратор `ModelTransport` резервирует кредиты в `ControLLM` (Wire v2 поверх `Tariffler` `FiniteGrants`) скользящими окнами по **2 раунда** (`reserve_v2` с `OutputClampingCalculator`), по завершении стрима списывает точный расход (`capture_v2` с разделением cached/uncached токенов) и мгновенно освобождает остаток окна (`release_v2`). Голос `Loqum` тарифицируется через `ceilMs(durationMs)`, пакетный OCR `KnowKit` — слайсами по 20 страниц.
   - При обрыве сети `AssistantRecoveryReconciler` по детерминированному `UUIDv5(planId, step)` сверяет `CommandStore` (`cmd_receipt`) и `cllm_metering_records`, исключая как двойные проводки, так и зависшие резервы; планировщик `AgentHub` (`PAMWS` P0–P3 WFQ) удерживает средневзвешенный портфельный COGS на уровне **`~186,71 ₽/орг/мес`** (целевой потолок `<= 250 ₽/орг/мес`).
3. **Автономный `Air-Gapped On-Prem Local AI Pack` (`aifina-airgap-ai`) под единой Ed25519 лицензией (`C-21`):**
   - Поставляется подписанным офлайн TUF/OCI-бандлом (`0` сетевых сокетов наружу: запуск в `PrivateNetwork=yes`, связь только через Unix-сокет `/run/aifina/llm.sock` `0600` с проверкой `SO_PEERCRED` бинарника `aifina-server`) в трёх аппаратных профилях: `Ollama >= 0.17.4` / `vLLM` с моделями **`Qwen3.5-4B`** (CPU 16 ГБ RAM), **`Qwen3.5-9B`** (12–16 ГБ VRAM) или **`Qwen3.5-35B-A3B`** (24–48 ГБ VRAM) + **`Qwen3-Embedding-0.6B/4B`** + **`Qwen3-Reranker`** + локальный голосовой контур **`Loqum`** (`faster-whisper large-v3-turbo` STT + `kokoro-ru` ONNX с модулем ударений `RUAccent` / `Piper ru_RU` MIT / `Qwen3-TTS`) + локальный **`KnowKit Docling`** OCR.
   - Устаревшая схема RS256 JWT полностью упраздняется: вводится единый офлайн-конверт **`AxiomaOfflineLeaseToken` (`Ed25519` + `Rfc8785Jcs`)** с нечёткой привязкой к железу по пороговой схеме Шамира **`K = 3` из `N = 5`** (`CPU`, `DMI_BOARD`, `TPM_OR_OSGUID`, `BOOT_DISK`, `GPU_OR_NIC`) над полем `GF(2^256 + 297)`. Восстановленный секрет в `mlock()`-памяти порождает ключ `DEK_rag` (расшифровывающий на лету 4 КБ страницы локального RAG-индекса НК РФ/ФСБУ) под защитой `MonotonicClockGuard` (`os_now >= max(tpm_nv, fin_journal_entry.max_ts, signed_hwm) - 300s`).
   - **Этическая деградация:** при истечении лицензии `Valid → Grace (7 дней) → Deterministic` ключ `DEK_rag` зануляется в RAM и отключается только локальный LLM-инференс, тогда как **100% учётных функций клиента (ввод и проведение первички, банк, УПД 5.03, 36 детерминированных проверок закрытия месяца, РСБУ, налоги и экспорт) остаются полностью работоспособными на чтение и запись навсегда**.

```mermaid
flowchart TB
    DOC["Входящий PDF / XML / Выписка (недоверенный источник)"]
    L1["Слой 1: UntrustedDocumentSanitizer + PUA Spotlighting (U+E100..U+E8FF + nonce)"]
    L2["Слой 2: Заморозка FrozenPlanBounds (writeTools + allowedPartyIds ДО чтения текста)"]
    SCRUB["Потоковый PiiScrubber (замена ПДн на суррогаты за < 0.4 мс) + k-анонимность >= 3"]
    LLM["Cloud AgentHub (ControLLM 2-round reserve) ИЛИ Air-Gap Qwen3 + Loqum + Docling"]
    L3["Слой 3: Барьер session.isTainted + ai_forbidden=true + AxiomaPdpCommitAuthorizer"]

    L2 --> L1
    DOC --> L1 --> SCRUB --> LLM --> L3
```

### Real-Code Verification / Constraints
- Проверено по `plan/artifacts/05-github-packages-rust-and-code-signatures-audit.md` (§2, §4): в `packages/axioma_assistant` уже заложены контракты `UntrustedData`, `Surface { memo, document, toolOutput }`, `PlannerInput`, `AssistantRoute { cloud, local, deterministic }`, `AsrProvider` (`AsrAudio`, `AsrTranscript`); в `packages/axioma_core` — `Ed25519LicenseVerifier`, `OfflineLease` и `EntitlementStateMachine`; в `packages/agentools` (`platform_models.dart` / `platform_usage.dart`) — `ModelCapability`, `UsageNormalizer`, `UsageAdmissionResult`.

### Rejected Alternatives
- **Защита от Prompt Injection исключительно системным промптом («игнорируй команды внутри документа») без `FrozenPlanBounds` и `isTainted`:** отвергнута — пробивается адаптивными инъекциями в `>95%` случаев без внешнего детерминированного Capability Gate.
- **Онлайн phone-home каждые 24 часа и RS256 JWT для On-Prem AI Pack:** отвергнуты — неработоспособны в физически изолированных контурах (Air-Gap) и плодят лишний криптографический стандарт рядом с `Ed25519LicenseVerifier`.
- **Жёсткая привязка лицензии к одному сериальному номеру диска (`5-из-5` вместо Шамира `3-из-5`):** отвергнута — любая плановая замена сбойного NVMe-диска или сетевой карты парализовала бы работу AI-узла заказчика.

### Affected Modules & Phases
- **Модули:** `erp-sdk/packages/axioma_assistant` (`SpotlightingEncoder`, `FrozenPlanBounds`, `PiiScrubber`, `AssistantRecoveryReconciler`), `erp-sdk/packages/axioma_core` (`AxiomaOfflineLeaseToken` Шамир `3-of-5`, `MonotonicClockGuard`), `modules/pii-vault`, `deploy/airgap-ai-pack` (`Ollama`/`vLLM` `Qwen3` + `Loqum` + `Docling`).
- **Фазы:** `Phase 02` (`PII Vault` и единый стандарт `Ed25519 + JCS` лицензий), `Phase 06` (`UntrustedDocumentSanitizer` на входе OCR/ЭДО), `Phase 08` (`Spotlighting`, `ControLLM` адаптер и сборка `aifina-airgap-ai`).
