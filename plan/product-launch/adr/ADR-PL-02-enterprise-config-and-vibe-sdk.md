# ADR-PL-02: Архитектура «AiFina Предприятие» (`configs/enterprise`), Clean Core Level A и AI/Vibe-Coding SDK

> **Статус:** `ACCEPTED` (Синтез `DR-03 + DR-04`, арбитраж консилиума Gemini 4 Neon XHigh + GPT-6.3 Astra xH + Claude Opus 5.5)  
> **Закрывает развилки:** `DF-05`, `DF-06`, `DF-07`, `DF-08`, `OQ-01`  
> **Связанные швы:** `DR-03 ↔ DR-04`, `DR-03 ↔ DR-09`  
> **Целевые вехи:** Слой 1 (`W1-M6`, `W1-M8`) · Слой 2 (`W2-02`)

---

## 1. Контекст и принятый вердикт

Нужно построить продуктовую редакцию **«AiFina Предприятие»** и удобный SDK для доработок людьми и ИИ-агентами поверх уже существующих в `HEAD` `axioma-studio`, `axioma-ir-v2.schema.json`, `aifina-docs` WIT (`doc-posting-hook`) и 5 отраслевых крейтов `configs/{trade,payroll,holding,construction,marketplaces}` (~15.2k LOC) — **без форка ядра и без merge-ада 1С**.

### Принятые решения
1. **Четырёхслойная граница + 5-й слой сторонних модулей (`DF-05`):**
   - **Слой 1 — `ERP SDK` (`axioma-*`, 0% учёта/налогов/страновых токенов):** `CatalogDef`, `DocumentDef`, `InfoRegisterDef`, `AccumRegisterDef`, `WorkflowDef`, `PrintFormDef` (Typst 0.15.1), `SemanticQuery`, `UiSchemaV2`, `CatalogGuard`, `ExtensionAbility`.
   - **Слой 2 — `AiFina SDK` (`aifina-*` + `packs/*`):** 9 Core-модулей, C0/C1/C2/C3 контракты, `PostingDelta`, `ΣДт == ΣКт`, `fin_entry_seal`, `.atcp`.
   - **Слой 3 — `AiFina Базовая`:** базовый учёт + регламентированная отчётность (через `packs/<iso>`).
   - **Слой 4 — `AiFina Предприятие` (`configs/enterprise`, слот `conf:enterprise`):** тонкий горизонтальный корпоративный слой (проекты/ЦФО `ent_project`, договоры с этапами `ent_contract` + `ent_contract_stage`, прайс-листы `ent_price_list`/`ent_reg_item_price`, заказы клиентов `ent_sales_order`, резервы `ent_acc_stock_reserve`, этапы проектов `ent_project_milestone`, характеристики `ent_item_variant`, маршруты согласования, Typst-формы, СКД 2.0). В `configs/enterprise` запрещён хардкод РФ (`RUB`, `"ЗК"`, счета РСБУ) — валюта, нумерация и шаблоны подставляются из активного `packs/<iso>`.
   - **Слой 5 — Сторонние расширения (`plg_*`, PubHub):** декларативные сущности + WASM-хуки + UI L1/L2 (и L3 в W2).

2. **Композиция Hub-and-Spoke (`OQ-01`):**
   - `configs/enterprise` — **мета-конфигурация**, публикует версионированные capabilities `ent:{project,contract,pricing,reserve,approval}@1.0`.
   - Существующие 5 `configs/{trade,payroll,holding,construction,marketplaces}` **не сливаются в монолит** — подключаются через `optional_capabilities` (при `Capability::Absent` штатно деградируют, `CatalogGuard` скрывает опциональный слот).
   - Осиротевший `configs/catering/posting.rs` удаляется (живой общепит в `aifina-bridges`).

