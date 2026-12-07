# DDL 00: Конвенции физической схемы, кодогенерация `TableSpec`, прагмы `sqlite3mc`, роли PG 19 (`axioma_ledger_guard`), шаблоны `FORCE RLS` и триггеры инвариантов

> **Ось спецификации:** [S01 — Матрица паритета схем БД и RLS](../S01-database-schema-parity-and-rls-matrix.md) · [**Оверрайд 2.0**](../../00-ARCHITECTURE-OVERRIDE.md) · [**Rust SDK & Pins `v2/01`**](../v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [**Tax DDL `v2/02`**](../v2/02-universal-tax-engine-and-packs.md)
> **Эталонные миграции:** [0001_pg19_roles_gucs_and_paired_rls_helpers.sql](../../examples/migrations/0001_pg19_roles_gucs_and_paired_rls_helpers.sql) · [0002_ledger_dual_balance_red_storno_and_worm_triggers.sql](../../examples/migrations/0002_ledger_dual_balance_red_storno_and_worm_triggers.sql) · [0003_bitemporal_gist_open_items_and_pii_vault.sql](../../examples/migrations/0003_bitemporal_gist_open_items_and_pii_vault.sql) · [0004_drift_sqlite_strict_parity_triggers.sql](../../examples/migrations/0004_drift_sqlite_strict_parity_triggers.sql)
> **Нормативные источники:** [DECISIONS.md](../../DECISIONS.md), [Кластер 01 (`ADR-003..005`)](../../decisions/01-platform-stack-rust-and-3-contours.md), [Кластер 02 (`ADR-009..010`, `ADR-013`)](../../decisions/02-tenancy-access-licensing-and-whitelabel.md), [Кластер 03 (`ADR-017..024`)](../../decisions/03-metadata-ledger-and-zero-reposting.md), [Кластер 05 (`ADR-033`)](../../decisions/05-edo-ukep-archive-and-bank-treasury.md), [Кластер 10 (`ADR-072`, `ADR-074`)](../../decisions/10-ecosystem-reghub-verification-and-swarm.md).

---

## 1. Канонический маппинг типов `Rust Core` (`SQLite 3.54+ STRICT`) ↔ `PostgreSQL 19.0` и Single-Source генерация DDL

Все физические таблицы ядра `crates/aifina-rs` (`aifina-store-pg` / `aifina-store-sqlite`) подчиняются закону **нулевой потери точности (`Zero-Float`)** и **побайтового расчётного паритета** между локальной файловой БД `SQLite 3.54+ STRICT WAL` (`sqlite3mc 2.7.1`) и облачным/серверным кластером `PostgreSQL 19.0`.

### 1.1 Таблица соответствия физических и доменных типов

| Доменный профиль | Rust Core тип (`aifina-core`) | SQLite 3 (`STRICT`) | PostgreSQL 19.0 | Ограничения (`CHECK`) и правила сериализации |
|---|---|---|---|---|
| **Внутренний PK / FK (`PrefixedUlid`)** | `PrefixedUlid` (`OrgId`, `PartyId`, `DocId`, `TaxId`, 30–31 симв.) | `TEXT NOT NULL CHECK (length(id) BETWEEN 30 AND 31)` | `TEXT COLLATE "C" NOT NULL CHECK (id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$')` | Префикс домена + `_` + 26-симв. Crockford Base32 ULID (`org_01J...`, `pty_01J...`, см. [`v2/01 §2.2`](../v2/01-rust-erp-sdk-structure-naming-and-pins.md)); `0` бинарного кастинга в `UUIDv7`. Внешние `UUIDv7`/`BIGINT` маппятся исключительно через `ext_identity_link`. |
| **Деньги (`Money`)** | `Money { minor: i64, currency }` (`i128` в промежуточных делениях) | `INTEGER NOT NULL` | `BIGINT NOT NULL` | Знаковые `i64` минорные единицы (ISO 4217); на строках ГК и `tax_ledger_entry` жёсткий предел `BETWEEN -999999999999999 AND 999999999999999` (`±(10^15 - 1)`, `OPUS-Z1-13`) и `line_no BETWEEN 1 AND 9000`. `0 REAL / FLOAT / DOUBLE PRECISION`. На всех внешних JCS/JSON/FRB швах **всегда** сериализуется строковым объектом `{"currency":"RUB","minor":"1250050"}`. |
| **Складские количества (`qty_micro`)** | `QtyMicro(i64)` (`10^6`) | `INTEGER NOT NULL` | `BIGINT NOT NULL` | Фиксированный масштаб `10^6` (`1 шт. = 1000000`, `0.325 кг = 325000`), предел строки ГК `BETWEEN -999999999999999 AND 999999999999999` с полярностью знака по `is_red_storno` (`OPUS-Z1-18`). |
| **Налоговые ставки (`RationalRate`) и доли (`rate_nano`)** | `RationalRate { num: i64, den: i64 }` + явный `RoundingMode` (в `aifina-tax`); `rate_nano: i64` (`10^9`) для общих долей | `INTEGER NOT NULL` (`rate_den > 0`) | `BIGINT NOT NULL CHECK (rate_den > 0)` | В `aifina-tax` все ставки и курсы FX строго рациональные `(rate_num, rate_den)` (`22/100`, `22/122`, `5/105`, `7/107`) + **обязательный явный `rounding_mode` без `DEFAULT`** ([`v2/02 §2`](../v2/02-universal-tax-engine-and-packs.md)). Для общих долей/штата допускаются `rate_nano` (`10^9`) и `bps` (`10^4`). |
| **Цены и количества первички ФНС (`N(26.11)`)** | `QtyScaled11(i128)` (масштаб `10^11`) | `TEXT NOT NULL` | `NUMERIC(28, 0) NOT NULL` | Точное целое в масштабе `10^11` под формат Таблицы ФНС № 970 (`ADR-033`, до 11 знаков после запятой без `float`). В SQLite `STRICT` и на проводе хранится канонической знаковой строкой `^-?(0|[1-9][0-9]{0,27})$`; итоговые суммы строки (`net_minor`, `vat_minor`, `gross_minor`) хранятся строго в `BIGINT` копеек. |
| **Календарная учётная дата (`BusinessDate`)** | `BusinessDate` (`String`) | `TEXT NOT NULL CHECK (length(col) = 10 AND date(col, '+0 days') IS col)` | `TEXT COLLATE "C" NOT NULL CHECK (axioma.is_valid_iso_date(col))` | Строгий валидатор реальной календарной даты ISO `'YYYY-MM-DD'` (`1900..2999`, високосные годы, `OPUS-Z1-12`). Вызов `.toUtc()` запрещён для защиты от сдвига даты на границах часовых поясов РФ `UTC+2..UTC+12` (ловушка `T09`). |
| **Системная метка времени (SDK `int64` / CP ISO UTC)** | `i64` (`unix_ms`) / `Instant` | `INTEGER NOT NULL` (SDK) | `BIGINT NOT NULL` (SDK) / `TIMESTAMPTZ NOT NULL` (`aifina_cp`) | В таблицах `erp-sdk` и Data Plane — `unix_epoch_ms` (`BIGINT`) для 100% паритета `ModeMigration` (включая `superseded_at BIGINT`); в таблицах `aifina_cp` — `TIMESTAMPTZ` при сессионном `TimeZone = 'UTC'`. |
| **Логический флаг (`Boolean`)** | `bool` | `INTEGER NOT NULL CHECK (col IN (0, 1))` | `BOOLEAN NOT NULL` | Адаптер rusqlite прозрачно маппит `0/1` ↔ `false/true`. |
| **Канонический JSON (подписываемый JCS)** | `String` (`Rfc8785Jcs` / `CanonicalJsonUtf8V1`) | `TEXT NOT NULL CHECK (json_valid(col) = 1)` | `TEXT COLLATE "C" NOT NULL CHECK (col::jsonb IS NOT NULL)` | Используется для полей под крипто-дайджестом (`facts_snapshot`, `result_jcs`, `raw_meta`), где `JSONB` нарушил бы порядок ключей UTF-16BE (ловушка `T06`). |
| **Индексируемый JSON документа (`Studio` / `ext`)** | `serde_json::Value` | `TEXT NOT NULL CHECK (json_valid(col) = 1)` | `JSONB NOT NULL` | В PG 19 `default_toast_compression = lz4` + `GIN (data_json jsonb_path_ops)`; в SQLite — частичные индексы по `json_extract(data_json, '$.field')`. |
| **Бинарные блобы и криптоконтейнеры (`Blob`)** | `Vec<u8>` | `BLOB NOT NULL` | `BYTEA NOT NULL` | Шифротексты `XChaCha20-Poly1305` (`pii_vault_*`), 24-байтные `nonce`, 32-байтные дайджесты `BLAKE3`/`HMAC-SHA256` или hex-строки `TEXT COLLATE "C"`. |

---

### 1.2 Матрица нейтрализации 14 диалектных ловушек `SQLite 3 STRICT === PostgreSQL 19` (`ADR-072`)

| Код | Именная ловушка | Суть расхождения диалектов | Физическая блокировка в DDL и Rust store |
|---|---|---|---|
| `T01` | **Strict Affinity** | Обычный SQLite молча сохраняет строку `'100'` или `REAL` в колонку `INTEGER`. | Все таблицы SQLite эмитируются строго с суффиксом `) STRICT;` (а составные без суррогатного `id` — `) STRICT, WITHOUT ROWID;`); проверять типы через `TableSpec` и ограничения БД. |
| `T02` | **Int64 Sum Overflow** | В SQLite `SUM(BIGINT)` при переполнении `int64` бросает `integer overflow`, а PG 19 расширяет `SUM(bigint)` до `NUMERIC`; `ABS(INT64_MIN)` переполняет оба диалекта. | Построчный барьер `BETWEEN -999999999999999 AND 999999999999999` (`±(10^15 - 1)`) и `line_no BETWEEN 1 AND 9000` (`9000 * 10^15 < 2^63 - 1`, `OPUS-Z1-13`) + пропорции в Rust (`aifina-core`) через `i128` (`apply_rational_rate`, keyed Hamilton в P3.4). |
| `T03` | **Negative Div / Mod** | Различия округления целочисленного `/` и знака `%` на отрицательных суммах Красного сторно и строк БФО. | Полный запрет деления денег/количеств в SQL; все пропорции и налоги считаются в Rust (`aifina-core`) через `MoneyAllocation` с **явным `RoundingMode`** (`0` скрытых дефолтов). |
| `T04` | **Cyrillic & ULID Collation** | В PG локали ICU сортируют строки иначе, чем побайтовый `BINARY` в SQLite, сдвигая курсоры пагинации. | Все `ULID`, коды счетов, КБК, артикулы и ключи сортировки в PG 19 объявляются как `TEXT COLLATE "C"`; человекочитаемый порядок идёт по предвычисленному `name_sort_key TEXT COLLATE "C"`. |
| `T05` | **NULL Ordering & Tie-Break** | В SQLite `NULL` меньше всех значений (`ASC` = `NULLS FIRST`), в PG `ASC` = `NULLS LAST`; равные `created_at` дают плавающий порядок. | Явное указание `NULLS FIRST` / `NULLS LAST` в компиляторе запросов и обязательный уникальный доводчик `, id ASC` во всех `ORDER BY`. |
| `T06` | **JSON1 vs JSONB** | `JSONB` в PG 19 удаляет пробелы, нормализует числа и сортирует ключи по длине, ломая подписи Ed25519/HMAC. | Поля с крипто-подписями хранятся в `TEXT COLLATE "C"` (канонизированном через `Rfc8785Jcs` до записи); `JSONB` используется только для поисковых мешков `cst_record.data_json`. |
| `T07` | **Bind Placeholders & Limits** | Позиционные параметры `?1..?N` и потолок `SQLITE_MAX_VARIABLE_NUMBER = 32766` против `$1..$65535` в PG 19. | Трансляция параметров в адаптерах sqlx / rusqlite и автоматическое разбиение пакетных `INSERT`/`IN` чанками `<= 500` строк (`<= 16000` параметров). |
| `T08` | **Locking Semantics** | Файловая сериализация писателей в SQLite против гранулярных строковых и рекомендательных блокировок PG 19. | В SQLite запись открывает `BEGIN IMMEDIATE` при `busy_timeout = 5000`; в PG 19 — сортировка ключей до захвата блокировок и строковые блокировки (`fin_storno_ceiling`, `fin_period_lock FOR SHARE`) вместо нестабильных под `REPEATABLE READ` advisory-замков (`OPUS-Z1-07`). |
| `T09` | **Calendar BusinessDate** | Конвертация `DateTime` в UTC сдвигает `2026-04-01 00:30 +03` на `2026-03-31` (чужой квартал НДС!). | Учётные даты (`economic_date`, `occurred_on`, `doc_signed_on`) хранятся как `TEXT` `'YYYY-MM-DD'` с календарной валидацией `axioma.is_valid_iso_date` / `date(col, '+0 days') IS col`. |
| `T10` | **Partial Unique Indexes** | Множественные `NULL` в `UNIQUE` не блокируют дубликаты активных срезов при `superseded_by_id IS NULL`. | Для всех темпоральных и идемпотентных таблиц создаются явные частичные уникальные индексы `CREATE UNIQUE INDEX ... WHERE superseded_by_id IS NULL`. |
| `T11` | **Temporal Non-Overlap** | В PG 19 работает `EXCLUDE USING gist`, отсутствующий в SQLite; приведение `text::date` в PG `STABLE`, а сентинел `'9999-12-31'` даёт off-by-one коллизии. | Без-сентинельные `daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)')` / `int8range(valid_from, valid_to, '[)')` в PG 19 (`23P01`) и триггеры `(existing.valid_to IS NULL OR NEW.valid_from < existing.valid_to) AND (NEW.valid_to IS NULL OR existing.valid_from < NEW.valid_to)` в SQLite (`OPUS-Z1-12`). |
| `T12` | **Deferred Balance Triggers** | В SQLite нет `CREATE CONSTRAINT TRIGGER ... DEFERRABLE INITIALLY DEFERRED` для построчной вставки проводки. | В обоих диалектах баланс `I1a/I1b` проверяется триггером на таблице запечатывания `fin_entry_seal` + отложенным обратным ключом `FOREIGN KEY (org_id, seal_entry_id) REFERENCES fin_entry_seal (org_id, entry_id) DEFERRABLE INITIALLY DEFERRED`, а потолок `I3` — немедленным O(1) инкрементом `fin_storno_ceiling`. |
| `T13` | **Transaction Pooling** | Сессионные `SET`, `LISTEN/NOTIFY`, `TEMP TABLE` без `ON COMMIT DROP` и голые `PREPARE` отравляют соседние транзакции пула. | Только транзакционный `set_config(..., true)` за 1 RTT, `pool_reserve_prepared_statement yes` в Odyssey 1.3+ и статический гейт `aifina-ci pooler-tx-lint`. |
| `T14` | **Idempotent Upsert under RLS** | В PG `ON CONFLICT DO NOTHING` не возвращает существующую строку и под `FORCE RLS` иначе ведёт себя на конфликтах. | В PG 19 применяется нативный `INSERT ... ON CONFLICT (...) DO SELECT FOR UPDATE RETURNING *` + `lease_token` фенсинг (`OPUS-Z8-14`); в SQLite — `INSERT OR IGNORE` + `SELECT` внутри `BEGIN IMMEDIATE`. |

---

### 1.3 Единый декларативный источник DDL в Rust

Манифест схемы задаёт `TableSpec` в `crates/aifina-rs/crates/aifina-schema-gen/src/{rls_manifest,rls_manifest_tables}.rs`. Модуль `rls_compiler.rs` компилирует baseline в `migrations/{pg,sqlite}/` и копию PG в `infra/pg19/migrations/`. Команды `aifina-schema-gen --emit-migrations` и `--check` воспроизводят и сверяют эти артефакты.

При изменении таблицы описать новую форму и явный переход для уже заполненных баз. Проверить обе установки с реальными адаптерами. Для T11 требуются парные поля supersession, составной отложенный FK, GiST только на активном срезе и эквивалентный SQLite overlap-триггер. Supersede допускает однократное заполнение только двух служебных полей. Для T12 требуются обратный отложенный FK, проверка при печати, запрет последующей дописки и WORM. Инварианты, выходящие за возможности текущего генератора, регистрируются версионированными SQL-частями в обоих store.

---

## 2. Крипто-пролог `sqlite3mc 2.7.1` и 3 барьера `StorageSafetyGate` (`ADR-005`, `OPUS-Z1-17г`)

В контуре **Standalone Desktop & Mobile** и малых инсталляциях **Local Server On-Prem (SQLite mode)** используется стабильная сборка **`sqlite3mc 2.7.1`** поверх **SQLite `>= 3.54`** (закрывает `RUSTSEC-2026-0459`) внутри **`crates/aifina-store-sqlite`** (`rusqlite` + сборка upstream амальгамации через `cc`, резерв `sqlcipher-src v421`). До вызова `Connection::open` нативный `StorageSafetyGate` канонизирует путь (`realpath` / `GetFinalPathNameByHandleW`), блокирует сетевые/облачные ФС (`SMB/CIFS`, `NFS`, `WebDAV`, `OneDrive`, `Dropbox`, `Яндекс.Диск`, `iCloud`) и захватывает межпроцессный замок `<db>.aifina.lock`.

### 2.1 Обязательная последовательность SQL-прагм и 3 Fail-Closed барьера соединения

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

-- Шаг 5. Fail-Closed Барьер 3 (OPUS-Z1-17г): без включённых внешних ключей отложенная связка
-- fin_journal_entry -> fin_entry_seal не сработает и проводка закоммитится без проверки баланса I1!
SELECT foreign_keys FROM pragma_foreign_keys;
-- Ожидается строго 1; иначе немедленный отказ открытия пула! (В health-check дополнительно: PRAGMA foreign_key_check).

PRAGMA defer_foreign_keys = OFF;
PRAGMA busy_timeout = 5000;
PRAGMA locking_mode = EXCLUSIVE;
-- Все пишущие транзакции открываются строго через BEGIN IMMEDIATE (исключает SQLITE_BUSY_SNAPSHOT).
```

### 2.2 Онлайн-бэкап зашифрованной БД (`Premortem К6`)

Использование `Litestream v0.5` поверх зашифрованного `sqlite3mc` файла физически запрещено (порча шифрованных кадров WAL). Горячее резервное копирование выполняется без остановки читателей (без копирования внешних ключей корзин `retention-keyring` для соблюдения крипто-шреддинга в бэкапах, `OPUS-Z7-10`):

```sql
VACUUM INTO 'file:/var/lib/aifina/staging/backup_01J9Z8K4M2N6P8Q0R2S4T6V8W0.aifina.bak?cipher=chacha20&hexkey=/* 64_HEX_BACKUP_DEK */';
```

---

## 3. Двухролевая модель доверия PostgreSQL 19.0 (`axioma_app` vs `axioma_ledger_guard`), 1-RTT 8-GUC пролог и `Yandex Odyssey 1.3+` (`ADR-009`, `ADR-010`, Idea #1)

```mermaid
flowchart LR
    App["crates/aifina-server (Rust Axum 0.8 + sqlx 0.9)"] -->|"OLTP (pool_size=48)"| Ody["Yandex Odyssey 1.3+ (transaction + reserve_prepared_statement)"]
    Wrk["Background Workers & MonthCloseDAG"] -->|"Batch (pool_size=8)"| Ody
    Mig["Migration Coordinator (CLI)"] -->|"Direct TCP :5432 (DDL & REPACK CONCURRENTLY)"| PG19["PostgreSQL 19.0 Pod / Dedicated DB"]
    Ody -->|"1-RTT 8-GUC + Shared Org Lock (aifina_runtime / aifina_worker -> axioma_app)"| PG19
    PG19 -->|"SECURITY DEFINER Invariant Triggers (axioma_ledger_guard NOBYPASSRLS)"| PG19
    App -->|"Routing & Radar (aifina_cp_runtime)"| CP["Control Plane PG 19 (aifina_cp)"]
    PG19 -->|"Streaming WAL (aifina_replicator + WAIT FOR LSN)"| Standby["HA Standby Replica"]
```

### 3.1 Архитектурное разделение видимости (`axioma_app`) и инвариантов (`axioma_ledger_guard`, `OPUS-Z1-02/03`)

Если триггеры инвариантов (`I1`, `I3`, замок периода, клиринг) исполняются как `SECURITY INVOKER` под ролью `axioma_app`, их `SELECT` видит только RLS-срез вызывающего актора (`visible_direction_ids`, `read_sensitive`), что позволяет скрыть несбалансированную ногу ФОТ или превысить потолок сторно на `200%`. Напротив, наивный перевод функции в `SECURITY DEFINER` под владельцем таблицы `aifina_owner` при включённом `FORCE ROW LEVEL SECURITY` без политик для `aifina_owner` возвращает `0` строк и блокирует все проводки, а выдача `BYPASSRLS` создаёт риск межтенантной утечки.

Каноническое решение (Эталонная миграция `0001`, Idea #1) вводит выделенную бесправную на вход роль-гарант **`axioma_ledger_guard`** (`NOLOGIN NOSUPERUSER NOBYPASSRLS`):
- владеет функциями `SECURITY DEFINER SET search_path = pg_catalog` (`fn_enforce_entry_period_lock`, `fn_enforce_journal_entry_dual_balance`, `fn_forbid_line_append_after_seal`, `fn_enforce_red_storno_ceiling_i3`, `fn_apply_settlement_leg_delta`, `fn_verify_settlement_batch_conservation`, `fn_guard_storno_allocated_open_item`, `fn_guard_pii_shredding_under_legal_hold`, `assert_write_admission`);
- связана собственной парой политик **`axg_guard_tenant` (`RESTRICTIVE FOR ALL`) + `axg_guard_scope` (`PERMISSIVE FOR ALL`)**, которая жёстко запирает доступ внутри активного `axioma.current_org_id()`, но игнорирует `direction_id` и `is_sensitive_entry`, делая вердикт инвариантов 100% инвариантным к правам видимости актора и подмене GUC перед `COMMIT`.

```sql
-- =============================================================================
-- Кластерные роли Data Plane PostgreSQL 19.0 (синхронизировано с 0001.sql)
-- =============================================================================
CREATE ROLE aifina_owner        NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_cp_owner     NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE axioma_app          NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE axioma_ledger_guard NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;

CREATE ROLE aifina_migrator   LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_runtime    LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_worker     LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_replicator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE REPLICATION   NOBYPASSRLS;

GRANT aifina_owner        TO aifina_migrator;
GRANT axioma_ledger_guard TO aifina_migrator;
GRANT axioma_app          TO aifina_runtime;
GRANT axioma_app          TO aifina_worker;

-- Noisy Neighbor Shield (ADR-010 §3)
ALTER ROLE aifina_runtime SET TimeZone = 'UTC';
ALTER ROLE aifina_runtime SET jit = 'off';
ALTER ROLE aifina_runtime SET transaction_timeout = '15s';
ALTER ROLE aifina_runtime SET statement_timeout = '5s';
ALTER ROLE aifina_runtime SET idle_in_transaction_session_timeout = '10s';
ALTER ROLE aifina_runtime SET lock_timeout = '2s';
ALTER ROLE aifina_runtime SET temp_file_limit = '256MB';
ALTER ROLE aifina_runtime SET search_path = public, axioma, ext;

ALTER ROLE aifina_worker SET TimeZone = 'UTC';
ALTER ROLE aifina_worker SET jit = 'off';
ALTER ROLE aifina_worker SET transaction_timeout = '120s';
ALTER ROLE aifina_worker SET statement_timeout = '30s';
ALTER ROLE aifina_worker SET idle_in_transaction_session_timeout = '15s';
ALTER ROLE aifina_worker SET lock_timeout = '2s';
ALTER ROLE aifina_worker SET temp_file_limit = '512MB';
ALTER ROLE aifina_worker SET search_path = public, axioma, ext;

-- Изолированные схемы расширений и системных функций
CREATE SCHEMA IF NOT EXISTS ext    AUTHORIZATION aifina_owner;
CREATE SCHEMA IF NOT EXISTS axioma AUTHORIZATION aifina_owner;
CREATE EXTENSION IF NOT EXISTS btree_gist WITH SCHEMA ext;
CREATE EXTENSION IF NOT EXISTS pg_trgm    WITH SCHEMA ext;

REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public, ext, axioma TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;
```

### 3.2 Атомарный 1-RTT пролог транзакции (8 GUC + разделяемый замок `org_id`), функции `InitPlan`, `IMMUTABLE`-даты и `assert_write_admission`

Каждая транзакция `Pool.runTx` (`postgres: ^3.5.19+`) открывается 1-RTT прологом с `is_local = true`. Для пишущих транзакций (`$9 = true`) в том же `SELECT` берётся **разделяемый рекомендательный замок организации** `pg_advisory_xact_lock_shared(hashtextextended('org:' || $2, 0))` (`OPUS-Z7-01`): обычные писатели организации не блокируют друг друга, но оркестратор `Online ModeMigration` при финальном cutover берёт эксклюзивный `pg_advisory_xact_lock`, гарантированно дожидаясь завершения всех начатых транзакций до снятия `pg_current_wal_insert_lsn()`.

Все GUC-аксессоры помечены `STABLE PARALLEL SAFE` (**без** небезопасного `LEAKPROOF`, недоступного под `NOSUPERUSER`) и оборачиваются в RLS-политиках в некоррелированные скалярные подзапросы `(SELECT axioma.current_org_id())` / `(SELECT axioma.visible_direction_ids())`, заставляя планировщик PostgreSQL 19 вычислять GUC ровно один раз на запрос через `InitPlan` (`OPUS-Z1-15`).

```sql
-- 1-RTT пролог транзакции внутри BEGIN ... COMMIT:
SET LOCAL statement_timeout = '15000ms';
SELECT
    set_config('axioma.tenant_id',             $1, true),
    set_config('axioma.org_id',                $2, true),
    set_config('axioma.actor_id',              $3, true),
    set_config('axioma.active_persona',        $4, true),
    set_config('axioma.visible_direction_ids', $5, true),
    set_config('axioma.read_sensitive',        $6, true),
    set_config('axioma.sandbox',               $7, true),
    set_config('axioma.placement_epoch',       $8, true),
    CASE WHEN $9::boolean THEN pg_advisory_xact_lock_shared(hashtextextended('org:' || $2, 0)) END;

CREATE OR REPLACE FUNCTION axioma.current_tenant_id() RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.tenant_id', true), '') COLLATE "C";
$$;
CREATE OR REPLACE FUNCTION axioma.current_org_id() RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.org_id', true), '') COLLATE "C";
$$;
CREATE OR REPLACE FUNCTION axioma.current_actor_id() RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.actor_id', true), '') COLLATE "C";
$$;
CREATE OR REPLACE FUNCTION axioma.current_active_persona() RETURNS TEXT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.active_persona', true), '') COLLATE "C";
$$;
CREATE OR REPLACE FUNCTION axioma.visible_direction_ids() RETURNS TEXT[] LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(
        ARRAY(
            SELECT btrim(tok) COLLATE "C"
            FROM unnest(string_to_array(COALESCE(current_setting('axioma.visible_direction_ids', true), ''), ',')) AS tok
            WHERE btrim(tok) <> ''
        ),
        ARRAY[]::TEXT[]
    );
$$;
CREATE OR REPLACE FUNCTION axioma.scope_all_directions() RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT ('*' COLLATE "C") = ANY(axioma.visible_direction_ids());
$$;
CREATE OR REPLACE FUNCTION axioma.direction_allowed(p_direction_id TEXT) RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE
        WHEN p_direction_id IS NULL THEN TRUE
        WHEN axioma.scope_all_directions() THEN TRUE
        ELSE (p_direction_id COLLATE "C") = ANY(axioma.visible_direction_ids())
    END;
$$;
CREATE OR REPLACE FUNCTION axioma.can_read_sensitive() RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(btrim(current_setting('axioma.read_sensitive', true)), ''), 'false') = 'true';
$$;
CREATE OR REPLACE FUNCTION axioma.is_sandbox() RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(btrim(current_setting('axioma.sandbox', true)), ''), 'false') = 'true';
$$;
CREATE OR REPLACE FUNCTION axioma.current_placement_epoch() RETURNS BIGINT LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE
        WHEN COALESCE(NULLIF(btrim(current_setting('axioma.placement_epoch', true)), ''), '0') ~ '^[0-9]{1,18}$'
            THEN COALESCE(NULLIF(btrim(current_setting('axioma.placement_epoch', true)), ''), '0')::BIGINT
        ELSE 0::BIGINT
    END;
