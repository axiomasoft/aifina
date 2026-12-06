# Кластер решений 09: Конструктор Управляемые формы 2.0 (`aifina-studio`), 3-уровневый Rust ERP SDK, Типизированный Query DSL, ядро AgenTools L3 и AI-Native Бухгалтерия (ADR-058 .. ADR-065)

> **Статус документа:** `Finalized Architecture Decisions (AiFina 2.0 Unified Rust Core)`
> **Охват развилок и коллизий:** `DF-20`, `DF-21`, `DF-22`, `DF-23`, `C-01`, `C-03`, `C-06`, `C-16`, `C-21`, `C-22`, `C-23`, `C-24`.
> **Нормативная база AiFina 2.0:** [`00-ARCHITECTURE-OVERRIDE.md`](../00-ARCHITECTURE-OVERRIDE.md), [`specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md`](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md), [`specs/v2/03-studio-managed-forms-and-3level-sdk.md`](../specs/v2/03-studio-managed-forms-and-3level-sdk.md), [`04-AI-MCP-UX-AND-EXTENSIBILITY.md`](../04-AI-MCP-UX-AND-EXTENSIBILITY.md), [`DECISIONS.md`](../DECISIONS.md), [`specs/S01..S05`](../specs/S03-contracts-rest-wire-mcp-atcp-and-finbridge.md).

---

## ADR-058: Конструктор «Управляемые формы 2.0» (`crates/aifina-studio`), 3-уровневый SDK (WASM 2A + Apps 2B + Headless OEM) и 3 нерушимых запрета расширяемости

### Status
Accepted

### Context
В классической платформе «1С:Предприятие 8.3» и проприетарных low-code конструкторах существует фундаментальный разрыв (`DF-21`, `C-23`) между визуальной настройкой, генерацией доработок ИИ-агентом и профессиональной разработкой модулей в Git:
1. В 1С дерево метаданных распадается на тысячи многословных XML-файлов, перехваты расширений (`&Перед`, `&После`, `&Вместо`) и `_inherit` MRO (Odoo) разделяют адресное пространство с ядром, делают `ALTER TABLE` системных таблиц и тихо ломают баланс проводок при налоговых апгрейдах.
2. В западных No-Code системах (Appsmith, ранний Retool) сериализация пиксельных координат холста и XPath-патчинг чужих форм делают невозможным двусторонний обмен с кодом разработчика и ломают адаптивную сетку на Desktop, Mobile и Web.
3. Платформе AiFina 2.0 необходима единая renderer-agnostic платформа расширяемости в **Unified Rust Core** (`crates/aifina-studio`), обслуживающая одновременно визуальный конструктор, ИИ-агента, два ультра-тонких клиента (`apps/aifina-client` Native Flutter и `apps/aifina-web` React 19), изолированные WASM-хуки проведения (2A), внешние приложения на любом языке (2B) и Headless OEM (Level 3).

### Decision
1. **Три нерушимых запрета расширяемости (защита от судьбы 1С / Odoo / Frappe):**
   - **0 monkey-patching ядра:** запрещено переписывать/перекрывать код, таблицы (`ALTER TABLE` системных таблиц) или процедуры проведения ядра (`&Вместо`, `_inherit` MRO).
   - **0 XPath-патчинга чужих форм:** UI расширяется строго через **именованные семантические слоты** (`doc.<type>.header.right`, `doc.<type>.tabs`, `doc.<type>.footer.summary`, `nav.sidebar.after`, `dashboard.top`).
   - **0 `last writer wins`:** все хуки проведения исполняются детерминированно по `(priority ASC, extension_id ASC)` и возвращают чистую композируемую дельту `PostingDelta` (с проверкой двойной записи в Rust `JournalBuilder::build()` и триггерами БД `fin_entry_seal`).
2. **Уровень 1 — Конструктор «Управляемые формы 2.0» (`crates/aifina-studio`, ~85–90% экранов ERP):**
   - Единый **Rust Builder API (`FormSchema`)** и декларативный YAML (**`studio/*.aifina.yaml`**, `schema: aifina.studio/v2`) компилируются в канонический JSON-контракт `UiSchemaV2` / `AxiomaIR v2.0` (сериализуемый строго по RFC 8785 JCS, 440 тест-векторов). Все формулы, условия видимости и КС записываются на **Google CEL** (`cel-interpreter`, non-Turing-complete, side-effect-free, `0` произвольного JS/`eval`).
   - Декларативные правила проведения содержат обязательные `rounding_mode` (без `Default`), `nu_policy: "mirror_bu" | "zero_non_deductible" | "explicit_expr"`, `tax_diff_code`, а шаги сценариев — классификацию `step_semantics: "compensable" | "pivot" | "retriable"` и `compensation_period_policy`.
   - Каталог компонентов `UiSchemaV2` (`AfPage`, `AfForm`, `AfSection`, `AfTabs`, `AfCard`, `AfField`, `AfDataGrid`, `AfReportSkd`, `AfKpi`, `AfChart`, `AfWebViewSlot`) защищён **двухуровневой проверкой вложенности (`allowedParents` / `allowedChildren`)** — нарушение немедленно возвращает `UNALLOWED_PARENT` / `UNALLOWED_CHILD` и в `aifina check`, и в обоих тонких рендерерах (`apps/aifina-client` и `apps/aifina-web`).