3. **Физическая модель хранения и гармонизация с живым кодом (`DF-06`):**
   - **Канонический IR = живой `axioma.ir.bundle.v2`** (`plan/examples/schemas/axioma-ir-v2.schema.json`) + `IrKeyLedger` (имена таблиц `plg_<short>_<uid8> <= 63B`). Все YAML-манифесты (`enterprise-config.v2.yaml`, `*.aifina.yaml`) компилируются в `AxiomaIrBundle`.
   - **Гибридное хранение:** `configs/enterprise` (`ent_*`) сразу компилируются в `storage_tier: plugin_physical` (типизированные таблицы PG19 + SQLite3MC, в 7 879× быстрее JSONB на `SliceLast`); сторонние малые сущности (`<100k` строк) стартуют в `zero_ddl_cst` (`cst_record` + `cst_module_link`) с путём 3-фазного онлайн-промоушена `promote/*` в Волне 2.
   - **`AxiomaEntityEnvelope` (неотключаемая инъекция `axioma-schema-gen`):** `tenant_id` (1-я колонка всех PK/индексов под `FORCE RLS`), `id` (`PrefixedUlid` `TEXT`; для `ent_contract_stage` префикс **`csg_`**, устраняя коллизию с `cst_`!), `is_sensitive`, `direction_scope`, `row_version`, `sync_class` (`MASTER_BIDI | DOC_OWNER_WINS | REF_DOWNSTREAM | LEDGER_APPEND | LOCAL_ONLY`).
   - **Деньги и количества (L0 #1):** в БД только `i64 *_minor` + `currency_code` (без дублирующего `price_str`); в первичных документах (`ent_sales_order.lines`) количество `i128` (`10^11`, строкой на проводе), в регистрах склада `qty_micro` (`i64`, `10^6`).
   - **Zero-Reposting `AccumRegister`:** пара `*_mov` + `*_tot` (месячные бакеты + сентинель `'9999-12-01'`, `block_strict_pit` ~0.27 ms на 250k движений); некоммутативная себестоимость (FIFO/средняя) отделена через `costing_dirty_from_month` в закрытие месяца.
   - **SQLite RLS без ловушки `prepare_cached` (арбитраж Opus 5.5):** `sqlite3_set_authorizer()` срабатывает на `prepare`, а не на `step` → авторизатор принимает **только статические `SQLITE_DENY` решения** (запрет системных таблиц и `_raw_*`; **НИКОГДА `SQLITE_IGNORE`**, который тихо превращает суммы в `NULL`!), а динамический `tenant_id`/`is_sensitive` проверяется в `VIEW`/`BEFORE` триггерах через **non-`DETERMINISTIC`** UDF + раздельный коннект (или `flush_prepared_statement_cache()`) при смене класса принципала.

4. **Clean Core Level A (`DF-07`):**
   - Абсолютный запрет: `0` monkey-patching (`&Вместо`), `0` XPath-патчинга, `0` `ALTER TABLE` на `core_*/fin_*/tax_*`, `0` сырых чтений таблиц ядра.
   - Контракты C0 (UI-слоты `namedSlots`, `v_c0_*` с `security_invoker = true`, `DocEvent.ext`, `cst_module_link`), C1 (`CommandBus`, `SemanticQuery`, WIT), C2 (OpenAPI 3.1 + Standard Webhooks + Outbox), C3 (`.atcp`).
   - **Унификация WIT (арбитраж Astra xH):** канонический world — живой **`aifina:docs/doc-posting-hook@1.0.0`** (`contracts/wit/aifina-docs.wit`); поправить живые тесты `sandbox_preview.rs:64` и `studio_indexes_scenario.rs:75`, где закрался `axioma:docs/...`, и добавить сквозной тест `IR → WIT → загрузка компонента`.
   - **6-фазное проведение и политика отказа (арбитраж Astra xH):** каждый WASM-хук выполняется в своём `SAVEPOINT` (`Fuel 10M / RAM 16 MiB / Epoch 15 ms`). **Обязательные бухгалтерские хуки (`accounting_critical: true`) при отказе блокируют проведение документа** (сохраняя чистоту учёта); необязательные дополнения (`accounting_critical: false`) после 3 трапов/5 мин переводятся в `QUARANTINED` с записью в `ext_quarantine_backlog` и последующим `aifina ext reconcile`.
   - **0 mutation testing (L0 #6):** в `PublishGatekeeper` вместо mutation testing используются детерминированные граничные property-фикстуры (`1-kopek rounding`, `post(post) == post`, `post + reverse == 0`).

5. **AI/Vibe-Coding DX и выбор языка хуков (`DF-08` — ключевой арбитраж консилиума!):**
   - **Критическая находка Opus 5.5 + Astra xH:** `Javy` не генерирует нативные WIT-компоненты (`-C wit` ограничен zero-arg функциями), создавая второй несовместимый ABI (JSON-over-stdio) и риск при серверной пересборке недоверенного `tsconfig`/`import` в W1.
   - **Вердикт Слой 1 (Волна 1 MVP):** **единый WIT ABI** — **Уровень 1 (80–85%):** декларативный YAML + Zero-Float Google CEL (`cel =0.16.1`, ~250ms hot-reload) + **Уровень 2A:** нативный **Rust `wasm32-wasip2`** строго под живой `aifina:docs/doc-posting-hook@1.0.0` (`#![forbid(unsafe_code)]`, `wasmparser` бан `f32/f64`). Однопроцессный `aifina dev` (SQLite3MC CoW `<1s` + OverlaySandbox + Wasmtime + Typst, без Docker). Сохраняем `v1` `camelCase` для существующих 12 тулов `aifina mcp dev` (добавляем 3 новых: `aifina_introspect_enterprise`, `aifina_simulate_sandbox`, `aifina_preview_artifact` — в W1 минимум базовых 3+12 по готовности без ломки v1). Расширяем `docs/llms-full.txt` + подписанный `SKILL.md` + эталонный стартер «Туризм».
   - **Вердикт Слой 2 (Волна 2 `W2-02`):** отдельный ADR **«JS/TS тир: Javy + stdio-адаптер vs `jco componentize` (StarlingMonkey, WIT-native)»** с проверкой Float-ban на ABI хоста (строковые деньги, `BigInt`, детерминированные стабы `Date.now`/`Math.random`) и изолированной сборкой внутри `aifina-parser-sandbox` (`--network=none`, вендорный allowlist, отключённые `tsconfig` `extends`/`plugins`).
   - **Тайм-бомба `Wasmtime =51.0.1` (EOL `2027-01-20` — через 5 недель!):** в Wave-0 (`W1-M1`) выпустить P0-решение о переходе на LTS-линию (`48.x` LTS до `2028-08` или следующую LTS `60.x`), хранить канонический подписанный `.wasm`, а `.cwasm` кэшировать по ключу `(Engine::precompile_compatibility_hash(), wasm_sha256)`.

### Отвергнутые альтернативы
- *Монолитное слияние `configs/*` в `configs/enterprise`* (убивает независимое лицензирование отраслей).
- *Чистый Zero-DDL JSONB для регистров «Предприятия»* (деградация `SliceLast` в 7 879×).
- *Динамический `ALTER TABLE` на таблицах ядра* (блокировки, потеря данных, дрейф SQLite/PG).
- *Два разных WASM ABI (WIT + Javy stdio) и серверный `esbuild`/`tsc` в Волне 1* (лишняя сложность и вектор безопасности до проверки контракта MVP).
- *Breaking-переименование аргументов 12 живых тулов `aifina-dev-mcp` в `snake_case`*.

---

## 2. Фиксированные контракты

```mermaid
flowchart TB
    YAML["*.aifina.yaml / enterprise-config.v2.yaml"] -->|"compile"| IR["AxiomaIrBundle (axioma.ir.bundle.v2 + IrKeyLedger)"]
    IR -->|"axioma-schema-gen"| DDL["Dual-DB DDL (PG19 FORCE RLS + SQLite3MC STRICT)"]
    IR -->|"CatalogGuard"| UI["UiSchemaV2 (12 components / 31 edges)"]
    HOOK["Rust wasm32-wasip2 Hook"] -->|"WIT aifina:docs/doc-posting-hook@1.0.0"| WH["axioma-wasm-host (Fuel 10M / RAM 16MiB / Epoch 15ms)"]
    WH -->|"SAVEPOINT + PostingDelta"| GL["GlBalancePublishValidator (Sum Dt == Sum Ct) + fin_entry_seal"]
```

- **Минимальная вертикаль `configs/enterprise` в Волне 1 (`W1-M6`):** `ent_project` (`prj_`), `ent_contract` (`ctr_`) + `ent_contract_stage` (`csg_`), `ent_sales_order` (`ord_`), `ent_acc_stock_reserve` (`arm_`, `*_mov` + `*_tot`, Zero-Reposting `block_strict_pit`), C0-расширение `doc.sales_invoice` (`cst_module_link`), 1 Typst-форма, 1 отчёт СКД 2.0, `optional_capabilities` для `configs/trade` и `configs/payroll`, 1 правило YAML+CEL, 1 Rust `wasm32-wasip2` хук + демонстрационный модуль «Туризм» (`aifina init --template=enterprise-addon`).
- **Машина деградации ссылок:** таблица `axioma_ref_tombstone (tenant_id, ref_id, entity_type, display_code, display_name, archived_at)` гарантирует 0 HTTP 500 при отключении «Предприятия» или стороннего плагина.
- **Контракт dev-цикла:** `aifina check --json` отдаёт RFC 9457 (`code`, `hint`, `suggested_patch`); `aifina repro export --scrub-pii` загружает правила ПДн строго из `packs/<iso>` (0 хардкода ИНН/СНИЛС в `aifina-cli`).

---

## 3. Критичные edge cases (детерминированные решения)
1. **Два расширения на `doc.sales_invoice` (`configs/enterprise` + «Туризм»):** изоляция в `cst_module_link` по `(tenant_id, target_doc_id, extension_id)`, детерминированный порядок `(priority ASC, extension_id ASC)`, при `>12` полей в шапке автоперенос младших в вечный слот `tabs.extra_attributes`.
2. **Ретроспективная правка документа (Zero-Reposting):** деактивация старых движений + один UPSERT в `*_tot` для `bucket_month >= doc_month` + `'9999-12-01'`; проверка `block_strict_pit` оконной суммой; установка `costing_dirty_from_month` для регламентного пересчёта FIFO.
3. **Забывчивый разработчик (утечка прав/ПДн):** `axioma-schema-gen` физически не компилирует сущность без `(tenant_id, is_sensitive, direction_scope)`; `PublishGatekeeper` требует секцию `abilities` и помечает чувствительные поля.
4. **Дисбаланс `PostingDelta` на 1 копейку:** откат `SAVEPOINT`, диагностика `aifina.ledger.rounding_drift_imbalance` с подсказкой аллокации Гамильтона.
5. **Токсичные сторонние `SKILL.md` / Indirect Prompt Injection:** криптоподпись официального `SKILL.md`, обёртка `trust_boundary: "untrusted_sandbox_data"`, `0` сбора `user_prompt` в телеметрии Dev-MCP.

---

## 4. Разделение Слой 1 (Волна 1 MVP) vs Слой 2 (Волна 2)

| Слой 1 — Волна 1 MVP (`W1-M6`, `W1-M8`) | Слой 2 — Волна 2 (`W2-02`, детализируется после W1) | Шов, удерживаемый открытым в W1 |
|---|---|---|
| `configs/enterprise` (1 сквозная вертикаль: проект/договор/заказ/резерв `AccumRegister` + `doc.sales_invoice` C0 + `trade`/`payroll` опц. связи + удаление `configs/catering/posting.rs`) | Полный охват: прайсы `InfoRegister`, бюджетирование/БДДС/платёжный календарь, ПВХ, полноценный BPM DAG `WorkflowDef`, `holding`/`construction`/`marketplaces` | `AxiomaEntityEnvelope`, `Capability Registry`, `workflow_ref`, `costing_dirty_from_month`, `axioma_ref_tombstone` |
| Единый WIT ABI (`aifina:docs/doc-posting-hook@1.0.0`): YAML+CEL + Rust `wasm32-wasip2`; `aifina dev` `<5s`; 12 живых + 3 ключевых dev-MCP тула; `docs/llms-full.txt` + `SKILL.md`; модуль «Туризм» | JS/TS-тир (ADR `Javy` vs `jco componentize` в песочнице), 3-фазный онлайн `promote/*`, `Shadow-Canary`, визуальный drag-and-drop Studio, `AgentBench-Full` (24 задачи), OEM `UniFFI`/`Kiota` | `PluginRuntime` trait, `storage_tier` enum в `AxiomaIrBundle`, `ext_quarantine_backlog`, `C0/C1/C2` статус жизненного цикла |

---

## 5. `[UNKNOWN / NEEDS EMPIRICAL TEST]` (1-часовые PoC)
1. **Wasmtime LTS-проверка (`48.x` vs `51.0.1`):** проверить компиляцию `aifina-wasm-host` и прохождение `contracts/wit/aifina-docs.wit` (`W1-M1` Wave-0).
2. **SQLite3MC `prepare_cached` + `sqlite3_set_authorizer` + non-`DETERMINISTIC` UDF:** интеграционный тест смены `tenant_1 (sensitive=1) → tenant_2 (sensitive=0)` на одном соединении (`W1-M6`).
3. **PG19 `EXPLAIN (ANALYZE, BUFFERS)` на `ent_acc_stock_reserve` под `NOBYPASSRLS`:** подтвердить `0` Seq Scan и `block_strict_pit < 5 ms` (`W1-M6`).
4. **Сравнительный PoC `Javy` vs `jco componentize` (`W2-02`):** проверка WIT-совместимости и расхода Fuel/RAM перед открытием JS-тира.