$$;

-- Чистые IMMUTABLE STRICT функции валидации и парсинга ISO-дат (text::date в PG STABLE из-за DateStyle и запрещён в GiST!):
CREATE OR REPLACE FUNCTION axioma.is_valid_iso_date(p_val TEXT) RETURNS BOOLEAN
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT CASE
        WHEN p_val !~ '^[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])$' THEN FALSE
        ELSE (
            WITH parts AS (
                SELECT substring(p_val, 1, 4)::INTEGER AS y,
                       substring(p_val, 6, 2)::INTEGER AS m,
                       substring(p_val, 9, 2)::INTEGER AS d
            )
            SELECT CASE
                WHEN y < 1900 OR y > 2999 THEN FALSE
                WHEN m IN (4, 6, 9, 11) AND d > 30 THEN FALSE
                WHEN m = 2 AND d > CASE WHEN (y % 4 = 0 AND y % 100 <> 0) OR (y % 400 = 0) THEN 29 ELSE 28 END THEN FALSE
                ELSE TRUE
            END FROM parts
        )
    END;
$$;

CREATE OR REPLACE FUNCTION axioma.parse_iso_date(p_val TEXT) RETURNS DATE
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT make_date(
        substring(p_val, 1, 4)::INTEGER,
        substring(p_val, 6, 2)::INTEGER,
        substring(p_val, 9, 2)::INTEGER
    );
