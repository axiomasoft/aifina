# DDL 00: Конвенции физической схемы, паритет типов, прагмы `sqlite3mc`, роли PG 19, шаблоны `FORCE RLS` и триггеры инвариантов

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 01 (`ADR-003..005`)](../../decisions/01-platform-stack-rust-and-3-contours.md), [Кластер 02 (`ADR-009..010`, `ADR-013`)](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03 (`ADR-017..020`)](../../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 05 (`ADR-033`)](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [Кластер 10 (`ADR-072`, `ADR-074`)](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Канонический маппинг типов `Drift 2.34` (`SQLite 3 STRICT`) ↔ `PostgreSQL 19.0`

Все физические таблицы ядра `packages/erp-sdk` (`StorageType` в `packages/axioma_data/lib/src/schema/schema_module.dart`) и модулей `AiFina 2.0` подчиняются закону **нулевой потери точности (`Zero-Float`)** и **побайтового расчётного паритета** между локальной файловой БД `SQLite 3.45+ STRICT WAL` и облачным/серверным кластером `PostgreSQL 19.0`.

### 1.1 Таблица соответствия физических и доменных типов

| Доменный профиль | Dart / SDK тип | SQLite 3 (`STRICT`) | PostgreSQL 19.0 | Ограничения (`CHECK`) и правила сериализации |
|---|---|---|---|---|
| **Внутренний PK / FK (`ULID`)** | `Ulid` / `OrgId` (`String`, 26 симв.) | `TEXT NOT NULL` | `TEXT COLLATE "C" NOT NULL` | Crockford Base32 uppercase `^[0-7][0-9A-HJKMNP-TV-Z]{25}$`; `0` бинарного кастинга в `UUIDv7` (`ADR-004`). Внешние `UUIDv7`/`BIGINT` маппятся исключительно через `ext_identity_link`. |
| **Деньги (`Money`)** | `int` (`StorageType.int64`) / `BigInt` в промежуточных делениях | `INTEGER NOT NULL` | `BIGINT NOT NULL` | Знаковые `int64` минорные единицы (копейки для `RUB`, `10^minor_exponent`); `0 REAL / FLOAT / DOUBLE PRECISION / NUMERIC` в леджере и регистрах (`AxiomaNoDoubleMoney`, `Premortem К2`). В JCS JSON значения за пределами `±(2^53 - 1)` сериализуются строками (`ADR-003`). |
| **Складские количества (`qty_micro`)** | `Quantity` (`int`, `10^6`) | `INTEGER NOT NULL` | `BIGINT NOT NULL` | Фиксированный масштаб `10^6` (`1 шт. = 1000000`, `0.325 кг = 325000`); в базовой `doc_line` SDK сохранён `qty_nano` (`10^9`). |
| **Налоговые ставки и курсы ЦБ (`rate_nano`)** | `int` (`StorageType.int64`, `10^9`) | `INTEGER NOT NULL` | `BIGINT NOT NULL` | Фиксированный масштаб `10^9` (`1.0 = 1000000000`, ставка НДС `22% = 220000000`, курс `98.4512 ₽ = 98451200000`). Доли ставок штата и удержаний — `bps BIGINT` (`10^4`, `100% = 10000`). |
| **Цены и количества первички ФНС (`N(26.11)`)** | `BigInt` (масштаб `10^11`) | `TEXT NOT NULL` | `NUMERIC(28, 0) NOT NULL` | Точное целое в масштабе `10^11` под формат Таблицы ФНС № 970 (`ADR-033`, до 11 знаков после запятой без `float`). В SQLite `STRICT` хранится канонической знаковой строкой `^-?(0|[1-9][0-9]{0,27})$`, проверяется в `BigInt`; итоговые суммы строки (`net_minor`, `vat_minor`, `gross_minor`) хранятся строго в `BIGINT` копеек. |
| **Календарная учётная дата (`BusinessDate`)** | `BusinessDate` (`String`) | `TEXT NOT NULL` | `TEXT COLLATE "C" NOT NULL` | Строгий формат ISO `'YYYY-MM-DD'` (`CHECK (length(col) = 10)`). Вызов `.toUtc()` запрещён для защиты от сдвига даты на границах часовых поясов РФ `UTC+2..UTC+12` (ловушка `T09`). |
| **Системная метка времени (SDK `int64` / CP ISO UTC)** | `int` (`unix_ms`) / `Instant` | `INTEGER NOT NULL` (SDK) / `TEXT NOT NULL` (ISO-8601 UTC) | `BIGINT NOT NULL` (SDK) / `TIMESTAMPTZ NOT NULL` (`aifina_cp`) | В 72 таблицах `erp-sdk` и Data Plane — `unix_epoch_ms` (`BIGINT`) для 100% паритета `ModeMigration`; в таблицах `aifina_cp` — `TIMESTAMPTZ` при сессионном `TimeZone = 'UTC'`; в текстовых протоколах — `'YYYY-MM-DDTHH:MM:SS.sssZ'`. |
| **Логический флаг (`Boolean`)** | `bool` (`StorageType.boolean`) | `INTEGER NOT NULL CHECK (col IN (0, 1))` | `BOOLEAN NOT NULL` | Драйвер Drift прозрачно маппит `0/1` ↔ `false/true`. |
| **Канонический JSON (подписываемый JCS)** | `String` (`Rfc8785Jcs` / `CanonicalJsonUtf8V1`) | `TEXT NOT NULL CHECK (json_valid(col) = 1)` | `TEXT COLLATE "C" NOT NULL CHECK (col::jsonb IS NOT NULL)` | Используется для полей под крипто-дайджестом (`facts_snapshot`, `result_jcs`, `raw_meta`), где `JSONB` нарушил бы порядок ключей UTF-16BE (ловушка `T06`). |
| **Индексируемый JSON документа (`Studio` / `ext`)** | `Map<String, Object?>` | `TEXT NOT NULL CHECK (json_valid(col) = 1)` | `JSONB NOT NULL` | В PG 19 `default_toast_compression = lz4` + `GIN (data_json jsonb_path_ops)`; в SQLite — частичные индексы по `json_extract(data_json, '$.field')`. |
| **Бинарные блобы и криптоконтейнеры (`Blob`)** | `Uint8List` (`StorageType.blob`) | `BLOB NOT NULL` | `BYTEA NOT NULL` | Шифротексты `XChaCha20-Poly1305` (`pii_vault_*`), 24-байтные `nonce`, 32-байтные дайджесты `BLAKE3`/`HMAC-SHA256` или hex-строки `TEXT COLLATE "C"`. |

---

### 1.2 Матрица нейтрализации 14 диалектных ловушек `SQLite 3 STRICT === PostgreSQL 19` (`ADR-072`)

| Код | Именная ловушка | Суть расхождения диалектов | Физическая блокировка в DDL и `axioma_data` |
|---|---|---|---|
| `T01` | **Strict Affinity** | Обычный SQLite молча сохраняет строку `'100'` или `REAL` в колонку `INTEGER`. | Все таблицы SQLite эмитируются строго с суффиксом `) STRICT;`; `DdlPolicy` отвергает любые сырые DDL без типизированного `SchemaTable`. |
| `T02` | **Int64 Sum Overflow** | В SQLite `SUM(BIGINT)` при переполнении `int64` бросает `integer overflow`, а PG 19 расширяет `SUM(bigint)` до `NUMERIC`. | Контроль границ `±9_223_372_036_854_775_807` на входе `Money` и промежуточная агрегация/пропорции больших пулов через `BigInt` в Dart (`MoneyAllocation`, `divRounded`). |
| `T03` | **Negative Div / Mod** | Различия округления целочисленного `/` и знака `%` на отрицательных суммах Красного сторно. | Полный запрет деления денег/количеств в SQL; все пропорции и НДС `22/122` считаются в Dart (`divRounded` с явным `RoundingMode`, линт `AxiomaExplicitRoundingMode`). |
| `T04` | **Cyrillic & ULID Collation** | В PG локали ICU сортируют строки иначе, чем побайтовый `BINARY` в SQLite, сдвигая курсоры пагинации. | Все `ULID`, коды счетов, КБК, артикулы и ключи сортировки в PG 19 объявляются как `TEXT COLLATE "C"`; человекочитаемый порядок идёт по предвычисленному `name_sort_key TEXT COLLATE "C"`. |
| `T05` | **NULL Ordering & Tie-Break** | В SQLite `NULL` меньше всех значений (`ASC` = `NULLS FIRST`), в PG `ASC` = `NULLS LAST`; равные `created_at` дают плавающий порядок. | Явное указание `NULLS FIRST` / `NULLS LAST` в компиляторе запросов и обязательный уникальный доводчик `, id ASC` во всех `ORDER BY`. |
| `T06` | **JSON1 vs JSONB** | `JSONB` в PG 19 удаляет пробелы, нормализует числа и сортирует ключи по длине, ломая подписи Ed25519/HMAC. | Поля с крипто-подписями хранятся в `TEXT COLLATE "C"` (канонизированном через `Rfc8785Jcs` до записи); `JSONB` используется только для поисковых мешков `cst_record.data_json`. |
| `T07` | **Bind Placeholders & Limits** | Позиционные параметры `?1..?N` и потолок `SQLITE_MAX_VARIABLE_NUMBER = 32766` против `$1..$65535` в PG 19. | Трансляция параметров внутри `drift_postgres` и автоматическое разбиение пакетных `INSERT`/`IN` чанками `<= 500` строк (`<= 16000` параметров). |
| `T08` | **Locking Semantics** | Файловая сериализация писателей в SQLite против гранулярных строковых и рекомендательных блокировок PG 19. | В SQLite запись открывает `BEGIN IMMEDIATE` при `busy_timeout = 5000` с идемпотентным ретраем на `SQLITE_BUSY (5/517)`; в PG 19 — `pg_advisory_xact_lock(fnv1a64(...))` и `WorkPersistence.lockOrderedKeys()`. |
| `T09` | **Calendar BusinessDate** | Конвертация `DateTime` в UTC сдвигает `2026-04-01 00:30 +03` на `2026-03-31` (чужой квартал НДС!). | Учётные даты (`economic_date`, `occurred_on`, `doc_signed_on`) хранятся как `TEXT` `'YYYY-MM-DD'` без часового пояса (`BusinessDate`). |
| `T10` | **Partial Unique Indexes** | Множественные `NULL` в `UNIQUE` не блокируют дубликаты активных срезов при `superseded_by_id IS NULL`. | Для всех темпоральных и идемпотентных таблиц создаются явные частичные уникальные индексы `CREATE UNIQUE INDEX ... WHERE superseded_by_id IS NULL` (и `NULLS NOT DISTINCT` не требуется). |
| `T11` | **Temporal Non-Overlap** | В PG 19 работает `EXCLUDE USING gist`, отсутствующий в SQLite. | В PG 19 `SQLSTATE '23P01'` и в SQLite триггеры `BEFORE INSERT / UPDATE` полуинтервалов `[valid_from, valid_to)` отображаются диалектным адаптером в единый `OverlapViolation`. |
| `T12` | **Deferred Balance Triggers** | В SQLite нет `CREATE CONSTRAINT TRIGGER ... DEFERRABLE INITIALLY DEFERRED` для построчной вставки проводки. | В PG 19 баланс `I1a/I1b` проверяется отложенным constraint-триггером на коммите; в SQLite — триггером на записи запечатывания `fin_entry_seal` + отложенным `FOREIGN KEY ... DEFERRABLE INITIALLY DEFERRED`. |
| `T13` | **Transaction Pooling** | Сессионные `SET`, `LISTEN/NOTIFY`, `TEMP TABLE` без `ON COMMIT DROP` и голые `PREPARE` отравляют соседние транзакции пула. | Только транзакционный `set_config(..., true)` за 1 RTT, `pool_reserve_prepared_statement yes` в Odyssey 1.3+ и статический гейт `pooler_tx_lint.dart`. |
| `T14` | **Idempotent Upsert under RLS** | В PG `ON CONFLICT DO NOTHING` не возвращает существующую строку и под `FORCE RLS` иначе ведёт себя на конфликтах. | В PG 19 применяется нативный `INSERT ... ON CONFLICT (...) DO SELECT FOR UPDATE RETURNING *` (нулевые dead tuples); в SQLite — `INSERT OR IGNORE` + `SELECT` внутри `BEGIN IMMEDIATE`. |

---

## 2. Крипто-пролог `sqlite3mc 2.7.1` и системный барьер `StorageSafetyGate` (`ADR-005`)

В контуре **Standalone Desktop** и малых инсталляциях **Local Server On-Prem (SQLite mode)** используется стабильная сборка **`sqlite3mc 2.7.1`** (`hooks.user_defines.sqlite3.source: sqlite3mc` в корневом `pubspec.yaml` всего Pub Workspace). До вызова `sqlite3_open_v2` нативный модуль `StorageSafetyGate` (`crates/aifina-crypto-gost` через FFI) канонизирует путь (`realpath` / `GetFinalPathNameByHandleW`), блокирует сетевые/облачные ФС (`SMB/CIFS`, `NFS`, `WebDAV`, `OneDrive`, `Dropbox`, `Яндекс.Диск`, `iCloud`), и захватывает межпроцессный замок `<db>.aifina.lock`.

### 2.1 Обязательная последовательность SQL-прагм при открытии соединения

```sql
-- Шаг 1. Инициализация шифра ChaCha20-Poly1305 (256-bit DEK из 3-слотового .aifina.keystore; KDF слота пароля: Argon2id 64 MiB, t=3, p=4)
PRAGMA cipher = 'chacha20';
PRAGMA hexkey = '/* 64_HEX_CHARS_256BIT_DEK_ZEROIZED_AFTER_BIND */';

-- Шаг 2. Fail-Closed Барьер 1: проверка реальной линковки sqlite3mc (защита от тихого отката на ванильный sqlite3)
SELECT cipher FROM pragma_cipher;
-- Ожидается ровно 'chacha20'; при пустом ответе или ошибке — немедленный аварийный выход процесса!

-- Шаг 3. Fail-Closed Барьер 2: верификация Poly1305 MAC страницы 1 (или запись криптозаголовка новой БД)
SELECT count(*) FROM sqlite_master;

-- Шаг 4. Харденинг безопасности схемы и памяти + включение WAL и внешних ключей
PRAGMA trusted_schema = OFF;
PRAGMA cell_size_check = ON;
PRAGMA memory_security = ON;
PRAGMA temp_store = MEMORY;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA wal_autocheckpoint = 1000;
PRAGMA foreign_keys = ON;
PRAGMA defer_foreign_keys = OFF;
PRAGMA busy_timeout = 5000;
PRAGMA locking_mode = EXCLUSIVE;
```

### 2.2 Онлайн-бэкап зашифрованной БД (`Premortem К6`)

Использование `Litestream v0.5` поверх зашифрованного `sqlite3mc` файла физически запрещено (порча шифрованных кадров WAL). Горячее резервное копирование выполняется без остановки читателей:

```sql
VACUUM INTO 'file:/var/lib/aifina/staging/backup_01J9Z8K4M2N6P8Q0R2S4T6V8W0.aifina.bak?cipher=chacha20&hexkey=/* 64_HEX_BACKUP_DEK */';
```

---

## 3. Роли кластера PostgreSQL 19.0, 1-RTT 8-GUC пролог и пулинг `Yandex Odyssey 1.3+` (`ADR-009`, `ADR-010`)

```mermaid
flowchart LR
    App["apps/aifina-server (Relic ^2.0.1)"] -->|"OLTP (pool_size=48)"| Ody["Yandex Odyssey 1.3+ (transaction + reserve_prepared_statement)"]
    Wrk["Background Workers & MonthCloseDAG"] -->|"Batch (pool_size=8)"| Ody
    Mig["Migration Coordinator (CLI)"] -->|"Direct TCP :5432 (DDL & REPACK CONCURRENTLY)"| PG19["PostgreSQL 19.0 Pod / Dedicated DB"]
    Ody -->|"1-RTT 5-GUC Prologue (aifina_runtime / aifina_worker NOBYPASSRLS)"| PG19
    App -->|"Routing & Radar (aifina_cp_runtime)"| CP["Control Plane PG 19 (aifina_cp)"]
    PG19 -->|"Streaming WAL (aifina_replicator + WAIT FOR LSN)"| Standby["HA Standby Replica"]
```

### 3.1 DDL инициализации 7 ролей кластера PostgreSQL 19.0

Ни один прикладной сервис не подключается под `SUPERUSER` или владельцем таблиц: владение схемой и исполнение запросов жёстко разделены, чтобы директива `FORCE ROW LEVEL SECURITY` действовала безотказно.

```sql
-- =============================================================================
-- 1. Владельцы схем (NOLOGIN: прямое подключение из сети невозможно)
-- =============================================================================
CREATE ROLE aifina_owner NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_cp_owner NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;

-- =============================================================================
-- 2. Координатор миграций Data Plane (прямой порт 5432 в обход Odyssey)
-- =============================================================================
CREATE ROLE aifina_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
    PASSWORD 'SCRAM-SHA-256$4096:/* provisioned_by_vault */';
GRANT aifina_owner TO aifina_migrator;
ALTER ROLE aifina_migrator SET lock_timeout = '5s';
ALTER ROLE aifina_migrator SET statement_timeout = '300s';
ALTER ROLE aifina_migrator SET TimeZone = 'UTC';

-- =============================================================================
-- 3. OLTP-рантайм Data Plane (NOBYPASSRLS + Noisy Neighbor Shield)
-- Совместимый групповой алиас axioma_app сохраняется для генератора rls_compiler.dart
-- =============================================================================
CREATE ROLE axioma_app NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;

CREATE ROLE aifina_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
    PASSWORD 'SCRAM-SHA-256$4096:/* provisioned_by_vault */';
GRANT axioma_app TO aifina_runtime;
ALTER ROLE aifina_runtime SET TimeZone = 'UTC';
ALTER ROLE aifina_runtime SET jit = 'off';
ALTER ROLE aifina_runtime SET transaction_timeout = '15s';
ALTER ROLE aifina_runtime SET statement_timeout = '5s';
ALTER ROLE aifina_runtime SET idle_in_transaction_session_timeout = '10s';
ALTER ROLE aifina_runtime SET lock_timeout = '2s';
ALTER ROLE aifina_runtime SET temp_file_limit = '256MB';

-- =============================================================================
-- 4. Пакетный воркер Data Plane (NOBYPASSRLS: выписки, селлеры, MonthCloseDAG)
-- =============================================================================
CREATE ROLE aifina_worker LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
    PASSWORD 'SCRAM-SHA-256$4096:/* provisioned_by_vault */';
GRANT axioma_app TO aifina_worker;
ALTER ROLE aifina_worker SET TimeZone = 'UTC';
ALTER ROLE aifina_worker SET jit = 'off';
ALTER ROLE aifina_worker SET transaction_timeout = '120s';
ALTER ROLE aifina_worker SET statement_timeout = '30s';
ALTER ROLE aifina_worker SET idle_in_transaction_session_timeout = '15s';
ALTER ROLE aifina_worker SET lock_timeout = '2s';
ALTER ROLE aifina_worker SET temp_file_limit = '512MB';

-- =============================================================================
-- 5. Рантайм Control Plane (схема aifina_cp)
-- =============================================================================
CREATE ROLE aifina_cp_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
    PASSWORD 'SCRAM-SHA-256$4096:/* provisioned_by_vault */';
ALTER ROLE aifina_cp_runtime SET TimeZone = 'UTC';
ALTER ROLE aifina_cp_runtime SET transaction_timeout = '10s';
ALTER ROLE aifina_cp_runtime SET statement_timeout = '3s';
ALTER ROLE aifina_cp_runtime SET lock_timeout = '2s';

-- =============================================================================
-- 6. Репликатор HA-кластера и стендбаев чтения (WAIT FOR LSN в PG 19)
-- =============================================================================
CREATE ROLE aifina_replicator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE REPLICATION NOBYPASSRLS
    PASSWORD 'SCRAM-SHA-256$4096:/* provisioned_by_vault */';

-- Расширения и параметры базы Data Plane (PGDATA=/var/lib/postgresql/19/docker)
CREATE EXTENSION IF NOT EXISTS btree_gist;
CREATE EXTENSION IF NOT EXISTS vector;
ALTER DATABASE CURRENT SET default_toast_compression = 'lz4';
ALTER DATABASE CURRENT SET TimeZone = 'UTC';
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO axioma_app, aifina_runtime, aifina_worker;
```

### 3.2 Атомарный 1-RTT пролог транзакции (8 локальных GUC) и `STABLE`-аксессоры `InitPlan`

Каждая транзакция `Pool.runTx` (`postgres: ^3.5.19+`) открывается параметризованным прологом с `is_local = true`, гарантирующим автоматическую очистку контекста ядром PostgreSQL при `COMMIT` или `ROLLBACK` в транзакционном пуле:

```sql
-- Исполняется первым прологом внутри BEGIN ... COMMIT:
SET LOCAL statement_timeout = '15000ms';
SELECT
    set_config('axioma.tenant_id',             $1, true), -- L1 Client Account / Holding ULID
    set_config('axioma.org_id',                $2, true), -- L2 Legal Entity core_organization.id ULID
    set_config('axioma.actor_id',              $3, true), -- Субъект core_user.id или partner_staff ULID
    set_config('axioma.active_persona',        $4, true), -- Единственная персона сессии (|active_persona| = 1)
    set_config('axioma.visible_direction_ids', $5, true), -- '*' (все ЦФО) либо CSV отсортированных ULID '01J...,01K...'
    set_config('axioma.read_sensitive',        $6, true), -- 'true' | 'false' (вычисляется PDP из персоны, кастомных ролей и грантов)
    set_config('axioma.sandbox',               $7, true), -- 'true' | 'false' (контур OverlaySandbox Studio, мутант M12)
    set_config('axioma.placement_epoch',       $8, true); -- Монотонная эпоха размещения против split-brain Online ModeMigration
```

Функции-аксессоры с пометкой `STABLE PARALLEL SAFE` вызываются внутри политик RLS через скалярный подзапрос `(SELECT app_org_id())`, что заставляет оптимизатор PostgreSQL 19 вычислить GUC ровно один раз на запрос (`InitPlan`), а не на каждую строку сканирования индекса:

```sql
CREATE OR REPLACE FUNCTION public.app_tenant_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.tenant_id', true), '');
$$;

CREATE OR REPLACE FUNCTION public.app_org_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.org_id', true), '');
$$;

CREATE OR REPLACE FUNCTION public.app_actor_id()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.actor_id', true), '');
$$;

CREATE OR REPLACE FUNCTION public.app_active_persona()
RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.active_persona', true), '');
$$;

CREATE OR REPLACE FUNCTION public.app_direction_allowed(p_direction_id TEXT)
RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE
        WHEN p_direction_id IS NULL THEN TRUE
        WHEN current_setting('axioma.visible_direction_ids', true) = '*' THEN TRUE
        WHEN NULLIF(current_setting('axioma.visible_direction_ids', true), '') IS NULL THEN FALSE
        ELSE p_direction_id = ANY(string_to_array(current_setting('axioma.visible_direction_ids', true), ','))
    END;
$$;

CREATE OR REPLACE FUNCTION public.app_can_read_sensitive()
RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.read_sensitive', true), ''), 'false') = 'true';
$$;

CREATE OR REPLACE FUNCTION public.app_is_sandbox()
RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.sandbox', true), ''), 'false') = 'true';
$$;

CREATE OR REPLACE FUNCTION public.app_placement_epoch()
RETURNS BIGINT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.placement_epoch', true), ''), '0')::BIGINT;
$$;
```

### 3.3 Эталонный фрагмент конфигурации `Yandex Odyssey 1.3+`

```text
database "aifina_pod_0001" {
    user "aifina_runtime" {
        authentication "scram-sha-256"
        storage "pg19_pod_0001_primary"
        pool "transaction"
        pool_size 48
        pool_timeout 2000
        pool_ttl 300
        pool_discard no
        pool_cancel yes
        pool_rollback yes
        pool_reserve_prepared_statement yes
        client_fwd_error yes
    }
    user "aifina_worker" {
        authentication "scram-sha-256"
        storage "pg19_pod_0001_primary"
        pool "transaction"
        pool_size 8
        pool_timeout 5000
        pool_discard no
        pool_cancel yes
        pool_rollback yes
        pool_reserve_prepared_statement yes
    }
}
```

---

## 4. Канонический SQL-шаблон парного PG 19 `ENABLE + FORCE RLS` (`ADR-010`, `Premortem К4`)

### 4.1 Физика ловушки `Premortem К4`

В PostgreSQL итоговый предикат доступа строки вычисляется по булевой формуле:
`ROW_VISIBLE = (P_1 OR P_2 OR ... OR P_m) AND (R_1 AND R_2 AND ... AND R_k)`,
где `P_i` — политики `AS PERMISSIVE`, а `R_j` — политики `AS RESTRICTIVE`.
1. **Дефект одиночной `RESTRICTIVE`-политики (`Premortem К4`):** если создать на таблице только `axg_tenant AS RESTRICTIVE` и забыть `AS PERMISSIVE`, дизъюнкция пустого множества `PERMISSIVE`-политик равна `FALSE`, и таблица молча возвращает **`0` строк** на любой `SELECT` и отвергает любой `INSERT`!
2. **Дефект одиночных `PERMISSIVE`-политик:** если кодировать `org_id = ...` внутри `PERMISSIVE`-политики без `RESTRICTIVE`-рамки, любая дополнительная `PERMISSIVE`-политика, добавленная плагином с забытым `org_id`, склеивается через `OR` и мгновенно открывает чтение чужих тенантов.

Поэтому компилятор `rls_compiler.dart` (`renderRls`) генерирует **исключительно неразрывную пару**: одну рамку `axg_tenant AS RESTRICTIVE FOR ALL` + четыре командные политики `axg_scope_select / insert / update / delete AS PERMISSIVE`, проверяемые в CI мутационным гейтом `rls_ci_diff M1..M12`.

### 4.2 Шаблон A — Стандартная мутабельная тенантная таблица со скоупом ЦФО (`direction_id`)

```sql
ALTER TABLE public."<table_name>" OWNER TO aifina_owner;
GRANT SELECT, INSERT, UPDATE, DELETE ON public."<table_name>" TO axioma_app;

ALTER TABLE public."<table_name>" ENABLE ROW LEVEL SECURITY;
ALTER TABLE public."<table_name>" FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS axg_tenant       ON public."<table_name>";
DROP POLICY IF EXISTS axg_scope_select ON public."<table_name>";
DROP POLICY IF EXISTS axg_scope_insert ON public."<table_name>";
DROP POLICY IF EXISTS axg_scope_update ON public."<table_name>";
DROP POLICY IF EXISTS axg_scope_delete ON public."<table_name>";

-- 1. Непробиваемая тенантная рамка (при пустом GUC сравнение org_id = NULL даёт UNKNOWN -> FALSE)
CREATE POLICY axg_tenant ON public."<table_name>"
    AS RESTRICTIVE
    FOR ALL
    TO axioma_app
    USING (org_id = (SELECT public.app_org_id()))
    WITH CHECK (org_id = (SELECT public.app_org_id()));

-- 2. Командные PERMISSIVE-политики (скомпилированные из TableSpec в rls_compiler.dart)
CREATE POLICY axg_scope_select ON public."<table_name>"
    AS PERMISSIVE FOR SELECT TO axioma_app
    USING (
        (SELECT public.app_actor_id()) IS NOT NULL
        AND public.app_direction_allowed(direction_id)
    );

CREATE POLICY axg_scope_insert ON public."<table_name>"
    AS PERMISSIVE FOR INSERT TO axioma_app
    WITH CHECK (
        (SELECT public.app_actor_id()) IS NOT NULL
        AND (SELECT public.app_active_persona()) <> 'external_auditor'
        AND public.app_direction_allowed(direction_id)
    );

CREATE POLICY axg_scope_update ON public."<table_name>"
    AS PERMISSIVE FOR UPDATE TO axioma_app
    USING (
        (SELECT public.app_actor_id()) IS NOT NULL
        AND (SELECT public.app_active_persona()) <> 'external_auditor'
        AND public.app_direction_allowed(direction_id)
    )
    WITH CHECK (
        org_id = (SELECT public.app_org_id())
        AND public.app_direction_allowed(direction_id)
    );

-- Физическое удаление справочников и первички запрещено (мягкая архивация is_active = false)
CREATE POLICY axg_scope_delete ON public."<table_name>"
    AS PERMISSIVE FOR DELETE TO axioma_app
    USING (FALSE);
```

### 4.3 Шаблон B — Неизменяемая `WORM Append-Only` таблица с защитой `is_sensitive` (на обе ноги проводки)

Каноническое физическое имя таблицы строк Главной книги — **`public.fin_journal_line`** (`FinanceTablePolicy.line`); для обратной совместимости читателей и ранних вызовов создаётся `security_invoker` представление `public.fin_posting_line` (в SQLite `STRICT` — read-only `CREATE VIEW fin_posting_line AS SELECT * FROM fin_journal_line;`).

```sql
ALTER TABLE public.fin_journal_line OWNER TO aifina_owner;
-- На уровне GRANT роли приложения физически лишены UPDATE и DELETE:
GRANT SELECT, INSERT ON public.fin_journal_line TO axioma_app;
REVOKE UPDATE, DELETE, TRUNCATE ON public.fin_journal_line FROM axioma_app, aifina_runtime, aifina_worker;

ALTER TABLE public.fin_journal_line ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.fin_journal_line FORCE ROW LEVEL SECURITY;

CREATE POLICY axg_tenant ON public.fin_journal_line
    AS RESTRICTIVE FOR ALL TO axioma_app
    USING (org_id = (SELECT public.app_org_id()))
    WITH CHECK (org_id = (SELECT public.app_org_id()));

-- Если любая нога проводки помечена is_sensitive = TRUE (счёт 70 / ФОТ топ-менеджмента),
-- скрывается ВСЯ проводка целиком (обе ноги Дт и Кт), исключая атаку вычитанием (ADR-012, ADR-060)!
CREATE POLICY axg_scope_select ON public.fin_journal_line
    AS PERMISSIVE FOR SELECT TO axioma_app
    USING (
        (SELECT public.app_actor_id()) IS NOT NULL
        AND public.app_direction_allowed(direction_id)
        AND (
            NOT is_sensitive_entry
            OR (SELECT public.app_can_read_sensitive())
        )
    );

CREATE POLICY axg_scope_insert ON public.fin_journal_line
    AS PERMISSIVE FOR INSERT TO axioma_app
    WITH CHECK (
        (SELECT public.app_actor_id()) IS NOT NULL
        AND (SELECT public.app_active_persona()) IN ('owner', 'cfo', 'chief_accountant', 'primary_accountant', 'hr_payroll')
    );

CREATE POLICY axg_scope_update ON public.fin_journal_line
    AS PERMISSIVE FOR UPDATE TO axioma_app
    USING (FALSE) WITH CHECK (FALSE);

CREATE POLICY axg_scope_delete ON public.fin_journal_line
    AS PERMISSIVE FOR DELETE TO axioma_app
    USING (FALSE);

-- Совместимый security_invoker алиас (наследует FORCE RLS базовой fin_journal_line):
CREATE OR REPLACE VIEW public.fin_posting_line
    WITH (security_invoker = true)
    AS SELECT * FROM public.fin_journal_line;
ALTER VIEW public.fin_posting_line OWNER TO aifina_owner;
GRANT SELECT, INSERT ON public.fin_posting_line TO axioma_app;
```

---

## 5. Канонические SQL-триггеры инвариантов (PostgreSQL 19 ↔ SQLite 3 `STRICT`)

### 5.1 Двойной баланс `I1a (balance)` + `I1b (off_balance через 000.OB)` и запрет синтетики (`ADR-019`, `T12`)

#### PostgreSQL 19 (`DEFERRABLE INITIALLY DEFERRED CONSTRAINT TRIGGER`)

```sql
CREATE OR REPLACE FUNCTION public.fn_enforce_journal_entry_invariants()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    v_line_count       BIGINT;
    v_synthetic_count  BIGINT;
    v_bal_dr           NUMERIC;
    v_bal_cr           NUMERIC;
    v_off_dr           NUMERIC;
    v_off_cr           NUMERIC;
BEGIN
    SELECT
        COUNT(*),
        COUNT(*) FILTER (WHERE NOT av.is_postable),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'balance'     AND l.side = 'debit'),  0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'balance'     AND l.side = 'credit'), 0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'off_balance' AND l.side = 'debit'),  0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'off_balance' AND l.side = 'credit'), 0)
    INTO v_line_count, v_synthetic_count, v_bal_dr, v_bal_cr, v_off_dr, v_off_cr
    FROM public.fin_journal_line l
    JOIN public.fin_account_version av
      ON av.org_id = l.org_id AND av.id = l.account_version_id
    WHERE l.org_id = NEW.org_id
      AND l.entry_id = NEW.entry_id;

    IF v_line_count < 2 THEN
        RAISE EXCEPTION 'ERR_LEDGER_MIN_LINES: entry % has % lines (min 2 required)', NEW.entry_id, v_line_count
            USING ERRCODE = '23514';
    END IF;

    IF v_synthetic_count > 0 THEN
        RAISE EXCEPTION 'SYNTHETIC_ACCOUNT_POSTING: entry % posts to non-postable group account (60/62/76/90/91)', NEW.entry_id
            USING ERRCODE = '23514';
    END IF;

    -- Инвариант I1a: замкнутый баланс балансовых счетов (01..99)
    IF v_bal_dr <> v_bal_cr THEN
        RAISE EXCEPTION 'ERR_I1A_BALANCE_MISMATCH: entry % balance Dr=% <> Cr=%', NEW.entry_id, v_bal_dr, v_bal_cr
            USING ERRCODE = '23514';
    END IF;

    -- Инвариант I1b: замкнутый баланс забалансовых счетов (001..011 через мост 000.OB)
    IF v_off_dr <> v_off_cr THEN
        RAISE EXCEPTION 'ERR_I1B_OFFBALANCE_MISMATCH: entry % off_balance Dr=% <> Cr=%', NEW.entry_id, v_off_dr, v_off_cr
            USING ERRCODE = '23514';
    END IF;

    RETURN NULL;
END;
$$;

-- Запрет дозаписи строк в уже запечатанную проводку (O(N) проверка ровно 1 раз при INSERT INTO fin_entry_seal):
CREATE OR REPLACE FUNCTION public.fn_forbid_line_append_after_seal()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM public.fin_entry_seal s WHERE s.org_id = NEW.org_id AND s.entry_id = NEW.entry_id) THEN
        RAISE EXCEPTION 'ERR_ENTRY_ALREADY_SEALED: cannot append lines to sealed entry %', NEW.entry_id USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_fin_line_no_post_after_seal
    BEFORE INSERT ON public.fin_journal_line
    FOR EACH ROW EXECUTE FUNCTION public.fn_forbid_line_append_after_seal();

CREATE CONSTRAINT TRIGGER trg_fin_journal_entry_balance_i1
    AFTER INSERT ON public.fin_entry_seal
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    EXECUTE FUNCTION public.fn_enforce_journal_entry_invariants();
```

#### SQLite 3 `STRICT` (Паттерн запечатывания `fin_entry_seal` + `DEFERRABLE` FK, `T12`)

В SQLite отсутствует `CONSTRAINT TRIGGER ... DEFERRABLE`, но нативно поддерживаются `DEFERRABLE INITIALLY DEFERRED` внешние ключи. Каждая шапка `fin_journal_entry` ссылается отложенным FK на запись `fin_entry_seal(org_id, entry_id)`, которая вставляется `Ledger.post()` последним шагом пакета и запускает синхронную проверку всех уже вставленных строк:

```sql
CREATE TABLE fin_entry_seal (
    org_id      TEXT    NOT NULL,
    entry_id    TEXT    NOT NULL,
    sealed_at   INTEGER NOT NULL,
    PRIMARY KEY (org_id, entry_id),
    FOREIGN KEY (org_id, entry_id) REFERENCES fin_journal_entry (org_id, id) ON DELETE RESTRICT
) STRICT;

-- В таблице fin_journal_entry объявляется обратный отложенный ключ:
-- FOREIGN KEY (org_id, seal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED

CREATE TRIGGER trg_sqlite_fin_entry_seal_i1
BEFORE INSERT ON fin_entry_seal
FOR EACH ROW
BEGIN
    SELECT CASE
        WHEN (SELECT COUNT(*) FROM fin_journal_line WHERE org_id = NEW.org_id AND entry_id = NEW.entry_id) < 2
        THEN RAISE(ABORT, 'ERR_LEDGER_MIN_LINES')
    END;

    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_journal_line l
            JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.is_postable = 0
        )
        THEN RAISE(ABORT, 'SYNTHETIC_ACCOUNT_POSTING')
    END;

    -- Инвариант I1a (balance)
    SELECT CASE
        WHEN COALESCE((
            SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END)
            FROM fin_journal_line l
            JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.account_class = 'balance'
        ), 0) <> 0
        THEN RAISE(ABORT, 'ERR_I1A_BALANCE_MISMATCH')
    END;

    -- Инвариант I1b (off_balance через 000.OB)
    SELECT CASE
        WHEN COALESCE((
            SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE -l.base_amount_minor END)
            FROM fin_journal_line l
            JOIN fin_account_version av ON av.org_id = l.org_id AND av.id = l.account_version_id
            WHERE l.org_id = NEW.org_id AND l.entry_id = NEW.entry_id AND av.account_class = 'off_balance'
        ), 0) <> 0
        THEN RAISE(ABORT, 'ERR_I1B_OFFBALANCE_MISMATCH')
    END;
END;
```

---

### 5.2 Потолок частичного и полного Красного сторно `I3` по всем 4 величинам `(amount_minor, base_amount_minor, nu_amount_minor, qty_micro)` (`ADR-020`)

На физическом уровне в `fin_journal_line` отсутствуют вычисляемые колонки `pr_amount_minor` / `vr_amount_minor` (`0` физических ПР/ВР колонок, балансовый ПБУ 18/02 № 121н), поэтому инвариант потолка `I3` проверяет ровно **4 хранимые величины** `(amount_minor, base_amount_minor, nu_amount_minor, qty_micro)`.

#### PostgreSQL 19

```sql
CREATE OR REPLACE FUNCTION public.fn_enforce_red_storno_ceiling_i3()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    v_orig     RECORD;
    v_cum_base NUMERIC;
    v_cum_amt  NUMERIC;
    v_cum_nu   NUMERIC;
    v_cum_qty  NUMERIC;
BEGIN
    IF NEW.storno_of_line_id IS NULL THEN
        RETURN NULL;
    END IF;

    -- Сериализация конкурентных частичных сторно одной и той же исходной строки
    PERFORM pg_advisory_xact_lock(hashtextextended(NEW.org_id || ':storno:' || NEW.storno_of_line_id, 0));

    SELECT id, book_code, side, account_version_id, is_red_storno,
           amount_minor, base_amount_minor, nu_amount_minor, qty_micro
    INTO v_orig
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id AND id = NEW.storno_of_line_id;

    IF NOT FOUND OR v_orig.is_red_storno THEN
        RAISE EXCEPTION 'I3_INVALID_STORNO_TARGET: line % cannot reference missing or storno line %',
            NEW.id, NEW.storno_of_line_id USING ERRCODE = '23514';
    END IF;

    IF NEW.book_code <> v_orig.book_code THEN
        RAISE EXCEPTION 'I3_STORNO_BOOK_MISMATCH: storno line % book % <> original book %',
            NEW.id, NEW.book_code, v_orig.book_code USING ERRCODE = '23514';
    END IF;

    IF NEW.is_red_storno AND (NEW.side <> v_orig.side OR NEW.account_version_id <> v_orig.account_version_id) THEN
        RAISE EXCEPTION 'I3_RED_STORNO_SIDE_MUTATION: red storno % must preserve original side and account',
            NEW.id USING ERRCODE = '23514';
    END IF;

    IF NEW.is_red_storno AND (
        (v_orig.base_amount_minor >= 0 AND NEW.base_amount_minor > 0)
        OR (v_orig.amount_minor >= 0 AND NEW.amount_minor > 0)
        OR (v_orig.nu_amount_minor >= 0 AND NEW.nu_amount_minor > 0)
        OR (v_orig.qty_micro >= 0 AND NEW.qty_micro > 0)
    ) THEN
        RAISE EXCEPTION 'I3_RED_STORNO_SIGN_VIOLATION: red storno % must have non-positive deltas against non-negative original %',
            NEW.id, v_orig.id USING ERRCODE = '23514';
    END IF;

    SELECT
        COALESCE(SUM(ABS(base_amount_minor)), 0),
        COALESCE(SUM(ABS(amount_minor)), 0),
        COALESCE(SUM(ABS(nu_amount_minor)), 0),
        COALESCE(SUM(ABS(qty_micro)), 0)
    INTO v_cum_base, v_cum_amt, v_cum_nu, v_cum_qty
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id AND storno_of_line_id = v_orig.id;

    IF v_cum_base > ABS(v_orig.base_amount_minor)
       OR v_cum_amt > ABS(v_orig.amount_minor)
       OR v_cum_nu > ABS(v_orig.nu_amount_minor)
       OR v_cum_qty > ABS(v_orig.qty_micro)
    THEN
        RAISE EXCEPTION 'I3_STORNO_OVERFLOW: cumulative storno (base=%, amt=%, nu=%, qty=%) exceeds original line %',
            v_cum_base, v_cum_amt, v_cum_nu, v_cum_qty, v_orig.id
            USING ERRCODE = '23514';
    END IF;

    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER trg_fin_journal_line_storno_i3
    AFTER INSERT ON public.fin_journal_line
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW
    EXECUTE FUNCTION public.fn_enforce_red_storno_ceiling_i3();
```

#### SQLite 3 `STRICT`

```sql
CREATE TRIGGER trg_sqlite_fin_journal_line_storno_i3
BEFORE INSERT ON fin_journal_line
FOR EACH ROW
WHEN NEW.storno_of_line_id IS NOT NULL
BEGIN
    SELECT CASE
        WHEN NOT EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id
              AND o.id = NEW.storno_of_line_id
              AND o.book_code = NEW.book_code
              AND o.is_red_storno = 0
        )
        THEN RAISE(ABORT, 'I3_INVALID_STORNO_TARGET')
    END;

    SELECT CASE
        WHEN NEW.is_red_storno = 1 AND NOT EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id
              AND o.id = NEW.storno_of_line_id
              AND o.side = NEW.side
              AND o.account_version_id = NEW.account_version_id
        )
        THEN RAISE(ABORT, 'I3_RED_STORNO_SIDE_MUTATION')
    END;

    SELECT CASE
        WHEN NEW.is_red_storno = 1 AND EXISTS (
            SELECT 1 FROM fin_journal_line o
            WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id
              AND (
                  (o.base_amount_minor >= 0 AND NEW.base_amount_minor > 0)
                  OR (o.amount_minor >= 0 AND NEW.amount_minor > 0)
                  OR (o.nu_amount_minor >= 0 AND NEW.nu_amount_minor > 0)
                  OR (o.qty_micro >= 0 AND NEW.qty_micro > 0)
              )
        )
        THEN RAISE(ABORT, 'I3_RED_STORNO_SIGN_VIOLATION')
    END;

    SELECT CASE
        WHEN (
            COALESCE((SELECT SUM(ABS(s.base_amount_minor)) FROM fin_journal_line s
                      WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id), 0)
            + ABS(NEW.base_amount_minor)
        ) > ABS((SELECT o.base_amount_minor FROM fin_journal_line o
                 WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id))
        OR (
            COALESCE((SELECT SUM(ABS(s.amount_minor)) FROM fin_journal_line s
                      WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id), 0)
            + ABS(NEW.amount_minor)
        ) > ABS((SELECT o.amount_minor FROM fin_journal_line o
                 WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id))
        OR (
            COALESCE((SELECT SUM(ABS(s.nu_amount_minor)) FROM fin_journal_line s
                      WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id), 0)
            + ABS(NEW.nu_amount_minor)
        ) > ABS((SELECT o.nu_amount_minor FROM fin_journal_line o
                 WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id))
        OR (
            COALESCE((SELECT SUM(ABS(s.qty_micro)) FROM fin_journal_line s
                      WHERE s.org_id = NEW.org_id AND s.storno_of_line_id = NEW.storno_of_line_id), 0)
            + ABS(NEW.qty_micro)
        ) > ABS((SELECT o.qty_micro FROM fin_journal_line o
                 WHERE o.org_id = NEW.org_id AND o.id = NEW.storno_of_line_id))
        THEN RAISE(ABORT, 'I3_STORNO_OVERFLOW')
    END;
END;
```

---

### 5.3 Защита неизменяемости `WORM Append-Only` (`INV-FIN-01`, 402-ФЗ)

Навешивается на все таблицы Главной книги (`fin_journal_entry`, `fin_journal_line` [с представлением-алиасом `fin_posting_line`], `fin_posting_group`, `fin_entry_seal`), аудита (`sys_audit_record`, `authz_read_audit`), журнала ИИ (`agt_events`) и актов уничтожения ПДн (`pii_destruction_act`):

```sql
-- PostgreSQL 19:
CREATE OR REPLACE FUNCTION public.fn_worm_append_only_guard()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'ERR_WORM_IMMUTABLE: % on append-only table %.% is prohibited',
        TG_OP, TG_TABLE_SCHEMA, TG_TABLE_NAME
        USING ERRCODE = '55000';
END;
$$;

CREATE TRIGGER trg_worm_fin_journal_entry
    BEFORE UPDATE OR DELETE ON public.fin_journal_entry
    FOR EACH ROW EXECUTE FUNCTION public.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_journal_line
    BEFORE UPDATE OR DELETE ON public.fin_journal_line
    FOR EACH ROW EXECUTE FUNCTION public.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_sys_audit_record
    BEFORE UPDATE OR DELETE ON public.sys_audit_record
    FOR EACH ROW EXECUTE FUNCTION public.fn_worm_append_only_guard();

-- SQLite 3 STRICT (шаблон для каждой WORM-таблицы):
CREATE TRIGGER trg_sqlite_worm_upd_fin_journal_line
BEFORE UPDATE ON fin_journal_line
BEGIN
    SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: UPDATE on fin_journal_line is prohibited');
END;

CREATE TRIGGER trg_sqlite_worm_del_fin_journal_line
BEFORE DELETE ON fin_journal_line
BEGIN
    SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE: DELETE on fin_journal_line is prohibited');
END;
```

Для шапок первичных документов (`doc_header` / `doc_primary_header`) действует монотонный замок проведённого состояния: после `status = 'POSTED'` запрещено любое изменение сумм, дат, контрагента или возврат в `'DRAFT'` — разрешён только однократный переход статуса в `'REVERSED'` или `'SUPERSEDED_BY_ADJUSTMENT'`.

---

### 5.4 Битемпоральная целостность полуинтервалов `[valid_from, valid_to)` (`GiST EXCLUDE` ↔ SQLite `T11`)

Все темпоральные таблицы (`TemporalColumns`: `id`, `valid_from`, `valid_to`, `recorded_at`, `superseded_by_id`) объявляют внешний ключ **`superseded_by_id REFERENCES <table>(id) DEFERRABLE INITIALLY DEFERRED`** и обновляются исключительно операцией `TemporalRepository.supersede()` в детерминированном порядке **без дедлока**: (1) `UPDATE <table> SET superseded_by_id = :new_ulid WHERE id = :old_ulid AND superseded_by_id IS NULL` (`V1` немедленно покидает частичный индекс `WHERE superseded_by_id IS NULL`, а отложенный FK ждёт `COMMIT`), затем (2) `INSERT INTO <table> (id, ..., superseded_by_id) VALUES (:new_ulid, ..., NULL)`, затем (3) `COMMIT` (мутация бизнес-колонок запрещена линтом `AxiomaNoTemporalUpdate`).

#### PostgreSQL 19 (`btree_gist` `EXCLUDE` + `DEFERRABLE INITIALLY DEFERRED` FK)

```sql
-- Календарная темпоральная ось YYYY-MM-DD (совпадает с живым erp-sdk StorageType.text в fin_account_version и fa_asset_revision):
ALTER TABLE public.fin_account_version
    ADD CONSTRAINT excl_fin_account_version_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        account_id WITH =,
        daterange(valid_from::date, COALESCE(valid_to::date, 'infinity'::date), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL);

-- Пример для календарной битемпоральной таблицы ревизий ОС (ФСБУ 6/2020):
ALTER TABLE public.fa_asset_revision
    ADD CONSTRAINT excl_fa_asset_revision_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        asset_id WITH =,
        daterange(valid_from::date, COALESCE(valid_to::date, 'infinity'::date), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL);
```

#### SQLite 3 `STRICT` (Триггер полуинтервалов `[valid_from, valid_to)` + `DEFERRABLE INITIALLY DEFERRED` FK)

```sql
CREATE TRIGGER trg_sqlite_fin_account_version_no_overlap
BEFORE INSERT ON fin_account_version
FOR EACH ROW
WHEN NEW.superseded_by_id IS NULL
BEGIN
    SELECT CASE
        WHEN NEW.valid_to IS NOT NULL AND NEW.valid_to <= NEW.valid_from
        THEN RAISE(ABORT, 'ERR_TEMPORAL_INVALID_INTERVAL')
    END;

    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_account_version existing
            WHERE existing.org_id = NEW.org_id
              AND existing.account_id = NEW.account_id
              AND existing.superseded_by_id IS NULL
              AND NEW.valid_from < COALESCE(existing.valid_to, '9999-12-31')
              AND existing.valid_from < COALESCE(NEW.valid_to, '9999-12-31')
        )
        THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01')
    END;
END;

-- Разрешено обновлять ТОЛЬКО колонку superseded_by_id с NULL на ненулевой ULID при supersede():
CREATE TRIGGER trg_sqlite_fin_account_version_immutable_cols
BEFORE UPDATE ON fin_account_version
FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.org_id <> OLD.org_id
  OR NEW.account_id <> OLD.account_id
  OR NEW.valid_from <> OLD.valid_from
  OR COALESCE(NEW.valid_to, '') <> COALESCE(OLD.valid_to, '')
  OR NEW.name_i18n <> OLD.name_i18n
BEGIN
    SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN');
END;
```