3. **Уровень 2 — Изолированный код рядом с ядром (Трек 2A WASM + Трек 2B Out-of-Process Apps):**
   - **Трек 2A — In-Process WASM-хуки проведения (`contracts/wit/aifina-docs.wit`, `aifina:docs@1.0.0`, WASI 0.2 sync):**
     - Поддерживаются языки **Rust (`wasm32-wasip2`, Tier-1, 1.6 КБ – 1.2 МБ)** и **TypeScript/JS через Javy dynamic linking** (общий QuickJS-модуль в хосте, размер хука `1–16 КБ`). **Запрещены** `componentize-js` (~8 МБ) и `componentize-py` (~10–22 МБ) для микрохуков!
     - Хост **`crates/aifina-wasm-host`** на **`Wasmtime >= 49.0.3 / 51.x`** (закрывает **CVE-2026-27572 / CVE-2026-27204**; **запрет WASI Preview 0/1**): AOT-предкомпиляция `.cwasm` + `component::InstancePre` + `PoolingAllocationConfig` + `memory_init_cow(true)` (`~5 мкс` инстанцирование), `cranelift_nan_canonicalization(true)`, `relaxed_simd(false)`, `0` сети/диска/системных часов в транзакции.
     - Тройной лимит на каждый `Store`: `max_fuel <= 10_000_000`, `max_memory_bytes <= 16_777_216` (`16 MiB`; для пакетных страновых процедур до `64 MiB`), `max_timeout_ms <= 15` (`epoch_interruption`, по умолчанию `timeout_outcome = INFRA_RETRYABLE`). Исполнение внутри `SAVEPOINT sp_module_hook` с **полным `ROLLBACK` всей транзакции проведения** при любом сбое хука (`0` полупроведённых документов без строк расширения!).
   - **Трек 2B — Out-of-Process Apps (Python, Go, C#, Java, TS, PHP):**
     - REST OpenAPI 3.1 (`aifina-api`, `AiFina-Version: 2026-10-01`, `expand[]` до 4 уровней, курсорная пагинация, `Idempotency-Key` 30 дней в `cmd_receipt`).
     - Исходящие события: **Standard Webhooks** (`webhook-id`, `webhook-timestamp`, `webhook-signature` с бесшовной ротацией секретов) из таблицы **Transactional Outbox**.
     - Синхронные вебхуки (`pre_enrich`): допускаются **СТРОГО ДО открытия DB-транзакции проведения** и защищены per-app **Circuit Breaker** (`Closed` / `Open` / `Half-Open`, порог размыкания **35% ошибок** при минимуме **100 событий за 5 мин**, `cooldown = 2 мин`, таймаут ответа `<= 3 с`; для асинхронных вебхуков — `20 с`).
4. **Уровень 3 — 5% UI Escape Hatch (SEP-1865) и Headless OEM + Реестр идентичности `IrKeyLedger` и 4 гейта публикации:**
   - Редкие нестандартные UI-виджеты (Гант, карта склада, 3rd-party `RegHub`) изолируются по протоколу **MCP Apps SEP-1865 (`ui://` / `af-app-bridge`)**: в `apps/aifina-client` — единый разделяемый `WebView`-слот (`CoreWebView2` `TrySuspendAsync` / `WKWebView` / WPE Texture + `aifina-ext://`), в `apps/aifina-web` — **`<iframe sandbox>`** (для 3rd-party) и `Module Federation 2.0` строго для first-party `configs/*`.
   - **Headless OEM:** прямые Rust-крейты (`aifina-core`, `org`, `parties`, `ledger`, `tax`, `stock`, `packs/ru`) с общим `UnitOfWork`, нативные полиглотные биндинги через **Mozilla `UniFFI`** и HTTP SDK генерация через **Microsoft `Kiota`** / `openapi-generator >= 7.25.0`.
   - Сохраняются замкнутый реестр идентичности **`IrKeyLedger`** (`ir_keys.json` с неизменяемым `kind` и состояниями `active | dual_write_promoting | deprecated_readonly | retired_tombstone`), имена промоутированных таблиц **`plg_<short>_<uid8>`** (`<= 63` байт) и 4 обязательных гейта публикации с серверной криптоаттестацией **`publishGates.attestation`** (`Ed25519` + JCS: `AXF 2D Budget`, `Reference Lock`, `GL Balance`, `QueryCostGuard`).

```mermaid
flowchart LR
    subgraph Studio["Level 1: aifina-studio (Управляемые формы 2.0, 85–90% экранов)"]
        BLD["Rust FormSchema Builder + studio/*.aifina.yaml + Google CEL"]
        CHK["allowedParents/allowedChildren + IrKeyLedger + 4 Publish Gates (Ed25519)"]
    end

    subgraph ThinUI["Два ультра-тонких рендерера (0% бизнес-логики)"]
        FL["apps/aifina-client (Flutter Native + AxDataGrid + Shared WebView SEP-1865)"]
        WEB["apps/aifina-web (React 19 + TanStack/AG Grid + iframe sandbox SEP-1865)"]
    end

    subgraph Level2["Level 2: Изолированные расширения"]
        WASM["Track 2A: Wasmtime >=49.0.3/51.x WASI 0.2 (Rust / Javy JS, Fuel+Mem+Epoch)"]
        APPS["Track 2B: OpenAPI 3.1 + Standard Webhooks + Outbox + Circuit Breaker (35%/5m)"]
    end

    subgraph Level3["Level 3: Headless OEM"]
        OEM["Direct Rust Crates + Mozilla UniFFI + Microsoft Kiota SDK"]
    end

    BLD --> CHK --> FL & WEB
    CHK --> WASM & APPS & OEM
```

### Real-Code Verification / Constraints
- **Архитектура `specs/v2/03`:** `crates/aifina-studio` (Уровень 7 DAG) владеет 100% UI-схем, метаданных, прав и проверок `allowedParents`/`allowedChildren`; `crates/aifina-wasm-host` (Уровень 1) исполняет `contracts/wit/aifina-docs.wit` поверх `Wasmtime >= 49.0.3 / 51.x` без WASI Preview 0/1.

### Rejected Alternatives
- **Прямая сериализация визуального холста в JSON с пиксельными координатами (Appsmith) или XPath-патчинг форм (Odoo):** отвергнуто — ломает адаптивную сетку, порождает нечитаемые Git-диффы и ломает обновления ядра.
- **Перехват методов ядра через `&Перед / &После / &Вместо` (1С `.cfe`) или `_inherit` (Odoo):** отвергнуто — нарушает память хоста, не ограничивает время/память стороннего кода и ломает баланс проводок.
- **Тяжёлые WASM-обёртки `componentize-js` (~8 МБ) и `componentize-py` (~10–22 МБ) для микрохуков проведения:** отвергнуто в пользу Rust `wasm32-wasip2` и **Javy dynamic linking** (`1–16 КБ`).

### Affected Modules & Phases
- **Крейты и контракты:** `crates/aifina-rs/crates/aifina-studio`, `crates/aifina-rs/crates/aifina-wasm-host`, `crates/aifina-rs/crates/aifina-cli`, `contracts/wit/aifina-docs.wit`, `apps/aifina-client`, `apps/aifina-web`.
- **Фазы:** `Phase 01` (`aifina-wasm-host`), `Phase 07` (`aifina-studio` Управляемые формы 2.0 + оба тонких UI-рендерера), `Phase 08` (`aifina-cli` + `aifina-dev-mcp`), `Phase 12` (`RegHub` + Headless OEM `UniFFI`/`Kiota`).

---

## ADR-059: Code-First Rust ERP SDK (`crates/aifina-*`), Единый CLI `aifina`, Локальный `aifina-dev-mcp` (12 тулов) и `AiFina AgentBench`

### Status
Accepted

### Context
Разработчикам отраслевых конфигураций, партнёрам-интеграторам и ИИ-агентам в IDE (Cursor, Antigravity, Claude Code) необходим строго типизированный, ацикличный и самодокументируемый SDK с мгновенной локальной проверкой контрактов (`C-23`, `DF-21`). Подключение в агентскую IDE раздутых MCP-серверов (`> 20` шумных тулов) или расхождение между документацией в весах LLM и реальными сигнатурами ядра приводит к галлюцинациям типов и провалам на первом проходе.

### Decision
1. **Чистый ацикличный Rust ERP SDK (Edition 2024, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в домене):**
   - **9 Core SDK крейтов** (`org`, `parties`, `ledger`, `tax`, `stock`, `assets`, `treasury`, `docs`, `analytics`) + **5 Platform крейтов** (`studio`, `licensing`, `partners`, `bridges`, `migration`) организованы в строгий **8-уровневый ацикличный DAG** (проверяется алгоритмом Кана в `aifina-ci`).
   - Типобезопасность Poka-Yoke: префиксные ULID-ньютайпы (`TenantId`, `OrgId`, `PartyId`, `AccountId`, `JournalEntryId`, `DocumentId`, `TaxId`, `StockId`, `AssetId`, `PaymentId`, `CustomRecordId`), `Money` (`i64` minor + ISO 4217), `RationalRate` (`den > 0`), явный `RoundingMode` (**без `Default`**), `QtyScaled11` (`i128`) / `QtyMicro` (`i64`), `BusinessDate`, и единый словарь глаголов (`get_*`, `list_*`, `query_*`, `quote`/`evaluate`, `create_*`, `commit_*`, `post_*`, `reverse_*`, `supersede_*`, `lock_*`; **0 `update_*`/`delete_*`** на финансовых и темпоральных сущностях).
   - **Автогенерация контрактов и OEM SDK:** `utoipa 6` в `aifina-api` автоматически генерирует канонический `contracts/openapi/aifina-v1.openapi.json` (`JCS + schemaHash`), поверх которого собираются HTTP SDK через **Microsoft `Kiota`** и **`openapi-generator >= 7.25.0`** (а нативные биндинги для Python/Swift/Kotlin/Go/C#/Node.js — через **Mozilla `UniFFI`**; *Stainless и Fern не используются*).
2. **Локальный MCP-сервер разработчика `aifina-dev-mcp` (`aifina mcp dev`, stdio без авторизации, ровно 12 компактных тулов `< 20`):**
   - Чтобы удерживать точность планирования агентских IDE на максимуме, локальный MCP-сервер предоставляет **ровно 12 ортогональных инструментов**:
     1. `aifina_search_docs` — поиск по актуальной документации и рецептам установленной версии SDK (`0` рассинхрона версий);
     2. `aifina_get_schema` — выдача JSON Schema / OpenAPI / WIT контракта конкретной сущности или слота;
     3. `aifina_inspect_sdk` — инспекция публичных типов, префиксов ID, доступных слотов и графа зависимостей;
     4. `aifina_plan_extension` — планирование уровня расширения (L1 YAML vs L2A WASM vs L2B App vs L3 OEM) без нарушения запретов;
     5. `aifina_validate_studio_yaml` — строгая проверка `studio/*.aifina.yaml` (`additionalProperties: false`, типы полей, ссылки);
     6. `aifina_validate_ui_schema` — проверка `UiSchemaV2` на 2D-бюджет `AXF v1` и `allowedParents`/`allowedChildren`;
     7. `aifina_validate_wit` — проверка совместимости WIT-компонента с `contracts/wit/aifina-*.wit`;
     8. `aifina_check_double_entry` — статическая и прогонная проверка баланса `Σ debit == Σ credit` и правил `PeriodCloseService`;
     9. `aifina_run_tests` — быстрый прогон контрактных тестов и реального `.wasm` хука на SQLite `:memory:` (`STRICT`) и двухбазовый релизный гейт (`SQLite + PG 19 FORCE RLS`);
     10. `aifina_replay_hook` — точный локальный replay WASM-хука на снимке документа, версий `.atcp` и курсов;
     11. `aifina_explain_error` — расшифровка RFC 9457 (`code` + `hint`) с точным рецептом исправления;
     12. `aifina_generate_fixture` — генерация валидной тестовой фикстуры документа/проводки (с префиксными ULID и строковыми `Money`).
3. **Единый AI-First CLI `crates/aifina-cli` (`aifina`), документация для агентов и `AiFina AgentBench`:**
   - **Команды `aifina`:** `init` (создаёт `AGENTS.md`, `CLAUDE.md` `@AGENTS.md`, `SKILL.md` и каркас расширения), `add page`, `add hook`, `dev` (локальный SQLite + live-reload + инспектор), **`check --json`** (SLA **`<= 2 с`**: WIT + UI Schema + OpenAPI + scopes + размер бандла), **`test`** (запускает реальный `.wasm` + проверяет нулевой баланс + печатает `instructionCount`, `memoryUsageKiB`, `moduleSizeKiB`), **`replay <doc_id>`**, `inspect sdk`, `pack`, `publish`, `upgrade <from> <to> --explain`, `mcp dev`.
   - **Машиночитаемая документация и единый RFC 9457:** публикуются `llms.txt` (`<= 50 000` симв.), `llms-full.txt`, `.md`-суффиксы и `/.well-known/api-catalog` (RFC 9727); все ошибки HTTP, CLI, WASM-хоста и рендерера Studio следуют RFC 9457 (`application/problem+json`) с обязательным полем **`hint`**.
   - **Эталонный бенчмарк `AiFina AgentBench`:** автоматический прогон типовых задач L1/L2/L3 (добавить поле + слот `Module Link`, написать WASM-хук проведения, собрать отчёт СКД) с замером **`first_pass_rate`** и числа шагов исправления.

### Real-Code Verification / Constraints
- **100% Rust Core (`specs/v2/01`, `specs/v2/03` §4–5):** 0 зависимости от архивного Dart `../packages/erp-sdk`, 0 `build_runner`, 0 `dart_apitool`; вся проверка ABI и схем выполняется через `aifina-cli`, `aifina-ci` и `jsonschema >= 0.28` (Draft 2020-12, `additionalProperties: false`).

### Rejected Alternatives
- **Code-First SDK для бизнес-модулей на Dart (`axioma_dev_sdk 2.0`):** отвергнуто — расщепляло бизнес-логику между Dart и Rust; в AiFina 2.0 100% доменного SDK живёт в Rust с полиглотным выходом через WASM 2A, Out-of-Process Apps 2B и `UniFFI`/`Kiota` OEM.
- **Экспорт всех 128+ доменных тулов в локальный `aifina-dev-mcp`:** отвергнуто — деградирует точность выбора инструментов агентскими IDE; лимит `< 20` (ровно 12 тулов) обязателен.

### Affected Modules & Phases
- **Крейты:** `crates/aifina-rs/crates/aifina-cli` (включая `aifina-dev-mcp`), `crates/aifina-rs/crates/aifina-studio`, `crates/aifina-rs/crates/aifina-core`, `crates/aifina-rs/crates/aifina-ports`, `contracts/openapi/`, `contracts/wit/`.
- **Фазы:** `Phase 01` (`aifina-core`/`aifina-ports`), `Phase 07` (`aifina-studio`), `Phase 08` (`aifina-cli`, `aifina-dev-mcp`, `AiFina AgentBench`), `Phase 12` (Headless OEM `UniFFI` + `Kiota` и `RegHub`).

---

## ADR-060: Типизированный Rust Query & Register DSL (`crates/aifina-analytics` поверх `SemanticQuery` + `sqlx 0.9` / `sea-query`) взамен псевдо-SQL 1С

### Status
Accepted

### Context
В «1С:Предприятие 8.3» и «1С:Элемент» аналитика и выборки строятся на строковом кириллическом псевдо-SQL с ручными временными таблицами (`ВЫБРАТЬ ... ПОМЕСТИТЬ ВТ ... ИНДЕКСИРОВАТЬ ПО`) и виртуальной таблицей `СрезПоследних(&Дата)` (`DF-22`, `C-23`). Это порождает четыре системных класса дефектов:
1. Опечатки в именах полей и несовпадение типов не ловятся компилятором до рантайма, а пропущенный `ИНДЕКСИРОВАТЬ ПО` вешает СУБД полным сканированием.
2. `СрезПоследних(&КонецПериода)` берёт единый срез на дату отчёта вместо даты каждого первичного документа в соединении.
3. При плоском `LEFT JOIN` шапки документа с двумя табличными частями (`Товары` + `Услуги`) возникает тихое декартово удвоение сумм (**fan-out / chasm trap**), завышающее выручку и доставку без единой ошибки SQL.
4. Разрешение сырого SQL или прямого доступа к таблицам сторонним модулям привело бы к обходу `PDP` и косвенной утечке зарплатной тайны (`is_sensitive = true` на счёте `70`) через корреспондирующие обороты затратных счетов (`20/26/44`).

### Decision
1. **Типизированный графовый Query DSL в `crates/aifina-analytics` поверх `SemanticQuery` (`crates/aifina-ports`) и `sea-query` / `sqlx 0.9`:**
   - Строковый язык запросов и прямой SQL за пределами `aifina-store-pg` / `aifina-store-sqlite` запрещены (`aifina-ci` `L05` и `L06`). Взамен поверх контракта `SemanticQuery` вводится строго типизированный графовый Rust DSL (по принципам **Malloy + Drizzle**):
     - **Регистровые операторы:** `balances(at, dimensions, filter)` и `turnovers(period, grain, dimensions, filter)`, а также `trial_balance(period, accounts, subkonto, filter)`. Компилятор разворачивает `.balances(at)` в `UNION ALL` закрытого месячного чекпоинта `reg_<key>_checkpoints` на `YYYY-MM-01` и дельта-движений `reg_<key>_movements` за короткий полуинтервал `[start_of_month, date]` с отсечкой нулей `HAVING SUM(...) <> 0` — без горячих таблиц текущих итогов 1С, блокирующих параллельное проведение.
     - **Битемпоральные срезы:** `.as_of(valid_date, knowledge_at)` для фиксированной точки отчёта и коррелированный `.as_of_each(|left| left.business_date)` для честного соединения справочника/тарифа на дату каждой строки первичного документа по полуинтервалам `[valid_from, valid_to) × [recorded_at_ms, superseded_at_ms)`.
2. **Математическая защита зерна от Fan-Out / Chasm Trap (`.with_child_aggregates`):**
   - Метод `.join_one(right, on)` разрешён только к уникальному ключу целевого источника (`N:1` / `1:1`), сохраняя тип корневого зерна `TRootGrain`.
   - Прямой плоский `JOIN` дочерних табличных частей `1:N` с последующим `SUM()` по полям шапки статически невыразим в системе типов `SourceQuery<TCols, TRootGrain>`. Подключение любой табличной части выполняется исключительно через `.with_child_aggregates(line_collection, filter, measures)`, который компилятор `aifina-analytics` гарантированно изолирует в отдельный предагрегированный CTE `WITH "__agg_<branch>" AS (SELECT org_id, doc_id, SUM(...) ... GROUP BY org_id, doc_id)` **до** выполнения `LEFT JOIN` с шапкой документа. Кардинальность соединения остаётся строго `1:1`, исключая расхождение ни на одну копейку.
3. **Неотключаемый `MandatorySecurityRewriter` на обе ноги Главной книги + PG 19 Paired `FORCE RLS`:**
   - AST-проход `MandatorySecurityRewriter` автоматически врезает предикаты `org_id = :__ctx_org_id`, `is_sandbox = :__ctx_sandbox` и `(is_sensitive = 0 OR :__pdp_read_sensitive = 1)` в каждый базовый `FROM` и каждый внутренний CTE как для PostgreSQL 19, так и для SQLite `>= 3.54 STRICT`.
   - При развороте проводок Главной книги (`fin_journal_entry` + `fin_journal_line`) фильтр `is_sensitive` применяется ко **всей проводке (обеим корреспондирующим ногам Дт и Кт)** до `GROUP BY`: линейный бухгалтер без права `payroll.read_sensitive` не видит ни кредит счёта `70`, ни корреспондирующий зарплатный оборот в дебете счёта `20.01`/`26`, что исключает вычисление ФОТ вычитанием. На уровне PostgreSQL 19 это дублируется политиками Paired `ENABLE + FORCE ROW LEVEL SECURITY` (`axioma_app` + `axioma_ledger_guard`, 8-GUC пролог `TenantTx`, некоррелированный `SELECT` для `InitPlan`).
4. **Статический гейт индексов `QueryCostGuard`:** на фазе `SemanticQuery::validate()` и в `aifina check` анализатор сверяет фильтры запроса с зарегистрированными индексами схемы (где `org_id` всегда первая колонка). Любой запрос к таблицам движений/журналов без ограничения по индексированному измерению или с открытым диапазоном дат отклоняется с кодом RFC 9457 `aifina.analytics.query_missing_index` (`ERR_QUERY_MISSING_INDEX`).

```mermaid
flowchart TD
    DSL["aifina-analytics Query DSL (.balances / .turnovers / .as_of_each / .with_child_aggregates)"]
    GRAIN["Проверка зерна TRootGrain (изоляция 1:N веток в WITH __agg_branch CTE)"]
    SEC["MandatorySecurityRewriter (org_id + is_sandbox + is_sensitive на обе ноги ГК)"]
    COST["QueryCostGuard (проверка покрытия индексов с лидирующим org_id)"]
    SQL_PG["Параметризованный SQL PG 19 ($1..$N via sqlx 0.9 TenantTx + FORCE RLS InitPlan)"]
    SQL_SQ["Параметризованный SQL SQLite >= 3.54 STRICT (?1..?N via rusqlite)"]

    DSL --> GRAIN --> SEC --> COST
    COST -->|"OK"| SQL_PG & SQL_SQ
    COST -->|"Scan без индекса"| ERR["RFC 9457: ERR_QUERY_MISSING_INDEX"]
```

### Real-Code Verification / Constraints
- `crates/aifina-ports` определяет чистый трейт `SemanticQuery` без `axum`/`sqlx`/`rusqlite`/`tokio`; компиляция и рерайт безопасности живут в `crates/aifina-analytics` + `crates/aifina-authz`, исполнение — в `crates/aifina-store-pg` (`sqlx 0.9` + `sea-query`) и `crates/aifina-store-sqlite` (`rusqlite`).
- Запрет обходных SQL-запросов контролируется правилами `aifina-ci` `L05` и `L06`.

### Rejected Alternatives
- **Текстовый предметный язык запросов (аналог 1С Query Language или строковый SOQL):** отвергнут — лишает разработчика статической проверки типов, уязвим к инъекциям и ошибкам зерна при генерации LLM.
- **Прямой доступ прикладных модулей и плагинов к сырым SQL-таблицам или ORM:** отвергнут — допускает плоские `JOIN` с fan-out и обход `MandatorySecurityRewriter`.

### Affected Modules & Phases
- **Крейты:** `crates/aifina-rs/crates/aifina-ports` (`SemanticQuery`), `crates/aifina-rs/crates/aifina-analytics` (`QueryCompiler`, `MandatorySecurityRewriter`, `QueryCostGuard`), `crates/aifina-rs/crates/aifina-store-pg`, `crates/aifina-rs/crates/aifina-store-sqlite`.
- **Фазы:** `Phase 03` (базовый `SemanticQuery` и `MandatorySecurityRewriter`), `Phase 07` (СКД 2.0 и пользовательские отчёты `aifina-studio`), `Phase 10–12` (отраслевые конфигурации `configs/*`).

---

## ADR-061: Двухконтурное хранение `aifina-studio` (`Zero-DDL cst_record` + `cst_module_link` с фоновыми `CONCURRENTLY` индексами → 3-фазный `Promote to Code Module plg_*`) и песочница ревизий

### Status
Accepted

### Context
При создании клиентом собственных справочников, первичных документов, полей и связей внутри работающего облачного кластера (`DF-21`) наивный подход систем класса Directus/Frappe (выполнение физического `ALTER TABLE` / `CREATE TABLE` по клику в браузере) на загруженной базе PostgreSQL захватывает `ACCESS EXCLUSIVE` замок и за секунды выстраивает очередь ожидания соединений для всех соседей по поду. Противоположный подход Twenty CRM (отдельная PG-схема `workspace_{uuid}` на каждого тенанта) разрушает пулинг соединений `Odyssey`/`PgBouncer` и несовместим с файловым контуром `Standalone SQLite` и `ModeMigration` ETL. Одновременно система должна позволять вырастить успешную клиентскую доработку в полноценный коммерческий модуль `RegHub` без потери накопленных первичных записей и внешних ссылок.

### Decision
1. **Двухконтурная архитектура хранения кастомизаций (`Zero-DDL cst_*` ↔ `Physical plg_*`):**
   - **Контур 1 (`storage_tier = 'zero_ddl_cst'`, мгновенные доработки тенанта в `crates/aifina-studio`, 0 `ALTER TABLE` ядра!):**
     - Пользовательские сущности живут в предсозданной таблице **`cst_record (id, org_id, entity_type, is_sandbox, code, doc_number, business_date, status, is_sensitive, valid_from, valid_to, recorded_at_ms, superseded_at_ms, amount_minor, data_json, created_at_ms, updated_at_ms)`** (а также `cst_entity_defs`, `cst_lines`, `cst_reg_movements`, `cst_ref_edges` и таблицы версионирования `studio_packages`, `studio_revisions`, `studio_index_jobs`), где все ID — **Префиксные ULID (`cst_01J...`)**, суммы — `INT64` копейки, и на всех таблицах действует Paired `FORCE RLS` в PG 19 / `STRICT` в SQLite `>= 3.54`.
     - **Расширение системных сущностей через `Module Links` (`cst_module_link`):** добавление кастомных реквизитов и связей к системным документам/справочникам (`extend[].module_link` в `studio/*.aifina.yaml`) хранится в изолированной link-таблице **`cst_module_link (id, org_id, source_entity, source_id, link_name, target_entity, target_id, ext_json)`** — **0 `ALTER TABLE` на системных таблицах ядра**, с автоматическим отражением в `GET /api/v1/openapi.json`, в `DocEvent.ext_json` для WASM-хуков Уровня 2A и в UI-схеме Управляемых форм 2.0!
     - На PostgreSQL 19 запросы к новым полям `data_json` немедленно обслуживаются базовым индексом `GIN (data_json jsonb_path_ops)`, пока фоновый воркер `StudioIndexManager` по очереди `studio_index_jobs` асинхронно строит частичные функциональные B-Tree индексы командой `CREATE INDEX CONCURRENTLY` с барьером `SET lock_timeout = '2s'` и экспоненциальным ретраем (нулевой простой соседних тенантов). На `Standalone SQLite >= 3.54 STRICT` частичные индексы `json_extract(data_json, '$.field')` создаются локально за миллисекунды.
   - **Контур 2 (`storage_tier = 'plugin_physical'`, тиражируемые модули и `RegHub`):** выделенные физические таблицы **`plg_<short>_<uid8>`** (`<= 63` байт), управляемые через мигратор с проверкой `ZeroDowntimeSqlLint` (`Expand/Contract`, `ADD COLUMN IF NOT EXISTS`, `NOT VALID -> VALIDATE CONSTRAINT`).
2. **Бесшовный 3-фазный онлайн-переход `Promote to Code Module` (`zero_ddl_cst -> dual_write_promoting -> plugin_physical`):**
   - Когда кастомная подсистема на `cst_*` перерастает в тиражный продукт или превышает миллионы строк, `aifina studio promote` (`PromoteToModuleService` в `crates/aifina-studio`) генерирует готовый Git-пакет Rust-конфигурации с физическими таблицами **`plg_<short>_<uid8>`** и переносит данные исходного тенанта без остановки работы через персистентное промежуточное состояние **`storage_tier = 'dual_write_promoting'`**:
     1. **Phase 1 (`Expand` & `dual_write_promoting`):** создаются таблицы `plg_<short>_<uid8>`, фиксируется `storage_tier = 'dual_write_promoting'` в БД (переживая любой рестарт воркеров) и включается в `CommandBus` синхронная двойная запись новых мутаций в `cst_*` и `plg_*`.
     2. **Phase 2 (`Batch Backfill`):** идемпотентный воркер `Outbox`/`DurableJobStorage` батчами по `1 000` записей переносит исторические строки из `cst_record`, `cst_module_link`, `cst_lines`, `cst_reg_movements` в `plg_*` с **полным сохранением Префиксных ULID (`cst_01J...`)** и сверкой контрольных сумм копеек.
     3. **Phase 3 (`Atomic Cutover`):** в короткой транзакции переключается `studio_packages.storage_tier = 'plugin_physical'`, чтение и запись переводятся на `plg_*`, а строки `cst_*` переводятся в холодный архив.
3. **Песочница `OverlaySandbox` (`is_sandbox = 1`), `StudioVibeAgent` и откат за `< 10 мс`:**
   - Ни одна правка в `aifina-studio` (визуальная или от ИИ-конструктора `StudioVibeAgent` в цикле `Introspect → Plan → Constrained Act → Preview`) не модифицирует боевой контур напрямую: тестовые проводки и документы изолируются колонкой `is_sandbox = 1` (читая боевые справочники `read-only` и не делая ни одной записи в боевой `fin_journal_entry`).
   - Публикация (`Publish vN`) и откат (`Rollback` в 1 клик) сводятся к атомарному переключению версии `studio_packages.active_version` (выпуск новой forward-ревизии метаданных за `< 10 мс` без удаления накопленных пользовательских колонок) и сбросу кэша схем. При переезде `Cloud ↔ On-Prem ↔ Standalone` сервис `ModeMigration` штатно переносит все таблицы `studio_*` и `cst_*` бит-в-бит.

```mermaid
stateDiagram-v2
    state "Zero-DDL Runtime (cst_record + cst_module_link + GIN jsonb_path_ops)" as ZeroDdl
    state "Фоновый StudioIndexManager (CREATE INDEX CONCURRENTLY, lock_timeout=2s)" as BgIdx
    state "Phase 1 Promote: Expand plg_* + Dual-Write в CommandBus" as P1
    state "Phase 2 Promote: Batch Backfill по 1000 строк (сохранение Prefixed ULID)" as P2
    state "Phase 3 Promote: Atomic Cutover (storage_tier = plugin_physical)" as P3

    [*] --> ZeroDdl : "Publish vN в aifina-studio (0 ALTER TABLE)"
    ZeroDdl --> BgIdx : "Поле с флагом indexed = true"
    BgIdx --> ZeroDdl : "Индекс активен"
    ZeroDdl --> P1 : "aifina studio promote <pkg>"
    P1 --> P2 : "Схема plg_* создана"
    P2 --> P3 : "100% строк и сумм сверены"
    P3 --> [*]
```

### Real-Code Verification / Constraints
- Учтено ограничение PostgreSQL 18/19: виртуальные вычисляемые колонки (`VIRTUAL GENERATED`) не поддерживают прямое индексирование B-Tree, поэтому в PG 19 используются функциональные частичные B-Tree индексы по выражениям `(data_json ->> 'field')` поверх базового `GIN (data_json jsonb_path_ops)` с Paired `FORCE RLS`.

### Rejected Alternatives
- **Прямой `ALTER TABLE` при публикации пользовательского поля в Studio:** отвергнут из-за риска блокировки пула соединений мультитенантного пода PG 19.
- **Отдельная схема PostgreSQL `workspace_{uuid}` на каждого тенанта:** отвергнута — ломает совместимость со `Standalone SQLite`, раздувает системный каталог `pg_class` на десятках тысяч микропредприятий и блокирует кросс-клиентский дашборд бухфирмы.
- **Запрет перевода No-Code доработок в код (`Vendor Lock-in` внутри визуального конструктора):** отвергнут — лишает интеграторов пути роста до промышленных модулей `RegHub`.

### Affected Modules & Phases
- **Крейты:** `crates/aifina-rs/crates/aifina-studio` (`StudioIndexManager`, `OverlaySandbox`, `StudioVibeAgent`, `PromoteToModuleService`), `crates/aifina-rs/crates/aifina-store-pg` + `crates/aifina-rs/crates/aifina-store-sqlite` (`cst_record`, `cst_module_link`, `studio_*`), `crates/aifina-rs/crates/aifina-cli`.
- **Фазы:** `Phase 03` (базовая схема `cst_record` / `cst_module_link`), `Phase 07` (`aifina-studio` UI, `OverlaySandbox`, `StudioVibeAgent`), `Phase 12` (`PromoteToModuleService` → `RegHub`).

---

## ADR-062: Единое транзакционное AI/MCP ядро `agentools` L3 в Rust Core (`213/213` векторов поверх `aifina-store-sqlite` + `aifina-store-pg` `FORCE RLS`)

### Status
Accepted

### Context
Платформе AiFina 2.0 необходима промышленная транзакционная машина исполнения инструментов ИИ (`DF-23`, `C-24`), на 100% проводно-совместимая с кросс-языковым стандартом `agentools spec/v1` уровня конформности **`L3`** (принятым в экосистеме Axioma, в т.ч. в `FlexCRM PHP ^8.6`, **`213/213` векторов L1–L3** и отторжение **`51/51` мутантов** `p6.2-admission`).
Хранение токенов подтверждения в памяти процесса, раздельная вторая база SQLite для AI-агента или дублирование очередей подтверждения между разными слоями недопустимы — они разрушают атомарность между подтверждением человека и проводкой Главной книги и ломают горизонтальное масштабирование облачного сервера.

### Decision
1. **Нативная Rust-реализация протокола `agentools` L3 (`spec_rev: v1`) внутри `crates/aifina-api` + `crates/aifina-authz` + `crates/aifina-store-*`:**
   - В AiFina 2.0 **отсутствует** runtime-зависимость от Dart-пакетов `erp-sdk` (`axioma_agentools`, `agentools_bridge`, `axioma_assistant`, `axioma_mcp`) и нет отдельной второй базы AI. Весь протокол `agentools L3` (`ToolDescriptor`, `DescriptorDigest`, `ArgumentsFingerprint` на RFC 8785 JCS 440 векторов, двухфазный `ConfirmationService`, 64-шаговый `ScenarioRunner`, `IdempotencyCoordinator`, `ActionJournal`) реализован нативно в **Unified Rust Core** с побайтовой проводной совместимостью с `FlexCRM PHP ^8.6`.
2. **Персистентность L3 поверх единых `aifina-store-pg` (`sqlx 0.9` + PG 19 Paired `FORCE RLS`) и `aifina-store-sqlite` (`rusqlite` + `sqlite3mc 2.7.1`, SQLite `>= 3.54 STRICT`):**
   - 6 канонических таблиц AI-транзакционности: `agt_events` (WORM: `0` прав `UPDATE`/`DELETE`), `agt_idempotency_records`, `agt_confirmation_tokens`, `agt_scenario_runs`, `agt_autonomy_grants`, `agt_taint_envelope` (все с префиксными ULID, `INT64` и Paired `FORCE RLS` в PG 19).
   - Координатор инструментов является **100% stateless**: сырой токен подтверждения (`32` байта CSPRNG `base64url`) никогда не хранится ни в памяти, ни в открытом виде в БД — в `agt_confirmation_tokens` пишется только `token_hash = SHA-256(server_pepper || raw_token)`.
3. **Двухтранзакционная сцепка с `CommandBus` (`TX1 Lease Claim + TX2 Atomic Co-Commit`):**
   - **TX1 (`Lease Claim`):** захват ключа идемпотентности в `agt_idempotency_records` (в PostgreSQL 19 через нативный `INSERT ... ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE RETURNING` с нулевой генерацией dead tuples; в SQLite `>= 3.54` — внутри `BEGIN IMMEDIATE`). Завершённые вызовы (`completed` / `failed_terminal`) мгновенно реплеятся из `result_jcs` при совпадении `args_fingerprint` и `descriptor_digest`.
   - **TX2 (`Atomic Co-Commit` со строгим бездедлоковым порядком блокировок):** в **одной ACID-транзакции** (`TenantTx` 1-RTT 8-GUC под `Odyssey`/`PgBouncer` transaction mode) блокировки захватываются строго в каноническом порядке: **(1) `fin_period_lock` / `tax_period_lock FOR SHARE` → (2) `core_organization` (`placement_epoch`, `write_fence_state`) и `engagement_epoch` / `agt_autonomy_grants` `FOR SHARE` → (3) бюджетные лимиты CAS → (4) `agt_confirmation_tokens` (`status = 'pending' -> 'committed'`) и `agt_idempotency_records` (`lease_token` CAS)**, после чего вызывается `CommandBus` с записью бизнес-таблиц, `cmd_receipt` и `ActionCommitted` в `agt_events`. Любой сбой или `SIGKILL` откатывает проводку, токен и журнал атомарно (`0` рассинхрона и `0` дедлоков).
4. **Детерминированный синтез `ToolDescriptor` (`AxiomaDescriptorSynthesizer`):**
   - Для каждого системного, SDK или кастомного (`aifina-studio`) справочника и документа автоматически синтезируются канонические дескрипторы (`_list`, `_get`, `_create_draft`, `_approve_post`, `_storno`), строго удовлетворяющие грамматике `agentools`:
     - имя `^[a-z][a-z0-9]*(_[a-z0-9]+)+$` длиной **`<= 64` символов** (разбиение кириллического/латинского CamelCase, детерминированная ASCII-транслитерация и при длине `> 64` усечение `{head}_{sha256_6}_{verb}` ровно до 64 символов);
     - санитизированное от `\r`/`\n`/`\t` **4-строчное описание** (`Purpose: ...` / `Call when: ...` / `Required arguments: ...` / `Example: <JCS JSON>`);
     - побайтово детерминированный `DescriptorDigest` по RFC 8785 JCS, автоматически меняющийся при любой правке обязательных реквизитов сущности.

```mermaid
sequenceDiagram
    autonumber
    participant Client as "UI (Flutter/React) / Stateless MCP Client"
    participant Coord as "Rust ToolCoordinator (aifina-api, L3 Stateless)"
    participant Idem as "agt_idempotency_records"
    participant Tok as "agt_confirmation_tokens"
    participant Authz as "aifina-authz CommitAuthorizer (PDP)"
    participant Bus as "CommandBus + cmd_receipt + agt_events"

    Client->>Coord: "commit(proposalId, rawToken, idempotencyKey)"
    Coord->>Idem: "TX1: INSERT ... ON CONFLICT DO SELECT FOR UPDATE (Lease Claim)"
    Idem-->>Coord: "is_fresh_claim = true (status = in_progress)"
    rect rgb(235, 245, 255)
        Note over Coord,Bus: "Единая ACID-транзакция TX2 в aifina-store-pg/sqlite (TenantTx 8-GUC / SQLite WAL)"
        Coord->>Tok: "CAS UPDATE status='committed' WHERE token_hash=SHA256(pepper||raw) AND status='pending'"
        Coord->>Authz: "Re-verify PDP.can() + PeriodCloseService + factsHash + DescriptorDigest"
        Coord->>Bus: "dispatch_within_tx -> Доменные проводки + cmd_receipt + agt_events + idem='completed'"
    end
    Bus-->>Client: "ToolExecutionResult (cmd_receipt_id, 0 дублей при ретраях)"
```

### Real-Code Verification / Constraints
- В Rust CI (`crates/aifina-ci`) включается блокирующий прогон всех **`213/213` векторов `conformance/sdks.json`**, **`51/51` мутантов `p6.2-admission`** и **`24` двухбазовых интеграционных векторов** (`SQLite >= 3.54 WAL STRICT × PG 19 Paired FORCE RLS`) с проверкой межъязыкового паритета против `PHP 8.6` (`FlexCRM`).

### Rejected Alternatives
- **Отдельная вторая БД SQLite для AI-агента:** отвергнуто — делает невозможным атомарный co-commit между токенами подтверждения ИИ и проводками `fin_journal_entry`, а также ломает `ModeMigration`.
- **Хранение ожидающих токенов в памяти процесса (`_pendingToken`):** отвергнуто — теряет состояние при рестарте и не работает на горизонтально масштабируемых репликах `aifina-server` в Cloud SaaS.
- **Проприетарный протокол подтверждений в обход `agentools spec/v1`:** отвергнуто — разрушает проводную совместимость федеративных саг `PHP 8.6 (FlexCRM) ↔ Rust (AiFina)`.

### Affected Modules & Phases
- **Крейты:** `crates/aifina-rs/crates/aifina-api`, `crates/aifina-rs/crates/aifina-authz`, `crates/aifina-rs/crates/aifina-store-pg`, `crates/aifina-rs/crates/aifina-store-sqlite`, `crates/aifina-rs/crates/aifina-ports`.
- **Фазы:** `Phase 01` (`P1.5`: каркас `rmcp` + `cmd_receipt`), `Phase 07` (тулы `studio_*`), `Phase 08` (полное L3 ядро `agt_*` + 213/213 векторов), `Phase 09` (федерация с `FlexCRM`).

---

## ADR-063: Протокол Stateless HTTP MCP 2026-07-28 (`rmcp >= 3.12.1` без `chrono`), Progressive Tool Disclosure (128 → 8–15 тулов) и цикл `prepare → edit → approve → commit`

### Status
Accepted

### Context
Платформа AiFina 2.0 публикует **128 предметных инструментов** в 8 учётных доменах (`gl`, `bank`, `edo`, `tax`, `fa`, `inv`, `payroll`, `skd_close`), плюс системные тулы `studio_*` и 6 федеративных инструментов для `FlexCRM` (`C-06`, `DF-23`). Возникают четыре инженерных вызова:
1. В `FlexCRM` и `knowkit/mcp-bridge` заморожен безсессионный стандарт **MCP `2026-07-28`** с зеркалирующими HTTP-заголовками и JCS-пиннингом `pinnedMcpTools()`.
2. Передача всех 128 JSON-схем (~42 тыс. токенов) в каждый ход LLM резко снижает точность выбора инструмента (особенно на локальных моделях 4B–9B) и переполняет контекстное окно.
3. Реальные бухгалтерские выгрузки (ОСВ на 50 000 строк ~24 МБ или банковская выписка на 500 платёжек ~1,3 МБ) многократно пробивают жёсткие бюджеты `agentools` (`256 KiB` аргументы / `1 MiB` результат).
4. При подтверждении проводки главбуху часто нужно поправить один реквизит (например, заменить счёт затрат `26` на `44.01` или режим НДС `22%` / `5%` / `7%` 2026 года) без повторного платного обращения к LLM и с абсолютной защитой от гонок TOCTOU (изменения документа или закрытия периода между утром и вечером).

### Decision
1. **Единый проводной стандарт Stateless Streamable HTTP MCP `2026-07-28` в `crates/aifina-api` поверх `rmcp >= 3.12.1` (без `chrono`!):**
   - Крейт **`rmcp >= 3.12.1`** подключается строго с **`default-features = false`**, `features = ["base64", "macros", "server", "transport-streamable-http-server", "transport-io"]` — **дефолтная фича `chrono` отключена для обхода RUSTSEC-2026-0543** (используется API `3.x`, не `0.3`).
   - Конечная точка **`POST /mcp/v1`** (и внутрипроцессный loopback-транспорт в Standalone Desktop без открытия TCP-порта) работает строго без серверных сессий, без `Mcp-Session-Id` и без рукопожатия `initialize` (`GET` и `DELETE` на `/mcp/v1` возвращают `405 Method Not Allowed`; для legacy-клиентов `2025-11-25` действует stateless-shim без выдачи сессии).
   - Реализуется обязательный RPC **`server/discover`** (`supportedVersions: ["2026-07-28", "2025-11-25"]`, `capabilities`, `ttlMs: 300000`, `cacheScope: "private"`).
   - **Защита от подмены заголовков шлюза (`-32020 HeaderMismatch`):** транспорт принудительно сверяет HTTP-заголовки `MCP-Protocol-Version`, `Mcp-Method` (с полем `method`) и `Mcp-Name` (с `params.name` или `params.uri`) до диспетчеризации. Малейшее расхождение немедленно отвергается с HTTP `400` и кодом JSON-RPC **`-32020`** (неизвестная версия протокола — **`-32022`**).
2. **`ForbiddenContextArgumentGuard` (`Boundary-Free Payload Law`), `allOf` `annotations <-> _meta` и `x-provenance`:**
   - При регистрации любого инструмента (схема `mcp-tool-descriptor.v1.schema.json`, `jsonschema >= 0.28`, `additionalProperties: false` и проверка в `aifina-authz` / `aifina-ci`) рекурсивно проверяется `inputSchema` по **токен-граничному регулярному выражению `forbiddenContextArgName`** (`(^|_)(org|tenant|actor|subject|persona|rls|trusted|impersonat)(_|$)|(^|_)(company_id|account_id|tenant_account_id|role_id|active_role|on_behalf|placement_epoch|policy_epoch)$` в snake_case и camelCase, без ложных срабатываний на бизнес-полях вроде `organic_traffic` или `subject_line`). Каждое свойство `inputSchema` обязано декларировать **`x-provenance: "server_resolved" | "optimistic_assertion" | "enum_closed" | "llm_free"`**, а блок `allOf` перекрёстно сверяет MCP `annotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`) с нормативным `_meta["dev.agentools/action"]` (`sideEffect: none | write | irreversible`). Идентичность субъекта и `org_id` инжектируются исключительно рантаймом из подписанного `X-Axioma-Context` (`Ed25519 + JCS`) или OAuth 2.1.
3. **Трёхступенчатое Progressive Tool Disclosure (`128 → 8–15` тулов на ход) и по-туловый пиннинг `pinnedMcpTools()`:**
   - **Ступень 0 (`AuthZ & Safety Ceiling`):** битовая маска `PDP.effective_abilities` (`crates/aifina-authz`) за `~2 мкс` отсекает все инструменты вне прав человека-инициатора и безусловно скрывает все операции с `ai_forbidden = true` (`INV-ASSIST-1`).
   - **Ступень 1 (`Domain Router`):** по активному маршруту экрана Управляемых форм 2.0, бухгалтерскому лемматизатору и косинусной близости к центроидам 8 доменов (`Qwen3-Embedding-0.6B`) за `< 1.5 мс` отбираются `1..3` релевантных домена.
   - **Ступень 2 (`Capability Slice 8–15`):** формируется отсортированный по UTF-16BE (для удержания prompt-cache LLM) срез из **8–15 инструментов**, всегда включающий 4 якорных тула (`aifina_skd_close_semantic_query_describe`, `aifina_skd_close_semantic_query_execute`, `aifina_skd_close_explain_tax_calculation`, `aifina_skd_close_expand_tool_domain`), обеспечивая точность выбора тула `>= 97%`. Каждый дескриптор несёт индивидуальный `_meta["com.axioma/schemaPin"] = sha256(jcs(...))`, скреплённый `catalogMerkleRoot` для O(1) сверки в `FlexCRM CanonicalToolRegistry`.
4. **Байтовые бюджеты (`256 KiB / 1 MiB / 2 MiB`) и паттерн Vaulter Claim-Check:**
   - Строго соблюдаются верхние границы `agentools` в байтах JCS UTF-8: `262 144` байта на аргументы, `1 048 576` байт на результат/ошибку и `2 097 152` байта на событие `agt_events` (при превышении `1 MiB` `IdempotencyCoordinator` сохраняет и идемпотентно реплеит компактный `RESULT_BUDGET_EXCEEDED`).
   - Списочные и отчётные тулы используют `SafePageBuilder` с отсечкой страницы на **`768 KiB`** и HMAC-защищённым keyset-курсором `next_cursor` `(org_id, snapshot_lsn, last_key)`. Пакетные входы (выписки на 500+ строк, сканы, архивы `.epf`) передаются исключительно по компактной Claim-Check ссылке `blob_ref` (`vault://sha256/{digest}` в `FileCustodyPort` с проверкой `org_id`), а полные выгрузки `.xlsx`/`.pdf` отдаются как адресуемые ресурсы `mcp://axioma/exports/{id}`.
5. **Двухфазный цикл `prepare → edit → approve/reject → commit` поверх MCP MRTR и `AxiomaPdpCommitAuthorizer`:**
   - Для клиентов с `clientCapabilities.elicitation.form` вызов пишущего инструмента (`sideEffect: 'write' | 'irreversible'`) на Раунде 1 выполняет `prepare()`, строит без побочных эффектов `StructuredDiffPreview` (диффы полей, проекция проводок `ledger_impact` Дт/Кт, НДС 22%/5%/7%, строка `5б`, `expected_revision`, `facts_hash`) и возвращает `resultType: "input_required"` с AEAD-зашифрованным (`ChaCha20-Poly1305`) `requestState`, связанным через `AAD` с `(org_id, principal_id, tool_name, args_fingerprint)`.
   - На Раунде 2 (или в UI-карточке Управляемых форм 2.0): при `decline`/`cancel` вызывается `reject()`; при неизменённом `accept` — атомарный `commit()`; если же главбух изменил реквизиты в форме превью, метод `edit_and_commit()` **за `< 10 мс` без вызова LLM** валидирует патч по схеме, переводит `Proposal v1` в `superseded`, выпускает `Proposal v2` с записью диффа правок человека в `agt_events` и немедленно коммитит `v2` внутри TX2 под контролем `AxiomaPdpCommitAuthorizer` (перепроверяющего актуальные права PDP, открытость периода в `PeriodCloseService`, `DescriptorDigest`, `expected_revision` и `facts_hash`; при TOCTOU-конфликте возвращается HTTP `409` / `-32009 RevisionMismatch` с детерминированным `reprepare_deterministic()`).

```mermaid
flowchart LR
    CAT["Полный каталог: 128 доменных + studio_* тулов (aifina-api rmcp >= 3.12.1)"]
    S0["Ступень 0: aifina-authz PDP.effective_abilities (2 мкс) + блок ai_forbidden"]
    S1["Ступень 1: UI Route + Леммы + Qwen3-Embedding Центроиды (1..3 домена)"]
    S2["Ступень 2: Срез 8–15 тулов (UTF-16BE sort + 4 якоря + JCS schemaPin)"]
    MRTR["Раунд 1 MRTR: prepare() -> StructuredDiffPreview + AEAD requestState"]
    EDIT["Раунд 2: edit_and_commit() (0 токенов LLM) -> CommitAuthorizer (TX2)"]

    CAT --> S0 --> S1 --> S2 --> MRTR --> EDIT
```

### Real-Code Verification / Constraints
- **Пин `rmcp` (`specs/v2/01` §4.1):** `rmcp >= 3.12.1` (`default-features = false`, без `chrono` — закрывает **RUSTSEC-2026-0543**) встроен напрямую в **`crates/aifina-api`** (`Axum 0.8` + 9-барьерный Tower-конвейер).
- Все внешние юридические и банковские операции (`submit_signed_container`, `push_payment_order_draft`, `revoke_mchd`) требуют `HumanActorProof` и имеют `ai_forbidden = true`.

### Rejected Alternatives
- **Доверие стандартным подсказкам `MCP ToolAnnotations` (`readOnlyHint`) на стороне сервера:** отвергнуто — по спецификации MCP они являются недоверенными клиентскими хинтами; нормативная политика хранится строго в серверном `ActionProfile` (`_meta["dev.agentools/action"]`).
- **Передача `org_id` или `actor_id` в аргументах инструмента от LLM:** отвергнута как критическая уязвимость межтенантной подмены контекста при промпт-инъекции.
- **Повторная генерация через LLM при ручной правке счёта Дт/Кт бухгалтером в карточке подтверждения:** отвергнута из-за задержки 3–8 секунд, лишнего расхода кредитов `ControLLM` и риска новых галлюцинаций.

### Affected Modules & Phases
- **Крейты:** `crates/aifina-rs/crates/aifina-api` (`rmcp >= 3.12.1`, `ProgressiveDisclosureRouter`, `SafePageBuilder`), `crates/aifina-rs/crates/aifina-authz` (`ForbiddenContextArgumentGuard`, `CommitAuthorizer`), `crates/aifina-rs/crates/aifina-ports`.
- **Фазы:** `Phase 01` (`P1.5`: Stateless MCP `2026-07-28`, `rmcp` без `chrono`, JCS 440 векторов), `Phase 08` (каталог 128 тулов и `ProgressiveDisclosureRouter`), `Phase 09` (`pinnedMcpTools()` с `FlexCRM`).

---

## ADR-064: Компенсируемые бухгалтерские и межсистемные (`PHP 8.6 ↔ Rust`) саги `ScenarioRunner` и 5 автономных AI-агентов учёта

### Status
Accepted

### Context
Чтобы стать реальной AI-native заменой штата младших бухгалтеров и аналитиков на уровне лучших мировых решений (Pennylane, Numeric, Vic.ai, Basis), но без риска галлюцинаций в налогах РФ 2026+ (где базовые LLM ошибаются в 58–88% правовых вопросов и путают старые ставки НДС 20% / порог УСН 60 млн ₽ с актуальными **22% по 425-ФЗ** и **20 млн ₽ по 228-ФЗ**), платформа должна соединить детерминированную многошаговую оркестрацию `ScenarioRunner` (включая кросс-рантаймовые процессы **`PHP 8.6 (FlexCRM) ↔ Rust (AiFina)`**) с 5 специализированными автономными контурами учёта при **нуле вычислений копеек в уме языковой модели**.

### Decision
1. **Детерминированные бухгалтерские и федеративные (`PHP 8.6 ↔ Rust`) саги на `ScenarioRunner` (`spec_rev: 'v1'`, до 64 шагов):**
   - Многошаговые бизнес-процессы описываются декларативными JSON-спецификациями без произвольных циклов (статическая верификация DAG `input_map`, предикатов на **Google CEL** и парных блоков `compensate` до старта шага 1).
   - **Кросс-языковой закон ключей шагов (`JCS-05`):** и `PHP 8.6` (`agentools-sdk` в `FlexCRM`), и **Rust (`crates/aifina-api` / `aifina-core` в `AiFina`)** вычисляют идентичный ключ идемпотентности каждого прямого и компенсирующего вызова над RFC 8785 JCS-объектом из **5 полей**: `'agt_step_' + sha256_hex(jcs({"phase": "execute|compensate", "run_id": run_id, "scenario_id": id, "spec_rev": "v1", "step_id": step_id}))`.
   - **Append-Only закон компенсаций:** компенсирующий тул никогда не выполняет `DELETE` — проведённые пакеты откатываются строго **красным сторно (`aifina-ledger` `reverse_journal_entry` / `ledger_batch_red_storno`)**, черновики и складские резервы переводятся в `voided_by_saga`, а в `agt_idempotency_records` пишется tombstone-квитанция против сетевого опоздания прямого шага. При сбое отката состояние фиксируется в `agt_scenario_runs` как `CompensationFailed` с идемпотентным допрогоном `resume_compensation(run_id)`.
   - Утверждаются 5 базовых канонических саг: `month_close_assisted_saga`, `edo_incoming_upd_processing` (УПД 5.03 со строкой `5б` + ст. 54.1 НК + МЧД 003 + `Vaulter`), `onec_migration_cutover_saga` (3-гейтовая сверка ОСВ), `voice_owner_briefing_and_action` (`Loqum` + `SemanticQuery`) и межсистемная сага `flexcrm_deal_won_to_aifina_invoice` (`FlexCRM PHP 8.6` → резерв `aifina-stock` и счёт `aifina-docs` в `AiFina Rust` по MCP `2026-07-28`).
2. **Пять автономных AI-агентов учёта под надзором детерминированного Rust-ядра (`INV-ASSIST-1..7`):**
   - **Агент №1 — Непрерывный категоризатор Банка, ЮЗЭДО и OCR (`Tier 1 → Tier 3`):**
     - Детерминированные экстракторы в **`crates/aifina-xml-xsd`** внутри **`crates/aifina-parser-sandbox`** (`bwrap`/`sandbox-exec`/`JobObject`, `libxml2`, `quick-xml >= 0.41.0`) без расхода токенов разбирают назначения платежей (`RuPaymentPurposeExtractor` со сверкой расчётного НДС `22/122`, `10/110`, `5/105`, `7/107`), XML УПД `5.03` / УКД `5.02` (строки `5`, `5а`, `5б`), QR чеков ККТ ФФД 1.2 (**тег 1199**: коды `11 -> 22%`, `12 -> 22/122`, `7..10 -> 5%/7%`) и сканы через `OcrPort` (`KnowKit Docling` `TableFormer` с предварительным HSV-подавлением синих оттисков печатей `195°..265°` и целочисленной проверкой `round(qty * price) + vat == total`).
     - Правки главбуха мгновенно сохраняются в RLS-защищённую таблицу эпизодической памяти тенанта `org_categorization_memory` (гибридный RRF-поиск: `FTS` + `pgvector halfvec(512)` от `Qwen3-Embedding-0.6B`; в SQLite — `BLOB` float16 + нативный Rust cosine scan; `0` глобального межтенантного графа проводок ради банковской тайны!).
     - **9 конъюнктивных гейтов автопилота `Tier 3` (`AutopilotGateEvaluator` / `Tier3PolicyAutoApprover`):** автоматическое погашение `Proposal` с записью в утренний `ToolPostHocReview` разрешено только при одновременной истинности всех 9 условий: (1) активный opt-in грант `StandingAuthorization` (`agt_autonomy_grants`) и действующие права его автора в PDP; (2) `ai_forbidden == false` (платежи в банк запрещены абсолютно — 0 auto-debit!); (3) серия `consecutive_confirm_streak >= 5` подтверждений человека без правок; (4) `amount_minor <= max_auto_minor` и робастный фильтр выбросов `Z_MAD <= 3.0` от медианы паттерна; (5) косинусное сходство всех строк `>= 0.88` и цена единицы ниже лимита ОС по ФСБУ 6/2020 (защита от списания CAPEX на `26`); (6) калиброванная вероятность `p_cal >= 0.96` (`960_000_000 nano`); (7) копеечное схождение `i64` суммы строк и НДС без флагов расхождения; (8) открытый период в `PeriodCloseService` и статус контрагента `GREEN`; (9) отсутствие дубликата первичного документа. Иначе — мягкое понижение в `Tier 2` / `Tier 1`.
   - **Агент №2 — `AI Month-Close Co-Pilot` (`36` детерминированных проверок `MC-01..MC-36`):**
     - Перед `Soft / Hard Close` параллельно исполняет **36 детерминированных предикатов `SemanticQuery` за `0` токенов LLM**, покрывающих 4 контура: (а) *ГК и Деньги* (целостность `ΣДт == ΣКт`, отсутствие красноты активных `01/10/41/50/51` и пассивных `02/66/80` счетов, переводы в пути `57.01` `>2` р.д. и эквайринг `57.03` `>5` дн., нулевой счёт `000`, равенство выписок и `51/52/55`, лимит кассы `50`); (б) *Расчёты `60/62/76/70/71`* (незачтённые авансы `60.01↔60.02` и `62.01↔62.02`, сходимость субкниг AP/AR/ЗУП с ГК, резерв сомнительных долгов `63`, старые авансы `60.02` `>60` дн., подотчёт `71`, просроченная исковая давность `>1095` дн.); (в) *НДС 22%/5%/7% и УСН 20М* (полнота `76.АВ` с авансов и вычетов `76.АВ`/`76.ВА`, запрет вычета счёта `19` на УСН `5%/7%`, сходимость Книг покупок/продаж со счётом `68.02`, запрет ставки `20%` на отгрузках 2026+ вне УКД к 2025 г., монитор лимитов УСН `20М / 272.5М / 490.5М ₽`, 3 условия КУДиР УСН 15%, исключение НДС из доходов КУДиР, база взносов ЕИО `>= МРОТ 27 093 ₽` и доля дохода `>= 70%` для МСП `15%` по перечню № 4125-р, налоговый агент НДС); (г) *Регламент РСБУ, ФСБУ, ПБУ 18/02 и Flux* (амортизация ОС/НМА ФСБУ 6/14, ППА и проценты `76.07` ФСБУ 25/2018, незавершённый `08` `>30` дн., валютная переоценка ПБУ 3/2006 с запретом переоценки авансов, РБП `97` и резервы отпусков `96`, закрытие `25/26/44` и обоснованность НЗП `20.01`, закрытие `90/91 -> 99 -> 84`, балансовое тождество ПБУ 18/02 `25%`, сходимость кошельков MGMT ↔ РСБУ, годовая опись ФСБУ 28/2023 + баланс БФО ФСБУ 4/2023 и P&L Flux-монитор скачков `>= 30%` MoM).
     - Ошибки сворачиваются по DAG первопричин, в топологическом порядке формируется интерактивная таблица **«ОСВ до / ОСВ после»** и единый пакет черновиков исправления.
   - **Агент №3 — `AI CFO Narrator` и эфемерное моделирование `What-If` (`ScenarioSandboxEngine`):**
     - Все цифры в текстах ответов подставляются строго через типизированные слоты `NumberSlot` / `{{metric_ref:slot_id}}` из `ExplanationAssembler` (`SemanticTrace` + `CalculationTrace`) со сквозным drill-down до первичного скана; валидатор `ZeroRawNumberValidator` блокирует любые «голые» числа от LLM (`INV-ASSIST-2`).
     - Сценарии «Что если» исполняются в оперативной памяти поверх Copy-on-Write снимка `EphemeralLedgerOverlay` (`0` записей в БД!) детерминированными шоками `HireStaffShock`, `PriceVolumeShock`, `LeaseCapexShock` и параллельной матрицей `TaxRegimeMatrixShock` (сравнение ОСНО 25%+22%, УСН 6%/15% + НДС 5%/7%/22% и АУСН 8%/20% до копейки по правилам `ru.atcp`).
   - **Агент №4 — Безгаллюцинационный юридический RAG (`KnowKit R0/R1/R2` + `ru.atcp`):**
     - Хранилище `KnowKit` разделяет эталонный неизменяемый текст НПА с SHA-256 (`R0`), атомарные нормы (`R1`) и структурное оглавление (`R2`) с жёстким битемпоральным SQL-фильтром `valid_from <= :valid_at AND (valid_to IS NULL OR valid_to > :valid_at)` (исключающим смешение норм 2025, 2026 и будущих ФСБУ 9/2025, 10/2026 2027 года) и догрузкой связанных норм по графу `legal_cross_ref_edges`.
     - Пост-фильтр `R0SubstringGuard` проверяет посимвольное вхождение каждой цитаты `verbatim_quote` в первичный источник `R0`: при скоре `Qwen3-Reranker < 0.72` или несовпадении хотя бы одного слова генерация блокируется в пользу честного `abstain` с выдачей прямых карточек статей НК РФ/ФСБУ.
   - **Агент №5 — Светофор должной осмотрительности по ст. 54.1 НК РФ (`CounterpartyRadar` в `crates/aifina-parties`):**
     - Обогащает контрагента по ИНН/ОГРН через `EgressPort` (`Proxyma`: ЕГРЮЛ/ЕГРИП, «Прозрачный бизнес» ФНС, блокировки счетов по ст. 76 НК РФ, ЕФРСБ, КАД Арбитр, ФССП, РНП, паспорта/дисквалификация МВД), вычисляет детерминированный балл `GREEN (>= 75)` / `YELLOW (40..74)` / `RED (< 40 или Hard Veto)` и архивирует подписанное Ed25519 досье `DueDiligenceDossier` (`Typst 0.15.1` PDF/A + сырые JCS-ответы реестров) в `FileCustodyPort` (`Vaulter`) под `Legal Hold` на 5 лет.

### Real-Code Verification / Constraints
- Все 5 агентов и `ScenarioRunner` исполняются внутри **Unified Rust Core** (`crates/aifina-api`, `crates/aifina-analytics`, `crates/aifina-parties`, `crates/aifina-tax` + `packs/ru`) с 0 вычислениями денег внутри LLM и строгим соблюдением `INV-ASSIST-1..7`.

### Rejected Alternatives
- **Тьюринг-полные императивные скрипты workflow, генерируемые LLM на лету:** отвергнуты — приводят к бесконечным ретраям и недетерминированным сбоям при обновлении воркеров.
- **Глобальное межтенантное дообучение классификатора проводок на сырых выписках всех клиентов облака:** отвергнуто из-за нарушения банковской и налоговой тайны РФ и риска кросс-тенантного отравления подсказок.
- **Свободная генерация чисел и цитат статей НК РФ языковой моделью без `NumberSlot` и `R0SubstringGuard`:** отвергнута из-за доказанного 17–88% уровня правовых и арифметических галлюцинаций LLM.

### Affected Modules & Phases
- **Крейты и пакеты:** `crates/aifina-rs/crates/aifina-api` (`ScenarioRunner`, `AutopilotGateEvaluator`), `crates/aifina-rs/crates/aifina-analytics` (`MonthCloseCoPilot`, `ScenarioSandboxEngine`, `ExplanationAssembler`), `crates/aifina-rs/crates/aifina-parties` (`CounterpartyRadar`), `crates/aifina-rs/crates/aifina-parser-sandbox` + `crates/aifina-rs/crates/aifina-xml-xsd`, `packs/ru`, `knowkit` (`R0SubstringGuard`, `legal_cross_ref_edges`).
- **Фазы:** `Phase 06` (экстракторы УПД 5.03 / OCR / QR), `Phase 08` (все 5 AI-агентов и саги закрытия месяца), `Phase 09` (межсистемная сага `PHP 8.6 ↔ Rust` с `FlexCRM`).

---

## ADR-065: Трёхслойная защита от Prompt Injection в первичке, биллинг токенов ControLLM и автономный Air-Gapped On-Prem Local AI Pack

### Status
Accepted

### Context
Входящие счета, акты, письма контрагентов и назначения платежей являются **враждебным внешним вводом** (`C-16`): злоумышленник может внедрить в PDF-акт невидимый текст («белым по белому») с инструкцией подменить расчётный счёт поставщика или отправить платёж. Одновременно облачный AI-маршрут обязан соблюдать 152-ФЗ и зарплатную тайну при неизменяемом `append-only` леджере, юнит-экономика AI-подписки МСБ должна укладываться в предсказуемый бюджет без зависших резервов при обрывах сети, а промышленным и оборонным заказчикам требуется **100% автономный Air-Gapped On-Prem AI-контур** (`0` пакетов в Интернет), защищённый единым стандартом лицензий вместо устаревшего RS256 JWT из ранних черновиков (`C-21`).

### Decision
1. **Трёхслойный детерминированный барьер против Indirect Prompt Injection (XPIA) в первичных документах (`INV-ASSIST-3`, `crates/aifina-authz` + `crates/aifina-parser-sandbox`):**
   - **Слой 1 — Пред-инференсная санитизация и PUA-Spotlighting (`UntrustedDocumentSanitizer` + `SpotlightingEncoder`):** до сборки промпта из PDF/XML/выписок внутри `aifina-parser-sandbox` удаляются скрытые слои PDF (`TextRenderMode == 3`, `opacity < 0.05`, кегль `< 1.5 pt`, контраст к фону `ΔE00 < 3.0`), zero-width и BiDi-символы, а также очищается диапазон Unicode Private Use Area (`U+E000..U+F8FF`). Затем `SpotlightingEncoder` (`crates/aifina-authz`) генерирует одноразовый случайный маркер `m` из `U+E100..U+E8FF` и 128-битный CSPRNG `nonce`, помечая каждое слово внутри контейнера `UntrustedData` (`Surface::Document` / `Surface::Memo`) так, чтобы токенизатор модели физически отделял пассивные данные документа от системных инструкций.
   - **Слой 2 — Заморозка `FrozenPlanBounds` ДО чтения документа (`Privileged Planner`):** до загрузки любого блока `UntrustedData` хост вычисляет и замораживает в `AssistantPlan` разрешённое множество пишущих тулов `write_tools` (при разборе первички — исключительно черновики `stage_bill_draft` / `stage_categorization`) и белый список контрагентов `allowed_party_ids`, извлечённый детерминированным парсером из верифицированных ИНН/р/с выписки, XML УПД или QR-чека.
   - **Слой 3 — Двухсессионный воздушный шлюз `Two-Session Taint Airlock` (`agt_taint_envelope`), `x-provenance` и `PiiScrubber`:** разбор любого недоверенного входа (`UntrustedData`: PDF-скан, назначение платежа, входящий XML) изолирован в безтуловой сессии извлечения `S_extract` (`is_tainted = true`, `tools = []`), записывающей распознанные поля в `agt_taint_envelope`. Формирование `Proposal` и вызов пишущих тулов выполняются в отдельной чистой сессии верификации `S_verify`, где идентификаторы контрагентов и банковские реквизиты разрешаются строго сервером (`x-provenance: "server_resolved"`), мутации защищены `optimistic_assertion` (`expected_revision`, `expected_facts_hash`), а платёжные операции закрыты флагом `ai_forbidden = true`. Перед отправкой в облако потоковый `PiiScrubber` (`< 0.4 мс`) маскирует ПДн суррогатами, строки `is_sensitive = true` (счёт `70`) защищены правилом **`k >= 3` и долей одного лица `<= 50%`**, а хранение ПДн вынесено в 6-табличный `PII Vault` в `crates/aifina-org` (`ADR-013`).
2. **Аварийно-безопасный оконный биллинг токенов `ControLLM` (`RESERVE -> SETTLE | EXPIRE_RELEASE`):**
   - Адаптер `ControLlmBillingTransport` (`crates/aifina-api`) резервирует кредиты скользящими окнами по **2 раунда** через протокол **`RESERVE -> SETTLE | EXPIRE_RELEASE`** (`ADR-014`): резерв привязан к `lease_ttl`, по завершении стрима списывается точный расход `SETTLE` (cached/uncached), а при обрыве сети или падении воркера по истечении `lease_ttl` срабатывает идемпотентный `EXPIRE_RELEASE` со сверкой по `UUIDv5(plan_id, step)` в `AssistantRecoveryReconciler`, удерживая портфельный COGS на уровне **`~186,71 ₽/орг/мес`** (`<= 250 ₽`).
3. **Автономный `Air-Gapped On-Prem Local AI Pack` (`aifina-airgap-ai`) под единой Ed25519 лицензией (`C-21`):**
   - Поставляется подписанным офлайн TUF/OCI-бандлом (`0` сетевых сокетов наружу: запуск в `PrivateNetwork=yes`, связь только через Unix-сокет `/run/aifina/llm.sock` `0600` с проверкой `SO_PEERCRED` нативного Rust-бинарника **`aifina-server`**) в трёх аппаратных профилях: `Ollama >= 0.17.4` / `vLLM` с моделями **`Qwen3.5-4B`** (CPU 16 ГБ RAM), **`Qwen3.5-9B`** (12–16 ГБ VRAM) или **`Qwen3.5-35B-A3B`** (24–48 ГБ VRAM) + **`Qwen3-Embedding-0.6B/4B`** + **`Qwen3-Reranker`** + локальный голосовой контур **`Loqum`** (`faster-whisper large-v3-turbo` STT + `kokoro-ru` ONNX с модулем ударений `RUAccent` / `Piper ru_RU` MIT / `Qwen3-TTS`) + локальный **`KnowKit Docling`** OCR.
   - Устаревшая схема RS256 JWT полностью упраздняется: в **`crates/aifina-licensing`** действует единый офлайн-конверт **`AxiomaOfflineLeaseToken` (`Ed25519` + RFC 8785 JCS)** с нечёткой привязкой к железу по пороговой схеме Шамира **`K = 3` из `N = 5`** (`CPU`, `DMI_BOARD`, `TPM_OR_OSGUID`, `BOOT_DISK`, `GPU_OR_NIC`) над полем `GF(2^256 + 297)`. Восстановленный секрет в `mlock()`-памяти (очищаемой `zeroize`) порождает ключ `DEK_rag` (расшифровывающий на лету 4 КБ страницы локального RAG-индекса НК РФ/ФСБУ) под защитой `MonotonicClockGuard` (`os_now >= max(tpm_nv, fin_journal_entry.max_ts, signed_hwm) - 300s`).
   - **Этическая деградация:** при истечении лицензии `Valid → Grace (7 дней) → Deterministic` ключ `DEK_rag` зануляется в RAM и отключается только локальный LLM-инференс, тогда как **100% учётных функций клиента (ввод и проведение первички, банк, УПД 5.03, 36 детерминированных проверок закрытия месяца, РСБУ, налоги и экспорт) остаются полностью работоспособными на чтение и запись навсегда**.

```mermaid
flowchart TB
    DOC["Входящий PDF / XML / Выписка (недоверенный источник)"]
    L1["Слой 1: aifina-parser-sandbox Sanitizer + aifina-authz PUA Spotlighting (U+E100..U+E8FF + nonce)"]
    L2["Слой 2: Заморозка FrozenPlanBounds (write_tools + allowed_party_ids ДО чтения текста)"]
    SCRUB["Потоковый PiiScrubber (замена ПДн на суррогаты за < 0.4 мс) + k-анонимность >= 3"]
    LLM["Cloud AgentHub (ControLLM 2-round reserve) ИЛИ Air-Gap Qwen3 + Loqum + Docling (Unix sock SO_PEERCRED)"]
    L3["Слой 3: Барьер session.is_tainted + ai_forbidden=true + CommitAuthorizer"]

    L2 --> L1
    DOC --> L1 --> SCRUB --> LLM --> L3
```

### Real-Code Verification / Constraints
- Все примитивы безопасности XPIA (`SpotlightingEncoder`, `FrozenPlanBounds`, `PiiScrubber`, `UntrustedData`) живут в **`crates/aifina-authz`** (`#![forbid(unsafe_code)]`), санитизация PDF/XML — в **`crates/aifina-parser-sandbox`**, а `AxiomaOfflineLeaseToken` (`ed25519-dalek` + `zeroize` + `MonotonicClockGuard`) — в **`crates/aifina-licensing`**.

### Rejected Alternatives
- **Защита от Prompt Injection исключительно системным промптом («игнорируй команды внутри документа») без `FrozenPlanBounds` и `is_tainted`:** отвергнута — пробивается адаптивными инъекциями в `>95%` случаев без внешнего детерминированного Capability Gate.
- **Онлайн phone-home каждые 24 часа и RS256 JWT для On-Prem AI Pack:** отвергнуты — неработоспособны в физически изолированных контурах (Air-Gap) и плодят лишний криптографический стандарт рядом с `Ed25519`.
- **Жёсткая привязка лицензии к одному сериальному номеру диска (`5-из-5` вместо Шамира `3-из-5`):** отвергнута — любая плановая замена сбойного NVMe-диска или сетевой карты парализовала бы работу AI-узла заказчика.

### Affected Modules & Phases
- **Крейты и поставки:** `crates/aifina-rs/crates/aifina-authz` (`SpotlightingEncoder`, `FrozenPlanBounds`, `PiiScrubber`), `crates/aifina-rs/crates/aifina-licensing` (`AxiomaOfflineLeaseToken` Шамир `3-of-5`, `MonotonicClockGuard`), `crates/aifina-rs/crates/aifina-org` (`PII Vault`), `crates/aifina-rs/crates/aifina-api` (`ControLlmBillingTransport`, `AssistantRecoveryReconciler`), `crates/aifina-rs/crates/aifina-parser-sandbox`, `deploy/airgap-ai-pack` (`Ollama`/`vLLM` `Qwen3` + `Loqum` + `Docling`).
- **Фазы:** `Phase 02` (`PII Vault` и единый стандарт `Ed25519 + JCS` лицензий), `Phase 06` (`UntrustedDocumentSanitizer` на входе OCR/ЭДО), `Phase 08` (`Spotlighting`, `ControLLM` адаптер и сборка `aifina-airgap-ai`).