$$;

-- Алиасы совместимости с пакетами erp-sdk в схеме public:
CREATE OR REPLACE FUNCTION public.app_tenant_id()               RETURNS TEXT    LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_tenant_id(); $$;
CREATE OR REPLACE FUNCTION public.app_org_id()                  RETURNS TEXT    LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_org_id(); $$;
CREATE OR REPLACE FUNCTION public.app_actor_id()                RETURNS TEXT    LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_actor_id(); $$;
CREATE OR REPLACE FUNCTION public.app_active_persona()          RETURNS TEXT    LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_active_persona(); $$;
CREATE OR REPLACE FUNCTION public.app_direction_allowed(p TEXT) RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.direction_allowed(p); $$;
CREATE OR REPLACE FUNCTION public.app_can_read_sensitive()      RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.can_read_sensitive(); $$;
CREATE OR REPLACE FUNCTION public.app_is_sandbox()              RETURNS BOOLEAN LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.is_sandbox(); $$;
CREATE OR REPLACE FUNCTION public.app_placement_epoch()         RETURNS BIGINT  LANGUAGE sql STABLE PARALLEL SAFE AS $$ SELECT axioma.current_placement_epoch(); $$;

-- Единый допуск к записи в БД (Idea #6, OPUS-Z1-14, OPUS-Z7-03): проверяет песочницу, write_fence_state и placement_epoch
CREATE OR REPLACE FUNCTION axioma.assert_write_admission(p_org_id TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE
    v_state     TEXT;
    v_org_epoch BIGINT;
    v_guc_epoch BIGINT := axioma.current_placement_epoch();
BEGIN
    IF axioma.is_sandbox() THEN
        RAISE EXCEPTION 'ERR_SANDBOX_WRITE_FORBIDDEN: production write rejected in sandbox session' USING ERRCODE = '42501';
    END IF;
    SELECT write_fence_state, placement_epoch INTO v_state, v_org_epoch
    FROM public.core_organization WHERE id = p_org_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'ERR_ORG_NOT_FOUND_OR_TENANT_MISMATCH: org %', p_org_id USING ERRCODE = '42501';
    END IF;
    IF v_state <> 'ACTIVE' THEN
        RAISE EXCEPTION 'ERR_WRITE_FENCE_CLOSED: org % write_fence_state is %', p_org_id, v_state USING ERRCODE = '55000';
    END IF;
    IF v_guc_epoch > 0 AND v_guc_epoch <> v_org_epoch THEN
        RAISE EXCEPTION 'ERR_PLACEMENT_EPOCH_STALE: session epoch % <> org epoch %', v_guc_epoch, v_org_epoch USING ERRCODE = '55000';
    END IF;
END;
$$;
ALTER FUNCTION axioma.assert_write_admission(TEXT) OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.assert_write_admission(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION axioma.assert_write_admission(TEXT) TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker;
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

## 4. Канонический установщик парного PG 19 `ENABLE + FORCE RLS` (`axioma.install_paired_force_rls`, `Premortem К4`, `OPUS-Z1-02/03/14/15`)

### 4.1 Физика булевой формулы RLS и критическое правило `FOR ALL TO axioma_ledger_guard`

В PostgreSQL итоговый предикат доступа строки вычисляется по формуле:
`ROW_VISIBLE = (P_1 OR P_2 OR ... OR P_m) AND (R_1 AND R_2 AND ... AND R_k)`.

1. **Защита от `Premortem К4` и межтенантного `OR`:** на каждую тенантную таблицу для `axioma_app` атомарно ставятся `axg_tenant AS RESTRICTIVE FOR ALL` и 4 командные политики `axg_scope_{select,insert,update,delete} AS PERMISSIVE`.
2. **Вертикальная симметрия `v_sens_predicate` на запись (`OPUS-Z1-02`):** предикат чувствительности `(NOT %I OR (SELECT axioma.can_read_sensitive()))` включается не только в `SELECT`, но и в `INSERT WITH CHECK`, `UPDATE USING` и `UPDATE WITH CHECK`. Актор с `read_sensitive = false` физически не может вставить скрытую от самого себя ногу проводки или снять флаг чувствительности обновлением.
3. **Индексный `InitPlan` для направлений ЦФО (`OPUS-Z1-15`):** вместо построчного вызова `direction_allowed(col)` генерируется предикат `(%I IS NULL OR (SELECT axioma.scope_all_directions()) OR %I = ANY ((SELECT axioma.visible_direction_ids())::TEXT[]))` с явным приведением `::TEXT[]`.
4. **Барьер песочницы `p_allow_in_sandbox` (8-й параметр, `OPUS-Z1-14`):** по умолчанию `p_allow_in_sandbox = FALSE` внедряет `NOT (SELECT axioma.is_sandbox())` во все пишущие политики боевых таблиц; `TRUE` передаётся только для `cst_record` (где действует собственная колонка `is_sandbox`).
5. **Почему `PERMISSIVE FOR ALL TO axioma_ledger_guard` строго обязателен в PostgreSQL (`OPUS-Z1-03`, `OPUS-Z1-08`):** когда триггер `SECURITY DEFINER` под ролью `axioma_ledger_guard` выполняет **`SELECT ... FOR SHARE`** (на `fin_period_lock` и `tax_period_lock`) или **`INSERT ... ON CONFLICT DO UPDATE`** (на `fin_storno_ceiling`), ядро PostgreSQL проверяет политики RLS **одновременно для `SELECT` и для `UPDATE`**! Если бы политика `axg_guard_scope` была объявлена `FOR SELECT` (а не `FOR ALL`), то для операции `UPDATE` у роли `axioma_ledger_guard` оказалось бы **`0` `PERMISSIVE`-политик**, и `SELECT lock_status ... FOR SHARE` молча возвращал бы **`0` строк (`v_lock_status = NULL`)**, открывая запись в закрытый период (**fail-open**)! Поэтому обе политики гаранта (`axg_guard_tenant` и `axg_guard_scope`) объявляются строго **`FOR ALL TO axioma_ledger_guard`**, а на не-WORM таблицы роли `axioma_ledger_guard` выдаётся `GRANT SELECT, INSERT, UPDATE`.

### 4.2 Эталонная процедура `axioma.install_paired_force_rls` (8 параметров, из `0001.sql`)

```sql
CREATE OR REPLACE PROCEDURE axioma.install_paired_force_rls(
    p_schema_name       TEXT,
    p_table_name        TEXT,
    p_org_column        TEXT    DEFAULT 'org_id',
    p_direction_column  TEXT    DEFAULT NULL,
    p_sensitive_column  TEXT    DEFAULT NULL,
    p_worm_append_only  BOOLEAN DEFAULT FALSE,
    p_allow_delete      BOOLEAN DEFAULT FALSE,
    p_allow_in_sandbox  BOOLEAN DEFAULT FALSE
)
LANGUAGE plpgsql
AS $$
DECLARE
    v_fqn               TEXT := format('%I.%I', p_schema_name, p_table_name);
    v_org_col           TEXT := format('%I', p_org_column);
    v_dir_predicate     TEXT := 'TRUE';
    v_sens_predicate    TEXT := 'TRUE';
    v_sandbox_write_ok  TEXT := 'NOT (SELECT axioma.is_sandbox())';
    v_select_using      TEXT;
    v_insert_check      TEXT;
    v_update_using      TEXT;
    v_update_check      TEXT;
    v_delete_using      TEXT;
BEGIN
    IF p_direction_column IS NOT NULL THEN
        v_dir_predicate := format(
            '(%I IS NULL OR (SELECT axioma.scope_all_directions()) OR %I = ANY ((SELECT axioma.visible_direction_ids())::TEXT[]))',
            p_direction_column, p_direction_column
        );
    END IF;

    IF p_sensitive_column IS NOT NULL THEN
        v_sens_predicate := format('(NOT %I OR (SELECT axioma.can_read_sensitive()))', p_sensitive_column);
    END IF;

    IF p_allow_in_sandbox THEN
        v_sandbox_write_ok := 'TRUE';
    END IF;

    EXECUTE format('ALTER TABLE %s OWNER TO aifina_owner', v_fqn);
    EXECUTE format('REVOKE ALL ON TABLE %s FROM PUBLIC, axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker', v_fqn);

    IF p_worm_append_only THEN
        EXECUTE format('GRANT SELECT, INSERT ON TABLE %s TO axioma_app', v_fqn);
        EXECUTE format('GRANT SELECT ON TABLE %s TO axioma_ledger_guard', v_fqn);
    ELSE
        EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE %s TO axioma_app', v_fqn);
        EXECUTE format('GRANT SELECT, INSERT, UPDATE ON TABLE %s TO axioma_ledger_guard', v_fqn);
    END IF;

    EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', v_fqn);
    EXECUTE format('ALTER TABLE %s FORCE ROW LEVEL SECURITY', v_fqn);

    EXECUTE format('DROP POLICY IF EXISTS bootstrap_scope_all ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS tenant_scope        ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_tenant          ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_select    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_insert    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_update    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_scope_delete    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_guard_tenant    ON %s', v_fqn);
    EXECUTE format('DROP POLICY IF EXISTS axg_guard_scope     ON %s', v_fqn);

    -- 1. Прикладной контур видимости (`axioma_app`)
    EXECUTE format(
        'CREATE POLICY axg_tenant ON %s AS RESTRICTIVE FOR ALL TO axioma_app '
        'USING (%s = (SELECT axioma.current_org_id())) '
        'WITH CHECK (%s = (SELECT axioma.current_org_id()))',
        v_fqn, v_org_col, v_org_col
    );

    v_select_using := format(
        '(SELECT axioma.current_actor_id()) IS NOT NULL AND %s AND %s',
        v_dir_predicate, v_sens_predicate
    );
    v_insert_check := format(
        '(SELECT axioma.current_actor_id()) IS NOT NULL '
        'AND COALESCE((SELECT axioma.current_active_persona()), '''') <> ''external_auditor'' '
        'AND %s AND %s AND %s',
        v_sandbox_write_ok, v_dir_predicate, v_sens_predicate
    );

    IF p_worm_append_only THEN
        v_update_using := 'FALSE';
        v_update_check := 'FALSE';
        v_delete_using := 'FALSE';
    ELSE
        v_update_using := format(
            '(SELECT axioma.current_actor_id()) IS NOT NULL '
            'AND COALESCE((SELECT axioma.current_active_persona()), '''') <> ''external_auditor'' '
            'AND %s AND %s AND %s',
            v_sandbox_write_ok, v_dir_predicate, v_sens_predicate
        );
        v_update_check := format(
            '%s = (SELECT axioma.current_org_id()) AND %s AND %s AND %s',
            v_org_col, v_sandbox_write_ok, v_dir_predicate, v_sens_predicate
        );
        v_delete_using := CASE WHEN p_allow_delete THEN v_update_using ELSE 'FALSE' END;
    END IF;

    EXECUTE format('CREATE POLICY axg_scope_select ON %s AS PERMISSIVE FOR SELECT TO axioma_app USING (%s)', v_fqn, v_select_using);
    EXECUTE format('CREATE POLICY axg_scope_insert ON %s AS PERMISSIVE FOR INSERT TO axioma_app WITH CHECK (%s)', v_fqn, v_insert_check);
    EXECUTE format('CREATE POLICY axg_scope_update ON %s AS PERMISSIVE FOR UPDATE TO axioma_app USING (%s) WITH CHECK (%s)', v_fqn, v_update_using, v_update_check);
    EXECUTE format('CREATE POLICY axg_scope_delete ON %s AS PERMISSIVE FOR DELETE TO axioma_app USING (%s)', v_fqn, v_delete_using);

    -- 2. Инвариантный контур гаранта (`axioma_ledger_guard`): FOR ALL обязателен для SELECT ... FOR SHARE!
    EXECUTE format(
        'CREATE POLICY axg_guard_tenant ON %s AS RESTRICTIVE FOR ALL TO axioma_ledger_guard '
        'USING (%s = (SELECT axioma.current_org_id())) '
        'WITH CHECK (%s = (SELECT axioma.current_org_id()))',
        v_fqn, v_org_col, v_org_col
    );
    EXECUTE format(
        'CREATE POLICY axg_guard_scope ON %s AS PERMISSIVE FOR ALL TO axioma_ledger_guard '
        'USING ((SELECT axioma.current_org_id()) IS NOT NULL) '
        'WITH CHECK (%s = (SELECT axioma.current_org_id()))',
        v_fqn, v_org_col
    );
END;
$$;
```

---

## 5. Канонические закалённые SQL-триггеры инвариантов (PostgreSQL 19 ↔ SQLite 3 `STRICT`)

### 5.0 Многомерный замок периода (`fin_period_lock` + `tax_period_lock`, Idea #4, `OPUS-Z1-08`, `OPUS-Z2-02`, `OPUS-Z3-07`)

Каждая вставка в `fin_journal_entry` под `axioma_ledger_guard` (`SECURITY DEFINER SET search_path = pg_catalog`) проверяет `assert_write_admission(NEW.org_id)`, атомарно инициализирует открытый слот `fin_period_lock` (`ON CONFLICT DO NOTHING` против гонки lock-nothing на первой проводке месяца) и берёт **`FOR SHARE`** на `fin_period_lock` и (для основного листа НДС) на `tax_period_lock`.

```sql
CREATE OR REPLACE FUNCTION axioma.fn_enforce_entry_period_lock()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE
    v_lock_status TEXT;
    v_vat_status  TEXT;
BEGIN
    PERFORM axioma.assert_write_admission(NEW.org_id);

    INSERT INTO public.fin_period_lock (org_id, book_code, period_id, lock_status, lock_epoch, updated_by, updated_at)
    VALUES (NEW.org_id, NEW.book_code, NEW.posting_period, 'OPEN', 1, NEW.posted_by, NEW.created_at)
    ON CONFLICT (org_id, book_code, period_id) DO NOTHING;

    SELECT lock_status INTO v_lock_status
    FROM public.fin_period_lock
    WHERE org_id = NEW.org_id AND book_code = NEW.book_code AND period_id = NEW.posting_period
    FOR SHARE;

    IF v_lock_status IN ('HARD_CLOSED', 'BFO_APPROVED_SEALED') THEN
        RAISE EXCEPTION 'ERR_PERIOD_CLOSED: book % period % is %', NEW.book_code, NEW.posting_period, v_lock_status
            USING ERRCODE = '55000';
    END IF;

    IF v_lock_status = 'SOFT_CLOSED'
       AND NEW.entry_kind NOT IN ('month_close', 'year_reformation')
       AND NEW.close_run_id IS NULL THEN
        RAISE EXCEPTION 'ERR_PERIOD_SOFT_CLOSED: regular posting into SOFT_CLOSED period % (%) requires close_run_id',
            NEW.posting_period, NEW.book_code USING ERRCODE = '55000';
    END IF;

    IF NEW.vat_period IS NOT NULL AND COALESCE(NEW.vat_sheet_kind, 'main') = 'main' THEN
        SELECT lock_status INTO v_vat_status
        FROM public.tax_period_lock
        WHERE org_id = NEW.org_id AND tax_regime = 'VAT' AND period_id = NEW.vat_period
        FOR SHARE;

        IF v_vat_status IN ('DECLARATION_FILED', 'CAMERAL_CLOSED_SEALED') THEN
            RAISE EXCEPTION 'ERR_TAX_PERIOD_MAIN_SHEET_LOCKED: VAT period % is %; post via additional_sheet',
                NEW.vat_period, v_vat_status USING ERRCODE = '55000';
        END IF;
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_entry_period_lock() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_enforce_entry_period_lock() FROM PUBLIC;
```

---

### 5.1 Двойной баланс `I1a + I1b` (`000.OB`), симметрия `is_sensitive_entry`, полнота `full`-сторно и пары `fin_journal_corr_pair` (`0002.sql` ↔ `0004.sql`)

#### PostgreSQL 19 (`axioma_ledger_guard`, `DEFERRABLE INITIALLY DEFERRED` на `fin_entry_seal`)

```sql
CREATE OR REPLACE FUNCTION axioma.fn_enforce_journal_entry_dual_balance()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_org_id            TEXT := COALESCE(NEW.org_id, OLD.org_id);
    v_entry_id          TEXT := NEW.entry_id;
    v_entry             RECORD;
    v_line_count        BIGINT;
    v_book_mismatch     BIGINT;
    v_synthetic_count   BIGINT;
    v_sens_true_count   BIGINT;
    v_sens_false_count  BIGINT;
    v_bal_dr            NUMERIC;
    v_bal_cr            NUMERIC;
    v_off_dr            NUMERIC;
    v_off_cr            NUMERIC;
BEGIN
    SELECT id, book_code, entry_kind, storno_scope, reversal_of_id
    INTO v_entry
    FROM public.fin_journal_entry
    WHERE org_id = v_org_id AND id = v_entry_id;

    SELECT
        COUNT(*),
        COUNT(*) FILTER (WHERE l.book_code <> v_entry.book_code),
        COUNT(*) FILTER (WHERE NOT av.is_postable),
        COUNT(*) FILTER (WHERE l.is_sensitive_entry),
        COUNT(*) FILTER (WHERE NOT l.is_sensitive_entry),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'balance'     AND l.side = 'debit'),  0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'balance'     AND l.side = 'credit'), 0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'off_balance' AND l.side = 'debit'),  0),
        COALESCE(SUM(l.base_amount_minor) FILTER (WHERE av.account_class = 'off_balance' AND l.side = 'credit'), 0)
    INTO
        v_line_count, v_book_mismatch, v_synthetic_count,
        v_sens_true_count, v_sens_false_count,
        v_bal_dr, v_bal_cr, v_off_dr, v_off_cr
    FROM public.fin_journal_line l
    JOIN public.fin_account_version av
      ON av.org_id = l.org_id AND av.id = l.account_version_id
    WHERE l.org_id = v_org_id
      AND l.entry_id = v_entry_id;

    IF v_line_count < 2 THEN
        RAISE EXCEPTION 'ERR_LEDGER_MIN_LINES: entry % has % lines (minimum 2 required)', v_entry_id, v_line_count
            USING ERRCODE = '23514';
    END IF;

    IF v_book_mismatch > 0 THEN
        RAISE EXCEPTION 'ERR_LEDGER_BOOK_MISMATCH: entry % contains lines from another book_code', v_entry_id
            USING ERRCODE = '23514';
    END IF;

    IF v_synthetic_count > 0 THEN
        RAISE EXCEPTION 'SYNTHETIC_ACCOUNT_POSTING: entry % posts to non-postable group account (60/62/76/90/91/99)', v_entry_id
            USING ERRCODE = '23514';
    END IF;

    -- Whole-entry sensitivity symmetry (blocks subtraction attacks on account 70 payroll)
    IF v_sens_true_count > 0 AND v_sens_false_count > 0 THEN
        RAISE EXCEPTION 'ERR_SENSITIVE_ASYMMETRY: entry % mixes sensitive and non-sensitive legs', v_entry_id
            USING ERRCODE = '23514';
    END IF;

    -- Invariant I1a: Closed double-entry balance for balance-sheet accounts (01..99, 000.BAL, 000.UNM)
    IF v_bal_dr <> v_bal_cr THEN
        RAISE EXCEPTION 'ERR_I1A_BALANCE_MISMATCH: entry % balance Dr=% <> Cr=%', v_entry_id, v_bal_dr, v_bal_cr
            USING ERRCODE = '23514';
    END IF;

    -- Invariant I1b: Closed double-entry balance for off-balance accounts (001..012 via bridge 000.OB)
    IF v_off_dr <> v_off_cr THEN
        RAISE EXCEPTION 'ERR_I1B_OFFBALANCE_MISMATCH: entry % off_balance Dr=% <> Cr=% (use 000.OB bridge)', v_entry_id, v_off_dr, v_off_cr
            USING ERRCODE = '23514';
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.fin_journal_entry h
            JOIN public.fin_journal_line o ON o.org_id = h.org_id AND o.entry_id = h.reversal_of_id
            WHERE h.org_id = v_org_id AND h.id = v_entry_id
              AND h.entry_kind = 'storno' AND h.storno_scope = 'full'
              AND NOT EXISTS (
                  SELECT 1 FROM public.fin_journal_line l
                  WHERE l.org_id = o.org_id AND l.entry_id = h.id AND l.storno_of_line_id = o.id
                    AND ABS(l.amount_minor) = ABS(o.amount_minor)
                    AND ABS(l.base_amount_minor) = ABS(o.base_amount_minor)
                    AND ABS(l.nu_amount_minor) = ABS(o.nu_amount_minor)
                    AND ABS(l.qty_micro) = ABS(o.qty_micro)
              )
    ) THEN
        RAISE EXCEPTION 'ERR_FULL_STORNO_INCOMPLETE' USING ERRCODE = '23514';
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.fin_journal_line l
            WHERE l.org_id = v_org_id AND l.entry_id = v_entry_id
              AND l.base_amount_minor <> COALESCE((
                  SELECT SUM(p.base_amount_minor) FROM public.fin_journal_corr_pair p
                  WHERE p.org_id = l.org_id AND p.entry_id = l.entry_id
                    AND ((l.side = 'debit' AND p.debit_line_no = l.line_no)
                      OR (l.side = 'credit' AND p.credit_line_no = l.line_no))
              ), 0)
    ) THEN
        RAISE EXCEPTION 'ERR_CORR_PAIR_SUM_MISMATCH' USING ERRCODE = '23514';
    END IF;

    IF EXISTS (
        SELECT 1 FROM public.fin_journal_corr_pair p
            JOIN public.fin_journal_line d ON d.org_id = p.org_id AND d.entry_id = p.entry_id AND d.line_no = p.debit_line_no
            JOIN public.fin_journal_line c ON c.org_id = p.org_id AND c.entry_id = p.entry_id AND c.line_no = p.credit_line_no
            JOIN public.fin_account_version dv ON dv.org_id = d.org_id AND dv.id = d.account_version_id
            JOIN public.fin_account_version cv ON cv.org_id = c.org_id AND cv.id = c.account_version_id
            WHERE p.org_id = v_org_id AND p.entry_id = v_entry_id
              AND (d.side <> 'debit' OR c.side <> 'credit' OR dv.account_class <> cv.account_class
                OR p.debit_account_ver_id <> d.account_version_id OR p.credit_account_ver_id <> c.account_version_id
                OR p.is_sensitive_entry <> d.is_sensitive_entry OR p.is_sensitive_entry <> c.is_sensitive_entry
                OR (p.base_amount_minor < 0) <> d.is_red_storno OR (p.base_amount_minor < 0) <> c.is_red_storno)
    ) THEN
        RAISE EXCEPTION 'ERR_CORR_PAIR_ENDPOINT' USING ERRCODE = '23514';
    END IF;

    RETURN NULL;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_journal_entry_dual_balance() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_enforce_journal_entry_dual_balance() FROM PUBLIC;
```

В SQLite 3 `STRICT` (`0004.sql` §5.1–§5.2) идентичный набор проверок (`ERR_LEDGER_MIN_LINES`, `ERR_LEDGER_BOOK_MISMATCH`, `SYNTHETIC_ACCOUNT_POSTING`, `ERR_SENSITIVE_ASYMMETRY`, `ERR_I1A_BALANCE_MISMATCH`, `ERR_I1B_OFFBALANCE_MISMATCH`, `ERR_FULL_STORNO_INCOMPLETE`, `ERR_CORR_PAIR_SUM_MISMATCH`) исполняется триггером `BEFORE INSERT ON fin_entry_seal` в паре с запретом дозаписи строк и пар корреспонденции после печати (`trg_sqlite_fin_line_no_post_after_seal`, `trg_sqlite_fin_corr_pair_no_post_after_seal`).

---

### 5.2 Немедленный O(1) потолок Красного и Чёрного сторно `I3` на `fin_storno_ceiling` (`OPUS-Z1-04..07, 17, 18`)

Вместо нестабильного под `REPEATABLE READ` рекомендательного замка и `O(N)` пересчёта `SUM(ABS(...))` по истории оба диалекта используют строковый счётчик **`fin_storno_ceiling`** (`REVOKE INSERT, UPDATE, DELETE FROM axioma_app` — мутируется исключительно `axioma_ledger_guard` через `ON CONFLICT (org_id, orig_line_id) DO UPDATE`, корректно сериализуясь через `EvalPlanQual` в `READ COMMITTED` и `40001` в `REPEATABLE READ`):

```sql
CREATE OR REPLACE FUNCTION axioma.fn_enforce_red_storno_ceiling_i3()
RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog
AS $$
DECLARE
    v_entry     RECORD;
    v_av        RECORD;
    v_orig      RECORD;
    v_cum_amt   BIGINT;
    v_cum_base  BIGINT;
    v_cum_nu    BIGINT;
    v_cum_qty   BIGINT;
BEGIN
    SELECT id, entry_kind, storno_mode, reversal_of_id, occurred_on
    INTO v_entry
    FROM public.fin_journal_entry
    WHERE org_id = NEW.org_id AND id = NEW.entry_id;

    SELECT id, valid_from, valid_to
    INTO v_av
    FROM public.fin_account_version
    WHERE org_id = NEW.org_id AND id = NEW.account_version_id;

    IF v_entry.entry_kind = 'storno' AND NEW.is_red_storno <> (v_entry.storno_mode = 'red_negative') THEN
        RAISE EXCEPTION 'I3_STORNO_MODE_MISMATCH' USING ERRCODE = '23514';
    END IF;
    IF EXISTS (
        SELECT 1 FROM public.fin_account_version v
        JOIN public.fin_account a ON a.org_id = v.org_id AND a.id = v.account_id
        WHERE v.org_id = NEW.org_id AND v.id = NEW.account_version_id
          AND a.book_scope NOT IN ('SHARED', NEW.book_code)
    ) THEN
        RAISE EXCEPTION 'ERR_ACCOUNT_BOOK_SCOPE' USING ERRCODE = '23514';
    END IF;
    IF NEW.nu_amount_minor <> 0 AND (NEW.book_code <> 'RSBU' OR EXISTS (
        SELECT 1 FROM public.fin_account_version v
        WHERE v.org_id = NEW.org_id AND v.id = NEW.account_version_id AND NOT v.is_tax_tracked_nu
    )) THEN
        RAISE EXCEPTION 'ERR_NU_NOT_TRACKED_ON_ACCOUNT' USING ERRCODE = '23514';
    END IF;

    -- Regular lines must post into an account version active at `entry.occurred_on` (OPUS-Z1-18);
    -- storno lines are permitted to reverse an archived historical version (ADR-020).
    IF NEW.storno_of_line_id IS NULL THEN
        IF v_entry.entry_kind = 'storno' THEN
            RAISE EXCEPTION 'I3_STORNO_LINE_MISSING_TARGET: line % in storno entry % must set storno_of_line_id',
                NEW.id, NEW.entry_id
                USING ERRCODE = '23514';
        END IF;

        IF v_entry.occurred_on < v_av.valid_from
           OR (v_av.valid_to IS NOT NULL AND v_entry.occurred_on >= v_av.valid_to) THEN
            RAISE EXCEPTION 'ERR_ACCOUNT_VERSION_OUT_OF_RANGE: occurred_on % outside [% , %) for account_version %',
                v_entry.occurred_on, v_av.valid_from, COALESCE(v_av.valid_to, 'infinity'), NEW.account_version_id
                USING ERRCODE = '23514';
        END IF;

        RETURN NEW;
    END IF;

    SELECT id, entry_id, book_code, side, account_version_id, currency,
           party_id, contract_id, direction_id, article_id, dimension_set_id,
           is_sensitive_entry, is_red_storno, storno_of_line_id, open_item_id, pbu18_origin, tax_diff_code,
           amount_minor, base_amount_minor, nu_amount_minor, qty_micro
    INTO v_orig
    FROM public.fin_journal_line
    WHERE org_id = NEW.org_id AND id = NEW.storno_of_line_id;

    IF NOT FOUND OR v_orig.is_red_storno OR v_orig.storno_of_line_id IS NOT NULL OR v_orig.entry_id = NEW.entry_id
       OR NOT EXISTS (SELECT 1 FROM public.fin_entry_seal WHERE org_id = NEW.org_id AND entry_id = v_orig.entry_id) THEN
        RAISE EXCEPTION 'I3_INVALID_STORNO_TARGET: line % cannot reference missing or red-storno line %',
            NEW.id, NEW.storno_of_line_id
            USING ERRCODE = '23514';
    END IF;

    IF v_entry.entry_kind = 'storno' AND v_orig.entry_id <> v_entry.reversal_of_id THEN
        RAISE EXCEPTION 'I3_STORNO_HEADER_LINE_MISMATCH: storno line % targets entry % <> header reversal_of_id %',
            NEW.id, v_orig.entry_id, v_entry.reversal_of_id
            USING ERRCODE = '23514';
    END IF;

    IF NEW.book_code <> v_orig.book_code THEN
        RAISE EXCEPTION 'I3_STORNO_BOOK_MISMATCH: storno line % book % <> original book %',
            NEW.id, NEW.book_code, v_orig.book_code
            USING ERRCODE = '23514';
    END IF;

    -- Analytic, currency & sensitivity identity (OPUS-Z1-05: blocks subkonto / direction / FLS laundering)
    IF NEW.currency <> v_orig.currency
       OR NEW.is_sensitive_entry <> v_orig.is_sensitive_entry
       OR NEW.party_id IS DISTINCT FROM v_orig.party_id
       OR NEW.contract_id IS DISTINCT FROM v_orig.contract_id
       OR NEW.direction_id IS DISTINCT FROM v_orig.direction_id
       OR NEW.article_id IS DISTINCT FROM v_orig.article_id
       OR NEW.open_item_id IS DISTINCT FROM v_orig.open_item_id
       OR NEW.pbu18_origin IS DISTINCT FROM v_orig.pbu18_origin
       OR NEW.tax_diff_code IS DISTINCT FROM v_orig.tax_diff_code
       OR NEW.dimension_set_id IS DISTINCT FROM v_orig.dimension_set_id THEN
        RAISE EXCEPTION 'I3_STORNO_ANALYTIC_MUTATION: storno line % must preserve currency, sensitivity and subkonto analytics of %',
            NEW.id, v_orig.id
            USING ERRCODE = '23514';
    END IF;

    IF NEW.is_red_storno THEN
        IF NEW.side <> v_orig.side OR NEW.account_version_id <> v_orig.account_version_id THEN
            RAISE EXCEPTION 'I3_RED_STORNO_SIDE_MUTATION: red storno % must preserve original side (%) and account (%)',
                NEW.id, v_orig.side, v_orig.account_version_id
                USING ERRCODE = '23514';
        END IF;
    ELSE
        -- Black `counter_entry` storno must post positive reversal on the opposite side of the SAME account (OPUS-Z1-06)
        IF v_entry.entry_kind <> 'storno'
           OR v_entry.storno_mode <> 'counter_entry'
           OR NEW.side = v_orig.side
           OR NEW.account_version_id <> v_orig.account_version_id THEN
            RAISE EXCEPTION 'I3_COUNTER_ENTRY_SIDE_VIOLATION: counter_entry storno % must use opposite side on original account %',
                NEW.id, v_orig.account_version_id
                USING ERRCODE = '23514';
        END IF;
    END IF;

    -- Row-locked O(1) ceiling increment (OPUS-Z1-07/17: zero hash-lock collisions, zero O(K) rescan)
    INSERT INTO public.fin_storno_ceiling (
        org_id, orig_line_id, book_code,
        cum_amount_minor, cum_base_minor, cum_nu_minor, cum_qty_micro, updated_at
    ) VALUES (
        NEW.org_id, v_orig.id, NEW.book_code,
        ABS(NEW.amount_minor), ABS(NEW.base_amount_minor), ABS(NEW.nu_amount_minor), ABS(NEW.qty_micro), NEW.created_at
    )
    ON CONFLICT (org_id, orig_line_id) DO UPDATE SET
        cum_amount_minor = public.fin_storno_ceiling.cum_amount_minor + EXCLUDED.cum_amount_minor,
        cum_base_minor   = public.fin_storno_ceiling.cum_base_minor   + EXCLUDED.cum_base_minor,
        cum_nu_minor     = public.fin_storno_ceiling.cum_nu_minor     + EXCLUDED.cum_nu_minor,
        cum_qty_micro    = public.fin_storno_ceiling.cum_qty_micro    + EXCLUDED.cum_qty_micro,
        updated_at       = EXCLUDED.updated_at
    RETURNING cum_amount_minor, cum_base_minor, cum_nu_minor, cum_qty_micro
    INTO v_cum_amt, v_cum_base, v_cum_nu, v_cum_qty;

    IF v_cum_base > ABS(v_orig.base_amount_minor)
       OR v_cum_amt > ABS(v_orig.amount_minor)
       OR v_cum_nu > ABS(v_orig.nu_amount_minor)
       OR v_cum_qty > ABS(v_orig.qty_micro)
    THEN
        RAISE EXCEPTION 'I3_STORNO_OVERFLOW: cumulative storno (base=%, amt=%, nu=%, qty=%) exceeds original line %',
            v_cum_base, v_cum_amt, v_cum_nu, v_cum_qty, v_orig.id
            USING ERRCODE = '23514';
    END IF;

    RETURN NEW;
END;
$$;
ALTER FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() OWNER TO axioma_ledger_guard;
REVOKE ALL ON FUNCTION axioma.fn_enforce_red_storno_ceiling_i3() FROM PUBLIC;

CREATE TRIGGER trg_fin_journal_line_storno_i3
    AFTER INSERT ON public.fin_journal_line
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_enforce_red_storno_ceiling_i3();
```

---

### 5.3 Защита неизменяемости `WORM Append-Only` (`BEFORE UPDATE OR DELETE` + `BEFORE TRUNCATE`, `OPUS-Z1-01`)

На каждой WORM-таблице (`fin_journal_entry`, `fin_journal_line`, `fin_journal_corr_pair`, `fin_entry_seal`, `fin_dimension_set`, `fin_dimension_set_entry`, `fin_settlement_batch`, `fin_settlement_leg`, `sys_audit_record`, `authz_read_audit`, `agt_events`, `pii_vault_destruction_act`) в PostgreSQL 19 устанавливается пара уникально именованных триггеров `BEFORE UPDATE OR DELETE FOR EACH ROW` и **`BEFORE TRUNCATE FOR EACH STATEMENT`**, а в SQLite `STRICT` — пара `BEFORE UPDATE` и `BEFORE DELETE`:

```sql
CREATE OR REPLACE FUNCTION axioma.fn_worm_append_only_guard()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'ERR_WORM_IMMUTABLE: % on append-only table %.% is strictly prohibited (402-FZ / INV-FIN-01)',
        TG_OP, TG_TABLE_SCHEMA, TG_TABLE_NAME USING ERRCODE = '55000';
END;
$$;
ALTER FUNCTION axioma.fn_worm_append_only_guard() OWNER TO aifina_owner;

CREATE TRIGGER trg_worm_fin_journal_entry
    BEFORE UPDATE OR DELETE ON public.fin_journal_entry
    FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();

CREATE TRIGGER trg_worm_fin_journal_entry_trunc
    BEFORE TRUNCATE ON public.fin_journal_entry
    FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
```

---

### 5.4 Без-сентинельная битемпоральная целостность `[valid_from, valid_to)` (`superseded_at` + `superseded_by_id`, `0003.sql` ↔ `0004.sql`)

Все темпоральные таблицы (`TemporalColumns`) несут согласованную пару **`superseded_by_id TEXT`** (для совместимости с `erp-sdk`) и **`superseded_at BIGINT`** (точная метка вытеснения для реконструкции состояния знаний `knowledge_at`, `OPUS-Z1-10`) с инвариантом `CHECK ((superseded_by_id IS NULL) = (superseded_at IS NULL))` и **составным тенантным отложенным ключом** `FOREIGN KEY (org_id, superseded_by_id) REFERENCES <table> (org_id, id) DEFERRABLE INITIALLY DEFERRED` (`OPUS-Z3-18`).

Порядок `TemporalRepository.supersede()` без дедлока:
1. `UPDATE <table> SET superseded_by_id = :v2_id, superseded_at = :now_ms WHERE org_id = :org_id AND id = :v1_id AND superseded_by_id IS NULL` (`V1` немедленно покидает частичный индекс `WHERE superseded_by_id IS NULL`, отложенный FK ждёт `COMMIT`).
2. `INSERT INTO <table> (..., superseded_at, superseded_by_id) VALUES (..., NULL, NULL)` (при расщеплении интервала вставляются `V1_head` и `V2_tail`, а `V1.superseded_by_id` указывает на ведущий узел `V2_tail`).
3. `COMMIT`.

#### PostgreSQL 19 (Без-сентинельный `daterange` / `int8range` через `axioma.parse_iso_date` + `to_jsonb` supersede guard)

```sql
-- Передача NULL верхним пределом daterange создаёт нативный открытый луч [valid_from,) без сентинела '9999-12-31':
ALTER TABLE public.fin_account_version
    ADD CONSTRAINT excl_fin_account_version_active_slice
    EXCLUDE USING gist (
        org_id WITH =,
        account_id WITH =,
        daterange(axioma.parse_iso_date(valid_from), axioma.parse_iso_date(valid_to), '[)') WITH &&
    )
    WHERE (superseded_by_id IS NULL);

CREATE OR REPLACE FUNCTION axioma.fn_enforce_temporal_supersede_only()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    v_old_stripped JSONB := (to_jsonb(OLD) - 'superseded_by_id') - 'superseded_at';
    v_new_stripped JSONB := (to_jsonb(NEW) - 'superseded_by_id') - 'superseded_at';
BEGIN
    IF OLD.superseded_by_id IS NOT NULL
       OR NEW.superseded_by_id IS NULL
       OR NEW.superseded_at IS NULL
       OR v_old_stripped <> v_new_stripped THEN
        RAISE EXCEPTION 'ERR_TEMPORAL_UPDATE_FORBIDDEN: only superseded_by_id + superseded_at (NULL -> value) may change on %.%',
            TG_TABLE_SCHEMA, TG_TABLE_NAME USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$;
```

#### SQLite 3 `STRICT` (Без-сентинельная проверка `IS NULL OR <` + полноколонный `IS NOT` из `_TemporalDialect`, `OPUS-Z1-11/12`)

```sql
CREATE TRIGGER trg_sqlite_fin_account_version_no_overlap
BEFORE INSERT ON fin_account_version
FOR EACH ROW
WHEN NEW.superseded_by_id IS NULL
BEGIN
    SELECT CASE
        WHEN EXISTS (
            SELECT 1 FROM fin_account_version existing
            WHERE existing.org_id = NEW.org_id
              AND existing.account_id = NEW.account_id
              AND existing.superseded_by_id IS NULL
              AND (existing.valid_to IS NULL OR NEW.valid_from < existing.valid_to)
              AND (NEW.valid_to IS NULL OR existing.valid_from < NEW.valid_to)
        )
        THEN RAISE(ABORT, 'ERR_TEMPORAL_OVERLAP: 23P01')
    END;
END;

CREATE TRIGGER trg_sqlite_fin_account_version_supersede_only
BEFORE UPDATE ON fin_account_version
FOR EACH ROW
WHEN OLD.superseded_by_id IS NOT NULL
  OR NEW.superseded_by_id IS NULL
  OR NEW.superseded_at IS NULL
  OR NEW.id IS NOT OLD.id
  OR NEW.org_id IS NOT OLD.org_id
  OR NEW.account_id IS NOT OLD.account_id
  OR NEW.code IS NOT OLD.code
  OR NEW.name_i18n IS NOT OLD.name_i18n
  OR NEW.parent_path IS NOT OLD.parent_path
  OR NEW.account_class IS NOT OLD.account_class
  OR NEW.account_kind IS NOT OLD.account_kind
  OR NEW.is_postable IS NOT OLD.is_postable
  OR NEW.disallow_negative_balance IS NOT OLD.disallow_negative_balance
  OR NEW.is_tax_tracked_nu IS NOT OLD.is_tax_tracked_nu
  OR NEW.fx_reval_mode IS NOT OLD.fx_reval_mode
  OR NEW.pbu18_category IS NOT OLD.pbu18_category
  OR NEW.subkonto_schema IS NOT OLD.subkonto_schema
  OR NEW.valid_from IS NOT OLD.valid_from
  OR NEW.valid_to IS NOT OLD.valid_to
  OR NEW.recorded_at IS NOT OLD.recorded_at
  OR NEW.created_at IS NOT OLD.created_at
BEGIN
    SELECT RAISE(ABORT, 'ERR_TEMPORAL_UPDATE_FORBIDDEN');
END;
```
