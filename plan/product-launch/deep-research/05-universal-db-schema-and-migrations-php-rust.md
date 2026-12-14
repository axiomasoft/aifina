# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Database Infrastructure & Schema Evolution Architect, специализирующийся на язык-нейтральных системах описания схем и миграций БД (**Atlas HCL/SQL**, **Liquibase**, **Sqitch**, **Prisma/Drizzle**, **sqlx**, **Laravel/Packman Schema**), zero-downtime миграциях **PostgreSQL 19** (`Paired FORCE RLS`, `btree_gist`, `EXCLUDE USING gist`, `DEFERRABLE` triggers, `NOT VALID`, `CONCURRENTLY`) и паритете Dual-DB (**PostgreSQL 19 ↔ SQLite 3.54+ STRICT**).

Провести предельно глубокое инженерное исследование по теме **«Универсальный язык-нейтральный слой описания БД и миграций для одновременного исполнения из PHP и Rust (`PostgreSQL 19` + `SQLite 3.54+ STRICT`) с сохранением всех продвинутых фич PG19 и совместимостью с `Packman\Schema` и `FlexCRM S21`»** для экосистемы **Axioma**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-03` и вехи `W1-M1` Мастер-плана, закрыв следующие развилки и коллизии:
1. **`DF-09` — Формат универсальных схем и миграций БД для PHP и Rust:** выбрать и детально спроектировать стандарт среди **Опции A (Чистый версионированный канонический SQL + декларативный `manifest.json` + диалектные оверлеи `pg19/` и `sqlite354/` + тонкие раннеры на PHP и Rust)**, **Опции B (Внешний Schema DSL: Atlas HCL / Liquibase XML-YAML / Sqitch)** и **Опции C (Собственный компактный JSON/TOML/YAML Schema IR → компилятор в канонический SQL, развивающий `axioma-schema-gen` и `packman-schema`, с явными SQL-блоками для триггеров/RLS/EXCLUDE)**.
2. **`C-02` — Устранение конфликта 4 несовместимых систем миграций в живых репозиториях Axioma:** сейчас в экосистеме одновременно живут (1) Laravel `Blueprint` + raw SQL миграции (`Tariffler`, `Tenant`, `AzGuard`, `ControLLM`), (2) `Packman\Schema` (`SchemaMigrator` + `SchemaOwnershipRegistry` + `SchemaFingerprint`), (3) жёсткое правило **`FlexCRM S21: Load zero vendor migrations`** (PHP 8.6 без Laravel, хост полностью владеет применением DDL), (4) чистые `.sql` миграции **`billium-rust`** (`migrations/<mod>/00XX_*.sql`), и (5) Rust-генератор **`axioma-schema-gen`** (`PG19 FORCE RLS` + `SQLite3MC STRICT`). Нужен единый непротиворечивый стандарт.

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина нашей экосистемы на **2026-12-14**.

## 1. Реальные пакеты и их БД-требования (`[EXISTING]`)
1. **`tariffler` (PHP 8.4–8.6 / Laravel 13, 37 таблиц `trf_*`, PG16/19):**
   - Использует **тяжёлые фичи PostgreSQL**: `CREATE EXTENSION btree_gist`, `EXCLUDE USING gist (space_id WITH =, subject_key WITH =, ..., valid WITH &&, known WITH &&)` на диапазонах `tstzrange` и `int8range`, `NUMERIC(38,0)` с `CHECK`, составные FK с `space_id`, `NULLS NOT DISTINCT`, отложенные `DEFERRABLE INITIALLY DEFERRED` constraint triggers, `ON DELETE RESTRICT`, запрет `TRUNCATE` и мутации опубликованных термов триггерами.
   - Сейчас эти миграции написаны на Laravel `Blueprint` вперемешку с `$connection->statement(...)` — **их невозможно применить из Rust напрямую!**
2. **`billium-rust` (Rust 19 крейтов, PG19, ~43 чистых `.sql` файла):**
   - Папки `migrations/{platform,ledger,rating,schedule,execution,collection,finbridge}/00XX_*.sql` + `Paired FORCE RLS` (`billium_app`), запускается из Rust `sqlx`.
3. **`aifina` / `erp-sdk` (`axioma-schema-gen` — 15.6k LOC Rust, Dual-DB PG19 + SQLite3MC):**
   - Из одного источника генерирует DDL сразу для **PostgreSQL 19** (`Paired FORCE RLS` под ролями `axioma_app` и `axioma_ledger_guard`, 8-GUC пролог, `DEFERRABLE` триггеры, `NUMERIC`/`BIGINT`) И **SQLite 3.54+ `STRICT`** (без `DEFERRABLE` constraint-триггеров → защита целостности через `fin_entry_seal` и `FOREIGN KEY ... DEFERRABLE INITIALLY DEFERRED`, частичные индексы `json_extract`, запрет `PRAGMA foreign_keys = OFF` внутри транзакции).
4. **`azguard` (PHP, PG + SQLite) и `tenant` (`tenant-postgres`, PG19) и `controllm` (PHP, PG19):**
   - Хотят запускаться в PHP-хостах (`Packman\Schema` + Laravel 13, а также non-Laravel `FlexCRM` PHP 8.6) И при необходимости читаться/мигрироваться из Rust-сервисов.
5. **`packman-schema` (`packages/packman/packages/schema/`, `[EXISTING]` PHP 8.4+):**
   - Уже реализует `SchemaCompiler`, `SchemaOwnershipRegistry`, `StorageCollisionDetector`, `SchemaFingerprint`, `SchemaMigrationGuard`, `ModuleMigrationBoundary`.
6. **Ограничения `PostgreSQL 19.0` (вышел 2026-11-19) и `SQLite 3.54+`:**
   - В PG19 миграции обязаны идти напрямую на порт `5432` (в обход `Odyssey`/`PgBouncer` tx pooling), использовать `SET LOCAL lock_timeout = '50ms..2s'` с retry, 2-фазные `NOT VALID → VALIDATE CONSTRAINT` (вкл. `NOT NULL` в PG18/19), `CREATE INDEX CONCURRENTLY`, линтер `.squawk.toml`.
   - В SQLite `3.54+` смена типа колонки требует 12-шаговой пересборки с `PRAGMA foreign_keys = OFF` **ДО `BEGIN`** (иначе `DROP TABLE` запускает каскады!), проверкой `PRAGMA foreign_key_check` до `COMMIT`, и запретом бинарного `JSONB` на проводе.

## 2. Незыблемые законы (L0)
1. **0 деградации до «наименьшего общего знаменателя»:** формат обязан 100% нативно поддерживать `btree_gist`, `EXCLUDE USING gist`, `Paired FORCE RLS`, `SECURITY DEFINER` с фиксированным `search_path`, `DEFERRABLE` триггеры, `PARTITIONS`, `CREATE INDEX CONCURRENTLY`, `STRICT` в SQLite.
2. **Байтовая/структурная идентичность схемы:** прогон миграций пакета из PHP-раннера и из Rust-раннера на чистой БД обязан давать **100% идентичный `schema_fingerprint`** (`pg_catalog` / `sqlite_schema` digest).
3. **Уважение границы хоста (`FlexCRM S21` / `Packman\Schema`):** пакет **не исполняет DDL самовольно при загрузке** — он экспортирует неизменяемый, подписанный/хешированный план миграций, который хост (Laravel, non-Laravel PHP или Rust) валидирует по ownership/prefix и применяет под своей ролью `migrator`.
4. **Чистая лицензия (MIT/Apache-2.0) без коммерческого vendor lock-in** (проверить лицензию Atlas 2026 — какие фичи ушли в платный Atlas Pro!).

## 3. Границы с соседними промптами серии (НЕ дублировать!)
- Общая архитектура `polyglot-kit` (контракты JCS/ULID/Money, Conformance Runner) и стратегия «Rust-сервис vs Dual-Impl vs FFI/WASM» для 5 пакетов (`Tariffler/Tenant/AzGuard/Billium/ControLLM`) исследуются в **`DR-06`**. Здесь погружаемся **на 100% глубины исключительно в слой БД-схем, SQL-миграций, раннеров PHP/Rust, блокировок и zero-downtime эволюции**.

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерный разбор (актуальность на **декабрь 2026**!):
1. **Atlas (Ariga, 2025–2026):** HCL vs SQL schema-as-code, `atlas migrate`, поддержка PG 18/19 (`FORCE RLS`, `EXCLUDE USING gist`, `triggers`, `extensions`), **реальные ограничения бесплатной лицензии (Apache-2.0 vs Atlas Pro paywall в 2026)**, поведение в офлайн CI / Air-Gap.
2. **Liquibase (XML/YAML/Formatted SQL) vs Flyway vs Sqitch (pure SQL DAG + deploy/revert/verify):** почему enterprise-команды переходят с XML-абстракций на Formatted/Canonical SQL + verify-скрипты при работе со сложным PostgreSQL.
3. **sqlx::migrate / Refinery (Rust) vs Laravel Migrator / Doctrine Migrations / `Packman\Schema` (PHP):** как устроены таблицы истории миграций, checksums, нетранзакционные шаги (`CONCURRENTLY`), advisory locks.
4. **Инструменты статического анализа и сверки схем PG19 (`squawk`, `pg-schema-diff`, `migra`, `pg_catalog` canonical introspection):** как детерминированно посчитать `SchemaFingerprint` и отловить дрейф схемы между PHP и Rust в CI за `< 2 сек`.

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Сравнительный анализ и выбор формата универсальных миграций (`DF-09`)
- Сравнить **4 подхода**:
  - `A`: **Canonical Versioned SQL + Declarative Manifest (`migrations.manifest.json`) + Dialect Lanes (`pg19/` и опц. `sqlite354/`)** + тонкие раннеры PHP и Rust;
  - `B`: **Atlas HCL/SQL**;
  - `C`: **Liquibase (XML/YAML)** или **Sqitch**;
  - `D`: **Hybrid Schema IR (`schema.ir.yaml/json`) → компилятор в канонический SQL** (унификация `axioma-schema-gen` и `packman-schema`, где таблицы/индексы/RLS описываются декларативно, а сложные триггеры/`EXCLUDE` подключаются как именованные SQL-фрагменты, и в git коммитятся сгенерированные `.sql` артефакты для PHP и Rust!).
- Сравнить строго по **8 осям**: (1) 100% поддержка фич PG19 (`btree_gist`/`EXCLUDE`/`FORCE RLS`/`DEFERRABLE`), (2) поддержка Dual-DB (`PG19 + SQLite3MC`) vs PG-only (`Tariffler`), (3) исполнимость в PHP (Laravel + non-Laravel `FlexCRM S21`) и Rust (`sqlx`/`rusqlite`), (4) лицензионная чистота и Air-Gap CI, (5) интеграция с `squawk` и `lock_timeout`/zero-downtime, (6) удобство генерации/ревью ИИ-агентами, (7) верификация идентичности `SchemaFingerprint`, (8) стоимость внедрения в Волне 1 (`W1-M1`).
- **Обязательный артефакт:** Сравнительная таблица `4 подхода × 8 осей` + формальный вердикт (`Выбор / Почему / Отвергнутые / Условия пересмотра`).

## Блок 2. Точная спецификация формата `polyglot-migrations.v1` (`DF-09`, `C-02`)
- Спроектировать **полную спецификацию формата**:
  - Дерево каталогов пакета (`migrations/manifest.json`, `migrations/pg19/0001_*.sql`, `migrations/sqlite354/0001_*.sql`, метаданные транзакционности `transactional: true | false` для `CONCURRENTLY`, префикс-владение `owned_prefixes: ["trf_"]`, требуемые расширения `extensions: ["btree_gist"]`, SHA-256 checksum каждого файла).
  - **Единая таблица истории миграций `ax_schema_migrations`** (DDL для PG19 и SQLite3MC): поля `package_name`, `version`, `dialect`, `sha256`, `state` (`applying | applied | failed`), `applied_by_runtime` (`php | rust`), `applied_at`, `execution_ms`, `schema_fingerprint_after` — чтобы PHP-раннер и Rust-раннер читали и писали **одну и ту же таблицу без конфликтов**!
  - Алгоритм **Dual-Runtime Safe Runner** (идентичный в PHP и Rust):
    - взятие транзакционного/сессионного `pg_advisory_lock(hashtextextended('ax_migrate:' || scope, 0))` (с учётом прямого соединения в обход пулера!);
    - `SET LOCAL lock_timeout` + exponential backoff retry;
    - проверка неизменности прошлых `sha256`;
    - запрет выхода за `owned_prefixes` (интеграция с `Packman\Schema\StorageCollisionDetector` и `FlexCRM S21`!).
- Показать **живой пример конвертации реальной миграции `Tariffler`** (`trf_spaces` + `btree_gist` + `trf_assignment_revisions` с `EXCLUDE USING gist`) из текущего Laravel Blueprint в `polyglot-migrations.v1`.
- **Обязательный артефакт:** JSON Schema `migrations.manifest.v1.schema.json` + SQL DDL `ax_schema_migrations` + псевдокод единого раннера (PHP & Rust) + готовый пример конвертированной миграции `Tariffler`.

## Блок 3. Мост к существующим системам: `Packman\Schema`, `FlexCRM S21`, `billium-rust` и `axioma-schema-gen` (`C-02`)
- Показать конкретный безболезненный путь интеграции (0 переписывания работающего кода с нуля!):
  1. Как `Packman\Schema` подключает адаптер `PolyglotSqlMigrationSource` (регистрирует пакетные SQL-миграции, проверяет ownership/fingerprint и исполняет через свой `SchemaMigrator`).
  2. Как **`FlexCRM` (PHP 8.6, `S21: Load zero vendor migrations`)** импортирует те же артефакты миграций в хостовый каталог, проверяет `manifest.json` + `sha256` и запускает под своим контролем.
  3. Как **`billium-rust`** (~43 `.sql` файла) и **`axioma-schema-gen`** (Dual-DB PG19/SQLite) экспортируют совместимый `migrations.manifest.json` с минимальной обёрткой.
- Спроектировать **детерминированный `SchemaFingerprint` для PG19 и SQLite3MC** (какие системные каталоги `pg_class`/`pg_attribute`/`pg_constraint`/`pg_index`/`pg_policy`/`pg_trigger` канонизируются и как исключаются недетерминированные OID/имена toast-таблиц).
- **Обязательный артефакт:** Схема интеграции 4 хостов (Mermaid `flowchart`) + алгоритм вычисления `SchemaFingerprint` + матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **Гонка старта PHP-портала и Rust-сервиса на одной БД:** оба контейнера одновременно запускаются после деплоя и вызывают `migrate` на миграции `0015` в PG19.
2. **Нетранзакционная миграция (`CREATE INDEX CONCURRENTLY`) упала на 2-м из 3 индексов:** в PG19 остался `INVALID` индекс (`pg_index.indisvalid = false`), а строка в `ax_schema_migrations` в состоянии `failed` — как оба раннера (PHP и Rust) безопасно восстанавливаются при повторном запуске.
3. **Запуск миграции через пулер соединений (`Odyssey` / `PgBouncer` transaction mode) по ошибке DevOps:** как раннер детектирует, что он сидит за transaction-pooler (а не на прямом PG19 порту `5432`), и fail-closed отказывается выполнять DDL вместо тихого сбоя `advisory_lock` / `lock_timeout`.
4. **Несанкционированное редактирование уже применённой миграции `0004` или попытка пакета `tariffler` создать таблицу `fin_hack` вне префикса `trf_`:** как срабатывают `sha256` и `owned_prefixes` гейты в CI и рантайме.
5. **12-шаговая перестройка таблицы в `SQLite3MC STRICT`:** миграция меняет `CHECK` или колонку в таблице, на которую ссылаются дочерние таблицы с `FOREIGN KEY` — как раннер гарантирует `PRAGMA foreign_keys = OFF` до `BEGIN`, пересоздание всех триггеров/индексов и `PRAGMA foreign_key_check` без каскадного удаления данных!
6. **Zero-downtime Rolling Deploy с Version Skew (`Rust v14` + `PHP v13` на одной БД):** какие правила `Expand-Contract` проверяет статический линтер (`squawk` + custom rules) в CI на каждый новый `.sql` файл.
7. **Существующая живая БД с историей Laravel `migrations` или `sqlx _sqlx_migrations`:** как безопасно провести **baseline adoption** в `ax_schema_migrations` без повторного `CREATE TABLE` и без даунтайма.

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** в кросс-языковых БД-миграциях PHP+Rust на PG19 и SQLite 3.54+, с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** документация PostgreSQL 19 (DDL, `pg_advisory_lock`, `FORCE RLS`, `NOT VALID`, `CONCURRENTLY`, `btree_gist`), SQLite 3.54+ (`STRICT`, 12-step alter table), Atlas (проверка лицензии 2026!), Liquibase, Sqitch, `sqlx 0.9`, `squawk`, актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить>]`.
3. **Точность идентификаторов:** сохранять `tariffler`, `trf_*`, `billium-rust`, `axioma-schema-gen`, `packman-schema`, `SchemaMigrator`, `SchemaFingerprint`, `FlexCRM S21`, `ax_schema_migrations`, `polyglot-kit` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, реализующий универсальный раннер миграций в `packages/polyglot-kit` (`W1-M1`).
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк язык-нейтральных миграций и лицензий (2026)`
   - `## 2. Вердикты по развилке DF-09 и коллизии C-02`
   - `## 3. Спецификация `polyglot-migrations.v1`, `ax_schema_migrations` и пример `Tariffler``
   - `## 4. Мосты к `Packman\Schema`, `FlexCRM S21`, `billium-rust`, `axioma-schema-gen` и алгоритм `SchemaFingerprint``
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`
