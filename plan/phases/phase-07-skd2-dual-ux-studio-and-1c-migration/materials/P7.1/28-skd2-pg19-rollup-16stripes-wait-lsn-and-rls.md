# P7.1 · Материал #28 — СКД 2.0 на PostgreSQL 19 (16-Stripe бакеты, WAIT FOR LSN, FORCE RLS, Lambda Tail Merge и паритет SQLite 3.54)

> **Карточка задачи:** [`P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md`](../../P7.1-skd2-semantic-query-rpt-rollups-and-aifina-olap.md)
> **Нормативные спеки:** [`00-ARCHITECTURE-OVERRIDE.md`](../../../../00-ARCHITECTURE-OVERRIDE.md) · [`v2/01 Rust ERP SDK & Pins`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/05 Dual-DB, СКД 2.0 & VOPR`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`DDL-00`](../../../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`DDL-02`](../../../../specs/ddl/02-core-org-parties-pii-and-ledger-tables.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Железный закон M1:** `0` `DuckDB`, `0` `DataFusion`, `0` `chrono`, `0` `serde_jcs 0.1`, `0` `f32`/`f64`, `0` `unwrap()`/`expect()`, `0` `unsafe` (`#![forbid(unsafe_code)]`), `0` страновых токенов РФ в `crates/aifina-analytics/src`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1 Соответствие `§2 Locked Write Set` карточки `P7.1`

| Файл (`§2 Locked Write Set`) | Действие | Точная зона ответственности |
|---|---|---|
| `crates/aifina-rs/crates/aifina-analytics/Cargo.toml` | Create | Крейт Уровня 6 DAG (`#![forbid(unsafe_code)]`), только workspace-пины без `duckdb`/`chrono`/`serde_jcs`. |
| `crates/aifina-rs/crates/aifina-analytics/src/lib.rs` | Create | Экспорт `planner`, `rollup`, `security`; `#![forbid(unsafe_code)]`. |
| `crates/aifina-rs/crates/aifina-analytics/src/planner/semantic_query_v2.rs` | Create | Реализация `aifina_ports::SemanticQuery` (`describe`/`validate`/`execute`), 5 архетипов метрик, слои `BU/NU/PR/VR/CHECK/QTY/CUR`, проверка `PeriodScopePolicy`, keyset-курсор `(sort_key, ulid)`. |
| `crates/aifina-rs/crates/aifina-analytics/src/planner/expand_bifurcate_rollup.rs` | Create | 3-фазный `Expand-Bifurcate-Rollup` в `i128` по метаданным `SettlementGrain` и `AccountKind`, флаги `SYS_ACTIVE_RED_SALDO` / `SYS_PASSIVE_RED_SALDO` и `PBU18_LAYER_IMBALANCE`. |
| `crates/aifina-rs/crates/aifina-analytics/src/planner/pivot_2d_compiler.rs` | Create | Матрица `row_groupings × col_groupings`, Grain Lattice Rule (изолированные факт-CTE до `LEFT JOIN ... IS NOT DISTINCT FROM`), исключение `1:N fan-out` / `chasm trap`. |
| `crates/aifina-rs/crates/aifina-analytics/src/planner/pg19_rollup_cube_backend.rs` | Create | SQL-генератор `GROUPING SETS`/`ROLLUP`/`CUBE` над 16-stripe бакетами, `WAIT FOR LSN` (`axioma.wal_insert_end_lsn()` + `NO_THROW` fallback на primary), 1-RTT 8-GUC пролог. |
| `crates/aifina-rs/crates/aifina-analytics/src/planner/query_cost_guard.rs` | Create | Zero-Float разбор `EXPLAIN (FORMAT JSON)` под `aifina_analytics_ro` с 8 GUC: пороги `cost_centi`/`plan_rows`, запрет `Seq Scan`, запрет `SubPlan`/построчного `Filter` вместо `InitPlan`, детектор `ChasmTrap`. |
| `crates/aifina-rs/crates/aifina-analytics/src/planner/sqlite_indexed_views_backend.rs` | Create | Понижение `ROLLUP`/`CUBE` в `WITH leaf AS MATERIALIZED (...) UNION ALL` с тождественным битовым `grp_mask` для SQLite `>= 3.54.1 STRICT`. |
| `crates/aifina-rs/crates/aifina-analytics/src/rollup/rollup_delta_projector.rs` | Create | Сериализованный воркер материализации (`pg_advisory_xact_lock` / SQLite `BEGIN IMMEDIATE`), `Gapless Snapshot Watermark` (`pg_snapshot_xmin`), 256-битный коммутативный `rollup_xor_hash_256`. |
| `crates/aifina-rs/crates/aifina-analytics/src/rollup/lambda_tail_merger.rs` | Create | 4-интервальная склейка полных месяцев `rpt_*` + `rpt_bucket_delta` + непотреблённого хвоста `fin_journal_line`/`fin_journal_corr_pair`. |
| `crates/aifina-rs/crates/aifina-analytics/src/security/sealed_contour_projector.rs` | Create | `INV-SEM-2`: `reject_on_partial` (`403`) и `SCP` (`k >= 3` уникальных `contributor_id` + доля лидера `<= 50%` + итеративное комплементарное подавление `Residual Disclosure` + `__SEALED__` + fail-closed `AuditReadObligation` M09). |
| `crates/aifina-rs/crates/aifina-ports/src/cqrs.rs` | Modify | Контракты `QueryRequest`, `QueryPage`, `CursorKey`, `AccountingLayer`, `RollupGroupingSet`, `PinnedWatermark`. |
| `crates/aifina-rs/crates/aifina-api/src/routes/analytics.rs` | Modify | `POST /api/v1/analytics/query` (RFC 8785 JCS со строковым `Money`, OpenAPI 3.1 `utoipa`, заголовок `X-Axioma-Write-Lsn`). |
| `crates/aifina-rs/crates/aifina-server/src/workers/rollup_worker.rs` | Modify | Фоновый цикл `RollupDeltaProjector` с тиком `50 ms` и корректной остановкой по `CancellationToken`. |
| `crates/aifina-rs/Cargo.toml` | Modify | Подключение `crates/aifina-analytics` в `[workspace.members]` и `[workspace.dependencies]` (без `duckdb`). |
| `tools/perf/BENCHMARK_VS_1C_PROTOCOL.md` | Create | Воспроизводимый протокол сравнения с `1С:БП 3.0` (`10M` строк, `50k` контрагентов, `p95 <= 150 ms` engine SLO). |

### 1.2 Манифест `crates/aifina-rs/crates/aifina-analytics/Cargo.toml`

```toml
[package]
name = "aifina-analytics"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
publish.workspace = true

[lints]
workspace = true

[dependencies]
aifina-core.workspace = true
aifina-ports.workspace = true
aifina-authz.workspace = true
aifina-ledger.workspace = true
aifina-tax.workspace = true
aifina-assets.workspace = true
aifina-treasury.workspace = true
aifina-docs.workspace = true
aifina-store-pg.workspace = true
aifina-store-sqlite.workspace = true

sqlx.workspace = true                      # 0.9.1, runtime-tokio + postgres + tls-rustls (0 chrono!)
sea-query.workspace = true                 # 1.0.2
rusqlite.workspace = true                  # =0.43.0 (patched libsqlite3-sys -> sqlite3mc 2.7.1 / SQLite 3.54.1)
jiff.workspace = true                      # 0.2 (0 chrono!)
blake3.workspace = true                    # 1.5
hmac.workspace = true                      # 0.12
sha2.workspace = true                      # 0.10
hex.workspace = true                       # 0.4
serde.workspace = true                     # 1.0
serde_json.workspace = true                # 1.0 (preserve_order)
serde_json_canonicalizer.workspace = true  # =0.4.1 (RFC 8785 JCS)
thiserror.workspace = true                 # 2.0
tracing.workspace = true                   # 0.1

[dev-dependencies]
tokio.workspace = true
proptest = "1.6"
```

### 1.3 Инфраструктурные пины PostgreSQL 19.0 и Yandex Odyssey 1.3+ (v1.5.2)

**Кластерные настройки PostgreSQL 19.0 (`postgresql.conf`):**

```ini
default_toast_compression = 'lz4'
wal_compression = 'on'
wal_writer_delay = '10ms'                    # критично для латентности WAIT FOR LSN (вместо 200ms)
wal_writer_flush_after = 0                   # исключает задержку сброса буфера WAL на primary
autovacuum_max_parallel_workers = 4          # в PG 19.0 дефолт 0; поддерживает all-visible VM для Index Only Scan
autovacuum_worker_slots = 16
autovacuum_vacuum_insert_score_weight = 2.0
max_parallel_workers = 16
max_repack_replication_slots = 4             # для регламентного REPACK (CONCURRENTLY)
hot_standby_feedback = on                    # защита от пропажи строк на standby при REPACK
max_locks_per_transaction = 256
jit = off                                    # дефолт PG 19; не включать для коротких <200ms отчётов
io_min_workers = 4                           # PG 19: замена io_workers
io_max_workers = 16
shared_preload_libraries = 'pg_stat_statements,pg_plan_advice,pg_stash_advice'
pg_stash_advice.persist = true
```

**Профиль пулера `Yandex Odyssey 1.3+` (`/etc/odyssey/odyssey.conf`):**

```hcl
storage "pg19_cluster" {
    type "remote"
    host "pg-primary.internal:5432,pg-standby-1.internal:5432"
    watchdog {
        authentication "scram-sha-256"
        storage "pg19_cluster"
        storage_db "aifina"
        storage_user "odyssey_watchdog"
        pool_routing "internal"
        pool "transaction"
        pool_size 4
        watchdog_lag_query "SELECT COALESCE(EXTRACT(EPOCH FROM now() - pg_last_xact_replay_timestamp()), 0)::int"
        watchdog_lag_interval 5
    }
}

database "aifina" {
    user "aifina_runtime" {
        authentication "scram-sha-256"
        storage "pg19_cluster"
        target_session_attrs "read-write"
        pool "transaction"
        pool_size 64
        pool_timeout 5000
        pool_rollback yes
        pool_discard no
        pool_smart_discard yes
        pool_reserve_prepared_statement yes
        maintain_params no                   # ОБЯЗАТЕЛЬНО: иначе Odyssey переприменяет клиентские GUC между TX!
        server_lifetime 1800
    }
    user "aifina_analytics_ro" {
        authentication "scram-sha-256"
        storage "pg19_cluster"
        target_session_attrs "read-only"
        catchup_timeout 3
        catchup_checks 1
        pool "transaction"
        pool_size 48                         # Запас под WAIT FOR LSN: P_wait = C * (t_wait / t_total)
        pool_timeout 5000
        pool_rollback yes
        pool_discard no
        pool_smart_discard yes
        pool_reserve_prepared_statement yes
        maintain_params no
        server_lifetime 1800
    }
}
```

> **Правило `sqlx 0.9` + `Odyssey`:** При включённом `pool_reserve_prepared_statement yes` ЗАПРЕЩЕНО задавать `statement_cache_capacity(0)` или вызывать `.persistent(false)` вне транзакций; `PgPoolOptions::before_acquire` закрывает соединение при обнаружении незавершённого буфера (защита от cancellation race `#4423`). После DDL-миграций (идущих прямым соединением мимо Odyssey) пулер бесшовно перезагружается по `SIGUSR2` (Odyssey 1.5+).

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 DDL PostgreSQL 19.0: 8-GUC `InitPlan`, `wal_insert_end_lsn()`, Covering-индексы, 16-Stripe бакеты и Paired `FORCE RLS`

Все типы синхронизированы с [`DDL-00`](../../../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) и [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md): идентификаторы — `PrefixedUlid` (`TEXT COLLATE "C"`), даты — `BusinessDate` (`TEXT COLLATE "C"`, `'YYYY-MM-DD'`), суммы — `BIGINT` (`i64` minor units, `±(10^15 - 1)`).

```sql
-- =============================================================================
-- 1. 8-GUC аксессоры (STABLE PARALLEL SAFE, БЕЗ SECURITY DEFINER / SET search_path!)
--    Все вызовы в RLS-политиках оборачиваются в (SELECT axioma.*()) -> InitPlan.
-- =============================================================================
CREATE OR REPLACE FUNCTION axioma.current_org_id() RETURNS TEXT
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.org_id', true), '') COLLATE "C";
$$;

-- PG 19: error_on_null() обеспечивает fail-loud при записи без установленного org_id
CREATE OR REPLACE FUNCTION axioma.require_org_id() RETURNS TEXT
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT error_on_null(NULLIF(current_setting('axioma.org_id', true), '') COLLATE "C");
$$;

CREATE OR REPLACE FUNCTION axioma.current_user_id() RETURNS TEXT
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT NULLIF(current_setting('axioma.user_id', true), '') COLLATE "C";
$$;

CREATE OR REPLACE FUNCTION axioma.current_book_ids() RETURNS TEXT[]
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(
        ARRAY(
            SELECT btrim(tok) COLLATE "C"
            FROM unnest(string_to_array(COALESCE(current_setting('axioma.book_ids', true), ''), ',')) AS tok
            WHERE btrim(tok) <> ''
        ),
        ARRAY[]::TEXT[]
    );
$$;

CREATE OR REPLACE FUNCTION axioma.current_dept_scope() RETURNS TEXT[]
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE
        WHEN COALESCE(current_setting('axioma.dept_scope', true), '*') IN ('', '*') THEN NULL
        ELSE ARRAY(
            SELECT btrim(tok) COLLATE "C"
            FROM unnest(string_to_array(current_setting('axioma.dept_scope', true), ',')) AS tok
            WHERE btrim(tok) <> ''
        )
    END;
$$;

CREATE OR REPLACE FUNCTION axioma.current_role_mask() RETURNS BIGINT
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.role_mask', true), '')::BIGINT, 0);
$$;

CREATE OR REPLACE FUNCTION axioma.current_sensitivity_clearance() RETURNS SMALLINT
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.sensitivity_clearance', true), '')::SMALLINT, 0);
$$;

CREATE OR REPLACE FUNCTION axioma.current_policy_epoch() RETURNS BIGINT
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.policy_epoch', true), '')::BIGINT, -1);
$$;

CREATE OR REPLACE FUNCTION axioma.current_purpose_code() RETURNS TEXT
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT COALESCE(NULLIF(current_setting('axioma.purpose_code', true), ''), 'none') COLLATE "C";
$$;

-- =============================================================================
-- 2. Обязательный обход бага PG 19.0 WAIT FOR LSN на 8 KiB границе WAL-страницы
--    (SizeOfXLogShortPHD = 24B = 0x18; SizeOfXLogLongPHD = 40B = 0x28 на 64-bit MAXALIGN=8)
-- =============================================================================
CREATE OR REPLACE FUNCTION axioma.wal_insert_end_lsn(
    l pg_lsn DEFAULT pg_current_wal_insert_lsn()
) RETURNS pg_lsn LANGUAGE sql STABLE PARALLEL SAFE AS $$
    SELECT CASE
        WHEN (l - '0/0'::pg_lsn) % pg_size_bytes(current_setting('wal_segment_size'))
             < current_setting('wal_block_size')::BIGINT
        THEN CASE
            WHEN (l - '0/0'::pg_lsn) % current_setting('wal_block_size')::BIGINT = 40
            THEN l - 40 ELSE l
        END
        ELSE CASE
            WHEN (l - '0/0'::pg_lsn) % current_setting('wal_block_size')::BIGINT = 24
            THEN l - 24 ELSE l
        END
    END;
$$;

-- =============================================================================
-- 3. Covering-индексы (ведущий org_id + INCLUDE -> Index Only Scan) и LZ4 TOAST
-- =============================================================================
-- Поиск по назначению платежа через LEAKPROOF-колонку memo_lower + text_pattern_ops:
ALTER TABLE fin_journal_line
    ADD COLUMN IF NOT EXISTS memo_lower TEXT COLLATE "C"
        GENERATED ALWAYS AS (lower(memo)) STORED;

CREATE INDEX idx_fin_journal_line_osv_covering
    ON fin_journal_line (org_id, book_code, account_version_id, occurred_on, entry_id, line_no)
    INCLUDE (currency_code, party_id, contract_id, direction_id, contributor_id,
             debit_minor, credit_minor, nu_debit_minor, nu_credit_minor,
             is_sensitive_entry, min_policy_epoch, doc_id)
    WITH (fillfactor = 95, deduplicate_items = on);

CREATE INDEX idx_fin_journal_corr_pair_chess_covering
    ON fin_journal_corr_pair (org_id, book_code, occurred_on, debit_account_ver_id, credit_account_ver_id)
    INCLUDE (currency_code, corr_amount_minor, is_internal_reclass, is_sensitive_entry, min_policy_epoch)
    WITH (fillfactor = 95, deduplicate_items = on);

CREATE INDEX idx_fin_journal_line_card_keyset
    ON fin_journal_line (org_id, book_code, account_version_id, occurred_on ASC, entry_seq ASC, id ASC)
    INCLUDE (currency_code, doc_id, party_id, debit_minor, credit_minor, is_sensitive_entry, min_policy_epoch);

CREATE INDEX idx_fin_journal_line_doc_grain
    ON fin_journal_line (org_id, doc_id, book_code)
    INCLUDE (account_version_id, debit_minor, credit_minor, is_sensitive_entry, min_policy_epoch)
    WHERE doc_id IS NOT NULL;

CREATE INDEX idx_fin_journal_line_memo_prefix
    ON fin_journal_line (org_id, memo_lower text_pattern_ops);

ALTER TABLE cst_record
    ALTER COLUMN data_json SET STORAGE EXTENDED,
    ALTER COLUMN data_json SET COMPRESSION lz4;

ALTER TABLE cst_lines
    ALTER COLUMN data_json SET STORAGE EXTENDED,
    ALTER COLUMN data_json SET COMPRESSION lz4;

ALTER TABLE fin_journal_line SET (
    autovacuum_parallel_workers = 4,
    autovacuum_vacuum_scale_factor = 0.02,
    autovacuum_vacuum_insert_scale_factor = 0.01,
    autovacuum_vacuum_insert_threshold = 5000,
    autovacuum_analyze_scale_factor = 0.01
);

-- =============================================================================
-- 4. 16-Stripe шардированные инкрементальные бакеты rpt_* (против lock contention)
--    stripe = (hashtextextended(entry_id, 0) & 15)::SMALLINT
--    (НЕ abs(...): abs(-9223372036854775808) -> ERROR bigint out of range; побитовое & 15
--     над дополнительным кодом всегда даёт 0..15 и идентично Rust `(h as u64 & 15) as i16`)
-- =============================================================================
CREATE TABLE rpt_account_month_bucket (
    org_id              TEXT COLLATE "C" NOT NULL,
    book_code           TEXT COLLATE "C" NOT NULL,
    period_month        TEXT COLLATE "C" NOT NULL CHECK (period_month ~ '^[0-9]{4}-[0-9]{2}-01$'),
    account_id          TEXT COLLATE "C" NOT NULL,
    currency_code       TEXT COLLATE "C" NOT NULL,
    dept_id             TEXT COLLATE "C" NOT NULL DEFAULT '_',
    stripe              SMALLINT         NOT NULL CHECK (stripe BETWEEN 0 AND 15),
    debit_minor         BIGINT           NOT NULL DEFAULT 0,
    credit_minor        BIGINT           NOT NULL DEFAULT 0,
    nu_debit_minor      BIGINT           NOT NULL DEFAULT 0,
    nu_credit_minor     BIGINT           NOT NULL DEFAULT 0,
    line_count          BIGINT           NOT NULL DEFAULT 0,
    sensitive_line_cnt  BIGINT           NOT NULL DEFAULT 0,
    min_policy_epoch    BIGINT           NOT NULL DEFAULT 1,
    updated_at_ms       BIGINT           NOT NULL,
    PRIMARY KEY (org_id, book_code, period_month, account_id, currency_code, dept_id, stripe)
) WITH (fillfactor = 80, autovacuum_parallel_workers = 2, autovacuum_vacuum_scale_factor = 0.05);

CREATE INDEX idx_rpt_account_month_bucket_osv
    ON rpt_account_month_bucket (org_id, book_code, account_id, period_month)
    INCLUDE (currency_code, dept_id, debit_minor, credit_minor, nu_debit_minor, nu_credit_minor,
             line_count, sensitive_line_cnt, min_policy_epoch);

-- Шахматка: питается СТРОГО из fin_journal_corr_pair (0 N:M эвристики!)
CREATE TABLE rpt_chess_month_bucket (
    org_id              TEXT COLLATE "C" NOT NULL,
    book_code           TEXT COLLATE "C" NOT NULL,
    period_month        TEXT COLLATE "C" NOT NULL CHECK (period_month ~ '^[0-9]{4}-[0-9]{2}-01$'),
    account_id          TEXT COLLATE "C" NOT NULL,
    corr_account_id     TEXT COLLATE "C" NOT NULL,
    currency_code       TEXT COLLATE "C" NOT NULL,
    dept_id             TEXT COLLATE "C" NOT NULL DEFAULT '_',
    is_internal_reclass BOOLEAN          NOT NULL DEFAULT FALSE,
    stripe              SMALLINT         NOT NULL CHECK (stripe BETWEEN 0 AND 15),
    debit_minor         BIGINT           NOT NULL DEFAULT 0,
    credit_minor        BIGINT           NOT NULL DEFAULT 0,
    sensitive_line_cnt  BIGINT           NOT NULL DEFAULT 0,
    min_policy_epoch    BIGINT           NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, book_code, period_month, account_id, corr_account_id,
                 currency_code, dept_id, is_internal_reclass, stripe)
) WITH (fillfactor = 80);

-- Контрибьюторный срез только для чувствительных/защищённых счетов (2-leg k>=3 & <=50%)
CREATE TABLE rpt_contributor_month_bucket (
    org_id              TEXT COLLATE "C" NOT NULL,
    book_code           TEXT COLLATE "C" NOT NULL,
    period_month        TEXT COLLATE "C" NOT NULL CHECK (period_month ~ '^[0-9]{4}-[0-9]{2}-01$'),
    account_id          TEXT COLLATE "C" NOT NULL,
    currency_code       TEXT COLLATE "C" NOT NULL,
    dept_id             TEXT COLLATE "C" NOT NULL DEFAULT '_',
    contributor_id      TEXT COLLATE "C" NOT NULL,
    is_sensitive        BOOLEAN          NOT NULL DEFAULT TRUE,
    debit_minor         BIGINT           NOT NULL DEFAULT 0,
    credit_minor        BIGINT           NOT NULL DEFAULT 0,
    min_policy_epoch    BIGINT           NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, book_code, period_month, account_id, currency_code, dept_id, contributor_id)
) WITH (fillfactor = 85);

-- Очередь отложенных дельт (для массового импорта > 10 000 строк без row-lock contention)
CREATE TABLE rpt_bucket_delta (
    org_id              TEXT COLLATE "C" NOT NULL,
    delta_id            BIGINT           GENERATED ALWAYS AS IDENTITY,
    book_code           TEXT COLLATE "C" NOT NULL,
    entry_id            TEXT COLLATE "C" NOT NULL,
    source_id           TEXT COLLATE "C" NOT NULL, -- PrefixedUlid строки fin_journal_line ИЛИ fin_journal_corr_pair (1 дельта = 1 источник)
    period_month        TEXT COLLATE "C" NOT NULL CHECK (period_month ~ '^[0-9]{4}-[0-9]{2}-01$'),
    account_id          TEXT COLLATE "C" NOT NULL,
    corr_account_id     TEXT COLLATE "C" NOT NULL DEFAULT '_', -- '_' = дельта строки (-> account bucket), иначе пары (-> chess bucket)
    currency_code       TEXT COLLATE "C" NOT NULL,
    dept_id             TEXT COLLATE "C" NOT NULL DEFAULT '_',
    debit_minor         BIGINT           NOT NULL,
    credit_minor        BIGINT           NOT NULL,
    nu_debit_minor      BIGINT           NOT NULL DEFAULT 0, -- без НУ-колонок слой NU в бакетах не компактируем
    nu_credit_minor     BIGINT           NOT NULL DEFAULT 0,
    is_sensitive        BOOLEAN          NOT NULL DEFAULT FALSE,
    is_internal_reclass BOOLEAN          NOT NULL DEFAULT FALSE,
    commit_xid          xid8             NOT NULL DEFAULT pg_current_xact_id(),
    -- sha256(source_id || '|' || canonical_jcs(source_row)), 32 байта. Хеш ПО ИСТОЧНИКУ, не по entry:
    -- несколько дельт одной проводки с общим entry-хешем взаимно гасились бы в XOR (x ^ x = 0).
    entry_jcs_sha256    BYTEA            NOT NULL CHECK (octet_length(entry_jcs_sha256) = 32),
    compacted           BOOLEAN          NOT NULL DEFAULT FALSE,
    min_policy_epoch    BIGINT           NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, delta_id),
    UNIQUE (org_id, source_id) -- идемпотентность: повтор Ledger::post не удваивает бакет и XOR-хеш
);

CREATE INDEX idx_rpt_bucket_delta_uncompacted
    ON rpt_bucket_delta (org_id, book_code, period_month, account_id)
    INCLUDE (corr_account_id, currency_code, dept_id, debit_minor, credit_minor, nu_debit_minor, nu_credit_minor,
             is_sensitive, is_internal_reclass, commit_xid, min_policy_epoch)
    WHERE NOT compacted;

-- Компакция RollupDeltaProjector: ОДНА TX `READ COMMITTED` под pg_advisory_xact_lock(org),
-- GUC axioma.dept_scope = '*' (иначе dept-RLS скроет дельты чужих подразделений от воркера).
-- (1) commit_xid < xmin снимка => все такие TX завершены (gapless); (2) пред-агрегация GROUP BY PK
-- ОБЯЗАТЕЛЬНА: дубли PK в одном INSERT ... ON CONFLICT DO UPDATE дают
-- ERROR 21000 "command cannot affect row a second time"; (3) ORDER BY PK = детерминированный
-- порядок row-lock (0 `40P01` даже при параллельном ручном REPAIR-воркере).
WITH batch AS (
    SELECT delta_id FROM rpt_bucket_delta
    WHERE org_id = (SELECT axioma.require_org_id()) AND NOT compacted
      AND commit_xid < pg_snapshot_xmin(pg_current_snapshot())
    ORDER BY delta_id
    LIMIT 10000
    FOR UPDATE
),
marked AS (
    UPDATE rpt_bucket_delta d SET compacted = TRUE
    FROM batch b
    WHERE d.org_id = (SELECT axioma.require_org_id()) AND d.delta_id = b.delta_id
    RETURNING d.*
),
chess AS (
    INSERT INTO rpt_chess_month_bucket AS t (org_id, book_code, period_month, account_id, corr_account_id,
        currency_code, dept_id, is_internal_reclass, stripe, debit_minor, credit_minor, sensitive_line_cnt, min_policy_epoch)
    SELECT org_id, book_code, period_month, account_id, corr_account_id, currency_code, dept_id, is_internal_reclass,
           (hashtextextended(entry_id, 0) & 15)::SMALLINT,
           SUM(debit_minor), SUM(credit_minor), COUNT(*) FILTER (WHERE is_sensitive), MAX(min_policy_epoch)
    FROM marked WHERE corr_account_id <> '_'
    GROUP BY 1, 2, 3, 4, 5, 6, 7, 8, 9
    ORDER BY 1, 2, 3, 4, 5, 6, 7, 8, 9
    ON CONFLICT (org_id, book_code, period_month, account_id, corr_account_id, currency_code, dept_id, is_internal_reclass, stripe)
    DO UPDATE SET debit_minor        = t.debit_minor + EXCLUDED.debit_minor,
                  credit_minor       = t.credit_minor + EXCLUDED.credit_minor,
                  sensitive_line_cnt = t.sensitive_line_cnt + EXCLUDED.sensitive_line_cnt,
                  min_policy_epoch   = GREATEST(t.min_policy_epoch, EXCLUDED.min_policy_epoch)
    RETURNING 1
)
INSERT INTO rpt_account_month_bucket AS t (org_id, book_code, period_month, account_id, currency_code, dept_id, stripe,
    debit_minor, credit_minor, nu_debit_minor, nu_credit_minor, line_count, sensitive_line_cnt, min_policy_epoch, updated_at_ms)
SELECT org_id, book_code, period_month, account_id, currency_code, dept_id,
       (hashtextextended(entry_id, 0) & 15)::SMALLINT,
       SUM(debit_minor), SUM(credit_minor), SUM(nu_debit_minor), SUM(nu_credit_minor),
       COUNT(*), COUNT(*) FILTER (WHERE is_sensitive), MAX(min_policy_epoch), $1::BIGINT /* now_ms */
FROM marked WHERE corr_account_id = '_'
GROUP BY 1, 2, 3, 4, 5, 6, 7
ORDER BY 1, 2, 3, 4, 5, 6, 7
ON CONFLICT (org_id, book_code, period_month, account_id, currency_code, dept_id, stripe)
DO UPDATE SET debit_minor        = t.debit_minor + EXCLUDED.debit_minor,
              credit_minor       = t.credit_minor + EXCLUDED.credit_minor,
              nu_debit_minor     = t.nu_debit_minor + EXCLUDED.nu_debit_minor,
              nu_credit_minor    = t.nu_credit_minor + EXCLUDED.nu_credit_minor,
              line_count         = t.line_count + EXCLUDED.line_count,
              sensitive_line_cnt = t.sensitive_line_cnt + EXCLUDED.sensitive_line_cnt,
              min_policy_epoch   = GREATEST(t.min_policy_epoch, EXCLUDED.min_policy_epoch), -- fail-closed
              updated_at_ms      = EXCLUDED.updated_at_ms;
-- В той же TX: XOR-аккумулятор rpt_rollup_watermark ^= entry_jcs_sha256 по КАЖДОЙ строке `marked`
-- (тот же набор delta_id) — бакеты, флаг compacted и дайджест фиксируются атомарно.

-- Универсальный справочник маппинга счетов в строки отчётности (заполняется packs/<iso>, 0 хардкода в ядре!)
CREATE TABLE rpt_statement_line_map (
    org_id              TEXT COLLATE "C" NOT NULL,
    pack_code           TEXT COLLATE "C" NOT NULL,
    statement_code      TEXT COLLATE "C" NOT NULL,
    account_id          TEXT COLLATE "C" NOT NULL,
    balance_side        TEXT COLLATE "C" NOT NULL CHECK (balance_side IN ('D', 'C')),
    section_code        TEXT COLLATE "C" NOT NULL,
    line_code           TEXT COLLATE "C" NOT NULL,
    sign_factor         SMALLINT         NOT NULL DEFAULT 1 CHECK (sign_factor IN (1, -1)),
    min_policy_epoch    BIGINT           NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, pack_code, statement_code, account_id, balance_side)
);

-- =============================================================================
-- 5. Paired FORCE ROW LEVEL SECURITY с гарантированным InitPlan
-- =============================================================================
DO $$
DECLARE
    tbl TEXT;
BEGIN
    FOREACH tbl IN ARRAY ARRAY[
        'rpt_account_month_bucket',
        'rpt_chess_month_bucket',
        'rpt_contributor_month_bucket',
        'rpt_bucket_delta',
        'rpt_statement_line_map',
        'rpt_rollup_watermark',
        'rpt_rollup_account_day',
        'rpt_rollup_analytic_month',
        'rpt_rollup_corr_month'
    ] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY;', tbl);
        EXECUTE format('ALTER TABLE %I FORCE ROW LEVEL SECURITY;', tbl);

        -- RESTRICTIVE: tenant + policy_epoch (вычисляются 1 раз в InitPlan!)
        EXECUTE format($p$
            CREATE POLICY p_rls_%1$s_restrictive ON %1$I
                AS RESTRICTIVE FOR ALL TO axioma_app, aifina_analytics_ro
                USING (
                    org_id = (SELECT axioma.current_org_id())
                    AND min_policy_epoch <= (SELECT axioma.current_policy_epoch())
                )
                WITH CHECK (
                    org_id = (SELECT axioma.require_org_id())
                    AND min_policy_epoch <= (SELECT axioma.current_policy_epoch())
                );
        $p$, tbl);

        -- Ровно ОДНА PERMISSIVE SELECT-политика на RO-роль (0 дублирующих OR-веток)
        EXECUTE format($p$
            CREATE POLICY p_rls_%1$s_ro ON %1$I
                AS PERMISSIVE FOR SELECT TO aifina_analytics_ro
                USING (org_id = (SELECT axioma.current_org_id()));
        $p$, tbl);

        -- Ровно ОДНА PERMISSIVE ALL-политика на прикладную RW-роль
        EXECUTE format($p$
            CREATE POLICY p_rls_%1$s_rw ON %1$I
                AS PERMISSIVE FOR ALL TO axioma_app
                USING (org_id = (SELECT axioma.current_org_id()))
                WITH CHECK (org_id = (SELECT axioma.require_org_id()));
        $p$, tbl);

        -- Изолированная пара политик для axioma_ledger_guard (внутри org_id, независимо от dept_scope)
        EXECUTE format($p$
            CREATE POLICY axg_guard_%1$s_tenant ON %1$I
                AS RESTRICTIVE FOR ALL TO axioma_ledger_guard
                USING (org_id = (SELECT axioma.current_org_id()))
                WITH CHECK (org_id = (SELECT axioma.require_org_id()));
            CREATE POLICY axg_guard_%1$s_scope ON %1$I
                AS PERMISSIVE FOR ALL TO axioma_ledger_guard
                USING (TRUE) WITH CHECK (TRUE);
        $p$, tbl);
    END LOOP;
END $$;

-- Дополнительная RESTRICTIVE-политика по подразделениям (NULL = '*' без скана массива)
CREATE POLICY p_rls_fjl_dept_restrictive ON fin_journal_line
    AS RESTRICTIVE FOR SELECT TO axioma_app, aifina_analytics_ro
    USING (
        (SELECT axioma.current_dept_scope()) IS NULL
        OR direction_id IS NULL
        OR direction_id = ANY ((SELECT axioma.current_dept_scope()))
    );

-- ЗЕРКАЛЬНАЯ dept-политика на бакетах/дельтах: без неё Lambda Tail Merge складывает бакеты ВСЕХ
-- подразделений с dept-отфильтрованным хвостом fin_journal_line (утечка + нарушение INV-SEM-1).
-- dept_id = '_' соответствует direction_id IS NULL хвоста (COALESCE(direction_id, '_')).
DO $$
DECLARE
    tbl TEXT;
BEGIN
    FOREACH tbl IN ARRAY ARRAY[
        'rpt_account_month_bucket', 'rpt_chess_month_bucket',
        'rpt_contributor_month_bucket', 'rpt_bucket_delta'
    ] LOOP
        EXECUTE format($p$
            CREATE POLICY p_rls_%1$s_dept_restrictive ON %1$I
                AS RESTRICTIVE FOR SELECT TO axioma_app, aifina_analytics_ro
                USING (
                    (SELECT axioma.current_dept_scope()) IS NULL
                    OR dept_id = '_'
                    OR dept_id = ANY ((SELECT axioma.current_dept_scope()))
                );
        $p$, tbl);
    END LOOP;
END $$;
```

### 2.2 SQLite `>= 3.54.1` `STRICT, WITHOUT ROWID` DDL и понижение `ROLLUP/CUBE`

В SQLite нет `INCLUDE (...)` и нет нативных `ROLLUP`/`CUBE`/`GROUPING SETS`. Покрывающие индексы размещают полезные колонки в хвосте (`SEARCH ... USING COVERING INDEX`), а компилятор `sqlite_indexed_views_backend.rs` разворачивает `ROLLUP`/`CUBE` в односкановый `WITH leaf AS MATERIALIZED (...) UNION ALL` с идентичной битовой маской `grp_mask`:

```sql
CREATE TABLE rpt_account_month_bucket (
    org_id              TEXT    NOT NULL,
    book_code           TEXT    NOT NULL,
    period_month        TEXT    NOT NULL,
    account_id          TEXT    NOT NULL,
    currency_code       TEXT    NOT NULL,
    dept_id             TEXT    NOT NULL DEFAULT '_',
    stripe              INTEGER NOT NULL DEFAULT 0 CHECK (stripe BETWEEN 0 AND 15),
    debit_minor         INTEGER NOT NULL DEFAULT 0,
    credit_minor        INTEGER NOT NULL DEFAULT 0,
    nu_debit_minor      INTEGER NOT NULL DEFAULT 0,
    nu_credit_minor     INTEGER NOT NULL DEFAULT 0,
    line_count          INTEGER NOT NULL DEFAULT 0,
    sensitive_line_cnt  INTEGER NOT NULL DEFAULT 0,
    updated_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (org_id, book_code, period_month, account_id, currency_code, dept_id, stripe)
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_sq_rpt_amb_osv_cov ON rpt_account_month_bucket (
    org_id, book_code, account_id, period_month, currency_code, dept_id,
    debit_minor, credit_minor, nu_debit_minor, nu_credit_minor, sensitive_line_cnt
);

CREATE TABLE rpt_contributor_month_bucket (
    org_id              TEXT    NOT NULL,
    book_code           TEXT    NOT NULL,
    period_month        TEXT    NOT NULL,
    account_id          TEXT    NOT NULL,
    currency_code       TEXT    NOT NULL,
    dept_id             TEXT    NOT NULL DEFAULT '_',
    contributor_id      TEXT    NOT NULL,
    is_sensitive        INTEGER NOT NULL DEFAULT 1 CHECK (is_sensitive IN (0, 1)),
    debit_minor         INTEGER NOT NULL DEFAULT 0,
    credit_minor        INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (org_id, book_code, period_month, account_id, currency_code, dept_id, contributor_id)
) STRICT, WITHOUT ROWID;

-- Понижение CUBE(dim_a, dim_b) в SQLite 3.54 STRICT (1 скан базовых CTE):
WITH
cte_doc_lines AS (
    SELECT org_id, doc_id, SUM(qty_micro) AS total_qty_micro, SUM(amount_minor) AS lines_minor
    FROM doc_line WHERE org_id = ?1 GROUP BY org_id, doc_id
),
cte_cst_lines AS (
    SELECT org_id, doc_id, SUM(metric_minor) AS custom_minor
    FROM cst_lines WHERE org_id = ?1 GROUP BY org_id, doc_id
),
cte_ledger_lines AS (
    SELECT org_id, doc_id, SUM(debit_minor) AS posted_dt_minor, SUM(credit_minor) AS posted_kt_minor
    FROM fin_journal_line WHERE org_id = ?1 AND book_code = ?2 GROUP BY org_id, doc_id
),
leaf AS MATERIALIZED (
    SELECT
        h.doc_type, h.direction_id,
        COUNT(*) AS doc_count,
        SUM(h.total_minor) AS doc_total_minor,
        SUM(COALESCE(dl.lines_minor, 0)) AS lines_minor,
        SUM(COALESCE(cl.custom_minor, 0)) AS custom_minor,
        SUM(COALESCE(jl.posted_dt_minor, 0)) AS posted_dt_minor
    FROM doc_header h
    LEFT JOIN cte_doc_lines dl ON dl.org_id = h.org_id AND dl.doc_id = h.doc_id
    LEFT JOIN cte_cst_lines cl ON cl.org_id = h.org_id AND cl.doc_id = h.doc_id
    LEFT JOIN cte_ledger_lines jl ON jl.org_id = h.org_id AND jl.doc_id = h.doc_id
    WHERE h.org_id = ?1 AND h.economic_date >= ?3 AND h.economic_date <= ?4
    GROUP BY h.doc_type, h.direction_id
)
SELECT 0 AS grp_mask, doc_type, direction_id, doc_count, doc_total_minor, lines_minor, custom_minor, posted_dt_minor FROM leaf
UNION ALL
SELECT 1 AS grp_mask, doc_type, NULL, SUM(doc_count), SUM(doc_total_minor), SUM(lines_minor), SUM(custom_minor), SUM(posted_dt_minor) FROM leaf GROUP BY doc_type
UNION ALL
SELECT 2 AS grp_mask, NULL, direction_id, SUM(doc_count), SUM(doc_total_minor), SUM(lines_minor), SUM(custom_minor), SUM(posted_dt_minor) FROM leaf GROUP BY direction_id
UNION ALL
SELECT 3 AS grp_mask, NULL, NULL, COALESCE(SUM(doc_count),0), COALESCE(SUM(doc_total_minor),0), COALESCE(SUM(lines_minor),0), COALESCE(SUM(custom_minor),0), COALESCE(SUM(posted_dt_minor),0) FROM leaf
ORDER BY grp_mask DESC, doc_type ASC NULLS LAST, direction_id ASC NULLS LAST;
```

### 2.3 Гибридный `Lambda Tail Merge` + `ROLLUP` (PG 19) с 4-интервальной осью дат

Параметры: `$1 = book_code`, `$2 = date_from` (`'YYYY-MM-DD'`), `$3 = date_to`, `$4 = full_month_from` (`'YYYY-MM-01'`), `$5 = full_month_to_excl`, `$6 = open_month_cut` (`date_from` округлённый вниз до `01`), `$7 = safe_snapshot_xmin_xid8`.

```sql
WITH
opening_buckets AS (
    SELECT account_id, currency_code, dept_id,
           SUM(debit_minor)::BIGINT AS dt_open, SUM(credit_minor)::BIGINT AS kt_open,
           SUM(sensitive_line_cnt)::BIGINT AS sens_cnt
    FROM rpt_account_month_bucket
    WHERE org_id = (SELECT axioma.current_org_id())
      AND book_code = $1 AND period_month < $6
    GROUP BY account_id, currency_code, dept_id
),
opening_tail AS (
    SELECT account_version_id AS account_id, currency_code, COALESCE(direction_id, '_') AS dept_id,
           SUM(debit_minor)::BIGINT AS dt_open, SUM(credit_minor)::BIGINT AS kt_open,
           COUNT(*) FILTER (WHERE is_sensitive_entry)::BIGINT AS sens_cnt
    FROM fin_journal_line
    WHERE org_id = (SELECT axioma.current_org_id())
      AND book_code = $1 AND occurred_on >= $6 AND occurred_on < $2
    GROUP BY account_version_id, currency_code, COALESCE(direction_id, '_')
),
period_buckets AS (
    SELECT account_id, currency_code, dept_id,
           SUM(debit_minor)::BIGINT AS dt_turn, SUM(credit_minor)::BIGINT AS kt_turn,
           SUM(sensitive_line_cnt)::BIGINT AS sens_cnt
    FROM rpt_account_month_bucket
    WHERE org_id = (SELECT axioma.current_org_id())
      AND book_code = $1 AND $4 < $5 AND period_month >= $4 AND period_month < $5
    GROUP BY account_id, currency_code, dept_id
),
period_edge_tails AS (
    SELECT account_version_id AS account_id, currency_code, COALESCE(direction_id, '_') AS dept_id,
           SUM(debit_minor)::BIGINT AS dt_turn, SUM(credit_minor)::BIGINT AS kt_turn,
           COUNT(*) FILTER (WHERE is_sensitive_entry)::BIGINT AS sens_cnt
    FROM fin_journal_line
    WHERE org_id = (SELECT axioma.current_org_id())
      AND book_code = $1
      AND (
          ($4 >= $5 AND occurred_on >= $2 AND occurred_on <= $3)
          OR ($4 < $5 AND ((occurred_on >= $2 AND occurred_on < $4)
                        OR (occurred_on >= $5 AND occurred_on <= $3)))
      )
    GROUP BY account_version_id, currency_code, COALESCE(direction_id, '_')
),
uncompacted_deltas AS (
    -- Горячий хвост: ещё не свёрнутые в 16-stripe бакеты записи (commit_xid >= safe_snapshot_xmin_xid8 или NOT compacted)
    SELECT account_id, currency_code, dept_id,
           SUM(CASE WHEN period_month < $6 THEN debit_minor ELSE 0 END)::BIGINT AS dt_open,
           SUM(CASE WHEN period_month < $6 THEN credit_minor ELSE 0 END)::BIGINT AS kt_open,
           SUM(CASE WHEN $4 < $5 AND period_month >= $4 AND period_month < $5 THEN debit_minor ELSE 0 END)::BIGINT AS dt_turn,
           SUM(CASE WHEN $4 < $5 AND period_month >= $4 AND period_month < $5 THEN credit_minor ELSE 0 END)::BIGINT AS kt_turn,
           COUNT(*) FILTER (WHERE is_sensitive)::BIGINT AS sens_cnt
    FROM rpt_bucket_delta
    WHERE org_id = (SELECT axioma.current_org_id())
      AND book_code = $1 AND NOT compacted
      AND (period_month < $6 OR ($4 < $5 AND period_month >= $4 AND period_month < $5))
    GROUP BY account_id, currency_code, dept_id
),
merged AS (
    SELECT account_id, currency_code, dept_id, dt_open, kt_open, 0::BIGINT AS dt_turn, 0::BIGINT AS kt_turn, sens_cnt FROM opening_buckets
    UNION ALL SELECT account_id, currency_code, dept_id, dt_open, kt_open, 0, 0, sens_cnt FROM opening_tail
    UNION ALL SELECT account_id, currency_code, dept_id, 0, 0, dt_turn, kt_turn, sens_cnt FROM period_buckets
    UNION ALL SELECT account_id, currency_code, dept_id, 0, 0, dt_turn, kt_turn, sens_cnt FROM period_edge_tails
    UNION ALL SELECT account_id, currency_code, dept_id, dt_open, kt_open, dt_turn, kt_turn, sens_cnt FROM uncompacted_deltas
)
SELECT
    GROUPING(account_id, dept_id) AS grp_mask, -- 0=лист, 1=итог счёта, 3=итог книги
    account_id,
    dept_id,
    currency_code,
    SUM(dt_open)::BIGINT  AS open_dt_raw,
    SUM(kt_open)::BIGINT  AS open_kt_raw,
    SUM(dt_turn)::BIGINT  AS turn_dt_minor,
    SUM(kt_turn)::BIGINT  AS turn_kt_minor,
    (SUM(sens_cnt) > 0)   AS has_sensitive
FROM merged
GROUP BY currency_code, ROLLUP (account_id, dept_id)
ORDER BY currency_code ASC, grp_mask DESC, account_id ASC NULLS LAST, dept_id ASC NULLS LAST;
```

### 2.4 Готовый Rust-код (`#![forbid(unsafe_code)]`, `0` `f32`/`f64`, `0` `unwrap`/`expect`)

#### A. Контракты `crates/aifina-ports/src/cqrs.rs`

```rust
use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, RoundingMode, TenantCtx};
use std::future::Future;
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccountingLayer { Bu, Nu, Pr, Vr, Check, Qty, Cur }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodScopePolicy {
    Bounded { from: BusinessDate, to: BusinessDate },
    UnscopedCrossPeriod, // Строго явный opt-in для системных отчётов!
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitivePolicyMode {
    RejectOnPartial,      // Обязателен для KPI кокпита, БФО и всех вызовов MCP rmcp
    SealedContourPartial, // Рабочие ведомости: SCP k >= 3 & <= 50% + __SEALED__
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorKey {
    pub sort_key: String, // Детерминированный ключ COLLATE "C"
    pub ulid: PrefixedUlid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedWatermark {
    pub snapshot_xid8: i64,
    pub write_lsn: Option<String>,
    pub xor_digest_hex: String,
    pub policy_epoch: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollupGroupingSet {
    pub row_dims: Vec<String>,
    pub col_dims: Vec<String>,
    pub mode: GroupingMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupingMode { Flat, Rollup, Cube }

#[derive(Debug, Clone)]
pub struct QueryRequest {
    pub book_code: String,
    pub period_scope: Option<PeriodScopePolicy>,
    pub layers: Vec<AccountingLayer>,
    pub grouping: RollupGroupingSet,
    pub sensitive_mode: SensitivePolicyMode,
    pub include_internal_reclass: bool,
    pub rounding: RoundingMode, // Без Default!
    pub min_write_lsn: Option<String>,
    pub cursor: Option<CursorKey>,
    pub pinned_watermark: Option<PinnedWatermark>,
    pub page_limit: u32, // <= 5_000 Eager; > 5_000 -> LazyChildren
}

#[derive(Debug, Clone)]
pub struct QueryPage {
    pub watermark: PinnedWatermark,
    pub fetch_mode: FetchMode,
    pub scope_partial: bool,
    pub rows: Vec<QueryRow>,
    pub next_cursor: Option<CursorKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchMode { Eager, LazyChildren }

#[derive(Debug, Clone)]
pub struct QueryRow {
    pub grp_mask: u32,
    pub keys: Vec<(String, Option<String>)>,
    pub metrics: Vec<(String, Option<Money>)>,
    pub flags: Vec<String>,
    pub is_redacted: bool,
}

pub trait SemanticQuery: Send + Sync {
    fn execute<'a>(&'a self, ctx: &'a TenantCtx, query: QueryRequest)
        -> BoxFuture<'a, Result<QueryPage, ProblemDetails>>;
}
```

#### B. `crates/aifina-analytics/src/planner/expand_bifurcate_rollup.rs`

```rust
#![forbid(unsafe_code)]
use std::collections::BTreeMap;
use aifina_core::{CurrencyCode, ProblemDetails};

pub const MAX_SAFE_MINOR: i64 = 999_999_999_999_999; // ±(10^15 - 1), T02 guard

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettlementGrain {
    AccountOnly,
    CounterpartySettlement, // (account_ver_id, party_id, contract_id, settlement_doc_id)
    TaxObligation,          // (account_ver_id, tax_code, kbk, oktmo)
    PersonSettlement,       // (account_ver_id, person_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountKind { Active, Passive, ActivePassive }

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AtomicGrainKey {
    pub account_ver_id: String,
    pub currency: CurrencyCode,
    pub k1: String,
    pub k2: String,
    pub k3: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GrainAccum {
    pub open_net: i128,
    pub turn_dr: i128,
    pub turn_cr: i128,
    pub bu_minor: i128,
    pub nu_minor: i128,
    pub pr_minor: i128,
    pub vr_minor: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BifurcatedBalance {
    pub account_ver_id: String,
    pub currency: CurrencyCode,
    pub opening_dr_minor: i64,
    pub opening_cr_minor: i64,
    pub turnover_dr_minor: i64,
    pub turnover_cr_minor: i64,
    pub closing_dr_minor: i64,
    pub closing_cr_minor: i64,
    pub check_pbu18_minor: i64,
    pub anomalies: Vec<&'static str>,
}

fn checked_minor_i64(val: i128) -> Result<i64, ProblemDetails> {
    if val.unsigned_abs() > MAX_SAFE_MINOR as u128 {
        return Err(ProblemDetails::conflict(
            "aifina.analytics.minor_overflow",
            "Accumulated balance exceeds ±(10^15 - 1) safe integer ceiling",
            "Split reporting horizon or verify posted journal lines for T02 overflow.",
        ));
    }
    i64::try_from(val).map_err(|_| {
        ProblemDetails::conflict(
            "aifina.analytics.minor_overflow",
            "i128 to i64 conversion overflow",
            "Verify ledger line bounds.",
        )
    })
}

fn bifurcate_side(net: i128, kind: AccountKind, anomalies: &mut Vec<&'static str>) -> (i128, i128) {
    match kind {
        AccountKind::ActivePassive => (net.max(0), (-net).max(0)),
        AccountKind::Active => {
            if net < 0 {
                anomalies.push("SYS_ACTIVE_RED_SALDO");
            }
            (net, 0)
        }
        AccountKind::Passive => {
            if net > 0 {
                anomalies.push("SYS_PASSIVE_RED_SALDO");
            }
            (0, -net)
        }
    }
}

/// Фазы 1 (Expand на зерне) -> 2 (Bifurcate по AccountKind) -> 3 (Rollup вверх по счёту)
pub fn expand_bifurcate_rollup(
    atomic_rows: &BTreeMap<AtomicGrainKey, GrainAccum>,
    account_kinds: &BTreeMap<String, AccountKind>,
    is_closed_period: bool,
) -> Result<Vec<BifurcatedBalance>, ProblemDetails> {
    #[derive(Default)]
    struct AcctRollup {
        open_dr: i128,
        open_cr: i128,
        turn_dr: i128,
        turn_cr: i128,
        close_dr: i128,
        close_cr: i128,
        check_sum: i128,
        anomalies: Vec<&'static str>,
    }

    let mut rolled: BTreeMap<(String, CurrencyCode), AcctRollup> = BTreeMap::new();

    for (key, acc) in atomic_rows {
        // Fail-closed: счёт без метаданных AccountKind — ошибка, а НЕ скрытый дефолт ActivePassive
        // (иначе активный счёт с красным сальдо молча разворачивается на кредит без SYS_ACTIVE_RED_SALDO).
        let kind = account_kinds.get(&key.account_ver_id).copied().ok_or_else(|| {
            ProblemDetails::conflict(
                "aifina.analytics.account_kind_missing",
                "AccountKind metadata missing for account version in report scope",
                "Verify fin_account_version.account_kind is loaded for every account in the query.",
            )
        })?;
        let close_net = acc.open_net + acc.turn_dr - acc.turn_cr;

        let entry = rolled
            .entry((key.account_ver_id.clone(), key.currency))
            .or_default();

        let (o_dr, o_cr) = bifurcate_side(acc.open_net, kind, &mut entry.anomalies);
        let (c_dr, c_cr) = bifurcate_side(close_net, kind, &mut entry.anomalies);

        entry.open_dr += o_dr;
        entry.open_cr += o_cr;
        entry.turn_dr += acc.turn_dr;
        entry.turn_cr += acc.turn_cr;
        entry.close_dr += c_dr;
        entry.close_cr += c_cr;
        entry.check_sum += acc.bu_minor - (acc.nu_minor + acc.pr_minor + acc.vr_minor);
    }

    let mut out = Vec::with_capacity(rolled.len());
    for ((account_ver_id, currency), mut r) in rolled {
        if is_closed_period && r.check_sum != 0 {
            r.anomalies.push("PBU18_LAYER_IMBALANCE");
        }
        r.anomalies.sort_unstable();
        r.anomalies.dedup();
        out.push(BifurcatedBalance {
            account_ver_id,
            currency,
            opening_dr_minor: checked_minor_i64(r.open_dr)?,
            opening_cr_minor: checked_minor_i64(r.open_cr)?,
            turnover_dr_minor: checked_minor_i64(r.turn_dr)?,
            turnover_cr_minor: checked_minor_i64(r.turn_cr)?,
            closing_dr_minor: checked_minor_i64(r.close_dr)?,
            closing_cr_minor: checked_minor_i64(r.close_cr)?,
            check_pbu18_minor: checked_minor_i64(r.check_sum)?,
            anomalies: r.anomalies,
        });
    }
    Ok(out)
}
```

#### C. `crates/aifina-analytics/src/planner/query_cost_guard.rs` (строго 0 `f32`/`f64`, 0 `unwrap`)

```rust
#![forbid(unsafe_code)]
use serde_json::Value;

const PROTECTED_LARGE_TABLES: &[&str] = &[
    "fin_journal_entry",
    "fin_journal_line",
    "fin_journal_corr_pair",
    "doc_header",
    "doc_line",
    "cst_record",
    "cst_lines",
    "rpt_account_month_bucket",
];

#[derive(Debug, thiserror::Error)]
pub enum CostGuardError {
    #[error("malformed EXPLAIN (FORMAT JSON) payload")]
    MalformedExplain,
    #[error("query cost {total_cost_centi}/100 exceeds ceiling {ceiling_centi}/100; route to async export")]
    CostCeilingExceeded { total_cost_centi: u64, ceiling_centi: u64 },
    #[error("estimated rows {plan_rows} exceeds interactive ceiling {max_rows}; route to async export")]
    RowsCeilingExceeded { plan_rows: u64, max_rows: u64 },
    #[error("forbidden Seq Scan on protected table `{relation}` (est_rows={est_rows})")]
    ForbiddenSeqScan { relation: String, est_rows: u64 },
    #[error("missing InitPlan or per-row RLS GUC evaluation in `{location}`")]
    RlsInitPlanViolation { location: String },
    #[error("fan-out join detected: est_rows={est_rows} > 2 * max_child({max_child})")]
    ChasmTrapDetected { est_rows: u64, max_child: u64 },
}

/// Парсинг JSON-числа `12345.67` в целые сотые доли (centi-units) без плавающей точки!
/// FAIL-CLOSED: serde_json (без `arbitrary_precision`) печатает большие f64 как `1e16`;
/// неразбираемое/экспоненциальное/отрицательное значение => `u64::MAX` (блок), а НЕ 0 (обход потолка).
fn parse_json_num_centi(val: Option<&Value>) -> u64 {
    let Some(num) = val.and_then(Value::as_number) else { return 0; };
    if let Some(u) = num.as_u64() {
        return u.saturating_mul(100);
    }
    let s = num.to_string();
    if s.starts_with('-') || s.contains(['e', 'E']) {
        return u64::MAX;
    }
    let mut parts = s.split('.');
    let Some(int_part) = parts.next().and_then(|p| p.parse::<u64>().ok()) else { return u64::MAX; };
    let frac_raw = parts.next().unwrap_or("");
    let d1 = frac_raw.as_bytes().first().and_then(|b| b.checked_sub(b'0')).filter(|&d| d < 10).unwrap_or(0) as u64;
    let d2 = frac_raw.as_bytes().get(1).and_then(|b| b.checked_sub(b'0')).filter(|&d| d < 10).unwrap_or(0) as u64;
    int_part.saturating_mul(100).saturating_add(d1 * 10 + d2)
}

fn parse_json_rows_u64(val: Option<&Value>) -> u64 {
    parse_json_num_centi(val) / 100
}

pub struct QueryCostGuard {
    pub max_interactive_cost_centi: u64, // например 250_000 * 100
    pub max_interactive_rows: u64,       // например 50_000
    pub max_seq_scan_rows: u64,          // 10_000 (или 64 для строгого профиля Studio)
}

impl QueryCostGuard {
    pub fn validate_explain_json(&self, explain_root: &Value) -> Result<(), CostGuardError> {
        let top_plan = explain_root
            .as_array()
            .and_then(|a| a.first())
            .and_then(|o| o.get("Plan"))
            .ok_or(CostGuardError::MalformedExplain)?;

        let total_cost_centi = parse_json_num_centi(top_plan.get("Total Cost"));
        if total_cost_centi > self.max_interactive_cost_centi {
            return Err(CostGuardError::CostCeilingExceeded {
                total_cost_centi,
                ceiling_centi: self.max_interactive_cost_centi,
            });
        }
        let plan_rows = parse_json_rows_u64(top_plan.get("Plan Rows"));
        if plan_rows > self.max_interactive_rows {
            return Err(CostGuardError::RowsCeilingExceeded {
                plan_rows,
                max_rows: self.max_interactive_rows,
            });
        }

        let mut has_init_plan = false;
        self.walk_plan(top_plan, &mut has_init_plan)?;
        if !has_init_plan {
            return Err(CostGuardError::RlsInitPlanViolation {
                location: "root (no InitPlan hoisted for 8-GUC context)".into(),
            });
        }
        Ok(())
    }

    fn walk_plan(&self, node: &Value, has_init_plan: &mut bool) -> Result<(), CostGuardError> {
        let parent_rel = node.get("Parent Relationship").and_then(Value::as_str);
        if parent_rel == Some("InitPlan") {
            *has_init_plan = true;
        }
        if parent_rel == Some("SubPlan") {
            let sub = node.get("Subplan Name").and_then(Value::as_str).unwrap_or("SubPlan");
            if sub.starts_with("SubPlan") {
                return Err(CostGuardError::RlsInitPlanViolation { location: sub.to_owned() });
            }
        }

        let node_type = node.get("Node Type").and_then(Value::as_str).unwrap_or("");
        let est_rows = parse_json_rows_u64(node.get("Plan Rows"));
        let rel = node.get("Relation Name").and_then(Value::as_str).unwrap_or("");
        let is_big = PROTECTED_LARGE_TABLES.contains(&rel);

        if node_type == "Seq Scan" && is_big && est_rows > self.max_seq_scan_rows {
            return Err(CostGuardError::ForbiddenSeqScan { relation: rel.to_owned(), est_rows });
        }

        if let Some(filter) = node.get("Filter").and_then(Value::as_str) {
            if filter.contains("axioma.current_") || (is_big && filter.contains("current_setting(")) {
                return Err(CostGuardError::RlsInitPlanViolation {
                    location: if rel.is_empty() { node_type.to_owned() } else { rel.to_owned() },
                });
            }
        }

        if let Some(children) = node.get("Plans").and_then(Value::as_array) {
            if matches!(node_type, "Hash Join" | "Merge Join" | "Nested Loop") {
                let mut child_rows = Vec::with_capacity(2);
                for c in children {
                    if c.get("Parent Relationship").and_then(Value::as_str) != Some("InitPlan") {
                        child_rows.push(parse_json_rows_u64(c.get("Plan Rows")));
                    }
                }
                if child_rows.len() == 2 {
                    let max_c = child_rows[0].max(child_rows[1]).max(1);
                    let min_c = child_rows[0].min(child_rows[1]);
                    if min_c > 1 && est_rows > max_c.saturating_mul(2) {
                        return Err(CostGuardError::ChasmTrapDetected { est_rows, max_child: max_c });
                    }
                }
            }
            for child in children {
                self.walk_plan(child, has_init_plan)?;
            }
        }
        Ok(())
    }
}
```

#### D. `crates/aifina-analytics/src/planner/pg19_rollup_cube_backend.rs` (`WAIT FOR LSN` + 1-RTT 8-GUC)

```rust
#![forbid(unsafe_code)]
use sqlx::{PgConnection, PgPool, Row};

#[derive(Debug, thiserror::Error)]
pub enum Pg19ReadRouteError {
    #[error("invalid pg_lsn format: `{0}`")]
    InvalidLsn(String),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

pub fn validate_pg_lsn(lsn: &str) -> Result<(), Pg19ReadRouteError> {
    let mut parts = lsn.split('/');
    let (Some(hi), Some(lo), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(Pg19ReadRouteError::InvalidLsn(lsn.to_owned()));
    };
    let ok = [hi, lo].iter().all(|p| !p.is_empty() && p.len() <= 8 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    if !ok {
        return Err(Pg19ReadRouteError::InvalidLsn(lsn.to_owned()));
    }
    Ok(())
}

/// Read-Your-Own-Writes маршрутизация на реплику PG 19 через top-level `WAIT FOR LSN`.
/// Вызывается СТРОГО ДО `BEGIN` (без открытого снимка и без $1 параметров).
pub async fn acquire_consistent_report_conn(
    primary_pool: &PgPool,
    standby_ro_pool: &PgPool,
    min_lsn: Option<&str>,
    timeout_ms: u32,
) -> Result<(sqlx::pool::PoolConnection<sqlx::Postgres>, bool), Pg19ReadRouteError> {
    let Some(lsn) = min_lsn else {
        return Ok((standby_ro_pool.acquire().await?, true));
    };
    validate_pg_lsn(lsn)?;

    if let Ok(mut stby_conn) = standby_ro_pool.acquire().await {
        let clamped_ms = timeout_ms.clamp(1, 2_000);
        let wait_sql = format!(
            "WAIT FOR LSN '{lsn}' WITH (MODE 'standby_replay', TIMEOUT '{clamped_ms}ms', NO_THROW)"
        );
        // sqlx 0.9: динамический SQL принимается только через `AssertSqlSafe` (безопасно: LSN прошёл
        // validate_pg_lsn, clamped_ms — u32); `raw_sql(&String)` не реализует `SqlSafeStr` и не компилируется.
        if let Ok(row) = sqlx::raw_sql(sqlx::AssertSqlSafe(wait_sql)).fetch_one(&mut *stby_conn).await {
            let status: &str = row.try_get("status").unwrap_or("timeout");
            if status == "success" {
                return Ok((stby_conn, true));
            }
        }
    }
    // Прозрачный fallback на primary при 'timeout' или 'not in recovery'
    Ok((primary_pool.acquire().await?, false))
}

/// 1-RTT установка 8-GUC внутри открытой транзакции `REPEATABLE READ READ ONLY`.
#[allow(clippy::too_many_arguments)]
pub async fn apply_8guc_analytics_prologue(
    conn: &mut PgConnection,
    org_id: &str,
    user_id: &str,
    book_ids_csv: &str,
    dept_scope_csv: &str,
    role_mask: i64,
    sensitivity_clearance: i16,
    policy_epoch: i64,
    purpose_code: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT
            set_config('axioma.org_id', $1, true),
            set_config('axioma.user_id', $2, true),
            set_config('axioma.book_ids', $3, true),
            set_config('axioma.dept_scope', $4, true),
            set_config('axioma.role_mask', $5, true),
            set_config('axioma.sensitivity_clearance', $6, true),
            set_config('axioma.policy_epoch', $7, true),
            set_config('axioma.purpose_code', $8, true)",
    )
    .bind(org_id)
    .bind(user_id)
    .bind(book_ids_csv)
    .bind(dept_scope_csv)
    .bind(role_mask.to_string())
    .bind(sensitivity_clearance.to_string())
    .bind(policy_epoch.to_string())
    .bind(purpose_code)
    .execute(conn)
    .await?;
    Ok(())
}
```

#### E. `crates/aifina-analytics/src/security/sealed_contour_projector.rs` (`INV-SEM-2`: Two-Leg `k >= 3 & <= 50%` + Residual Disclosure + `__SEALED__`)

```rust
#![forbid(unsafe_code)]
use std::collections::{BTreeMap, BTreeSet};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone)]
pub struct CellSensitivityInput {
    pub cell_key: String,
    pub has_sensitive: bool,
    pub debit_minor: i64,
    pub credit_minor: i64,
    /// Уникальные contributor_id -> знаковое нетто за ВЕСЬ период запроса (никогда по числу строк!)
    pub contributors: BTreeMap<String, i128>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedContourResult {
    pub visible_cells: BTreeSet<String>,
    pub sealed_cells: BTreeSet<String>,
    pub sealed_debit_minor: i128,
    pub sealed_credit_minor: i128,
    pub parent_suppressed: bool,
    pub scope_partial: bool,
}

fn violates_two_leg(has_sens: bool, contribs: &BTreeMap<String, i128>) -> bool {
    if !has_sens {
        return false;
    }
    let mut k_nonzero: usize = 0;
    let mut sum_abs: u128 = 0;
    let mut max_abs: u128 = 0;
    for &net in contribs.values() {
        let w = net.unsigned_abs();
        if w > 0 {
            k_nonzero += 1;
            sum_abs += w;
            if w > max_abs {
                max_abs = w;
            }
        }
    }
    k_nonzero < 3 || max_abs.saturating_mul(2) > sum_abs
}

fn sticky_cohort_rank(org_cohort_salt: &[u8], fiscal_year: i16, cell_key: &str) -> [u8; 32] {
    let mut mac = match HmacSha256::new_from_slice(org_cohort_salt) {
        Ok(m) => m,
        Err(_) => return [0u8; 32],
    };
    mac.update(&fiscal_year.to_be_bytes());
    mac.update(b":");
    mac.update(cell_key.as_bytes());
    mac.finalize().into_bytes().into()
}

/// Двуногий проектор `INV-SEM-2`: закрывает и первичное нарушение (k<3 или >50%),
/// и атаку вычитанием из родительского итога (Residual Disclosure) с липким добором когорты.
pub fn project_sealed_contour(
    cells: &[CellSensitivityInput],
    can_read_sensitive: bool,
    org_cohort_salt: &[u8],
    fiscal_year: i16,
) -> SealedContourResult {
    if can_read_sensitive {
        return SealedContourResult {
            visible_cells: cells.iter().map(|c| c.cell_key.clone()).collect(),
            sealed_cells: BTreeSet::new(),
            sealed_debit_minor: 0,
            sealed_credit_minor: 0,
            parent_suppressed: false,
            scope_partial: false,
        };
    }

    let mut total_contribs: BTreeMap<String, i128> = BTreeMap::new();
    let mut total_has_sens = false;
    let mut suppressed: BTreeSet<String> = BTreeSet::new();

    for c in cells {
        total_has_sens |= c.has_sensitive;
        for (cid, &v) in &c.contributors {
            *total_contribs.entry(cid.clone()).or_insert(0) += v;
        }
        if violates_two_leg(c.has_sensitive, &c.contributors) {
            suppressed.insert(c.cell_key.clone());
        }
    }

    let parent_suppressed = violates_two_leg(total_has_sens, &total_contribs);

    // Если родительский итог видим и есть скрытые дети -> комплементарный добор пула
    // до достижения count(suppressed) >= 2 И pool_k >= 3 И 2 * pool_max <= pool_sum
    if !parent_suppressed && !suppressed.is_empty() {
        let mut candidates: Vec<&CellSensitivityInput> = cells
            .iter()
            .filter(|c| !suppressed.contains(&c.cell_key))
            .collect();
        // Детерминированный порядок: минимальный оборот, затем липкий HMAC когорты фингода
        candidates.sort_by(|a, b| {
            let wa: u128 = a.contributors.values().map(|v| v.unsigned_abs()).sum();
            let wb: u128 = b.contributors.values().map(|v| v.unsigned_abs()).sum();
            wa.cmp(&wb).then_with(|| {
                sticky_cohort_rank(org_cohort_salt, fiscal_year, &a.cell_key)
                    .cmp(&sticky_cohort_rank(org_cohort_salt, fiscal_year, &b.cell_key))
            })
        });

        let pool_is_safe = |sup: &BTreeSet<String>| -> bool {
            if sup.len() < 2 {
                return false;
            }
            let mut merged: BTreeMap<String, i128> = BTreeMap::new();
            let mut hs = false;
            for c in cells.iter().filter(|c| sup.contains(&c.cell_key)) {
                hs |= c.has_sensitive;
                for (cid, &v) in &c.contributors {
                    *merged.entry(cid.clone()).or_insert(0) += v;
                }
            }
            !violates_two_leg(hs, &merged)
        };

        for cand in candidates {
            if pool_is_safe(&suppressed) {
                break;
            }
            suppressed.insert(cand.cell_key.clone());
        }
    }

    let mut visible_cells = BTreeSet::new();
    let mut sealed_debit_minor: i128 = 0;
    let mut sealed_credit_minor: i128 = 0;
    for c in cells {
        if suppressed.contains(&c.cell_key) {
            sealed_debit_minor += i128::from(c.debit_minor);
            sealed_credit_minor += i128::from(c.credit_minor);
        } else {
            visible_cells.insert(c.cell_key.clone());
        }
    }

    SealedContourResult {
        visible_cells,
        scope_partial: !suppressed.is_empty() || parent_suppressed,
        sealed_cells: suppressed,
        sealed_debit_minor,
        sealed_credit_minor,
        parent_suppressed,
    }
}
```

#### F. `crates/aifina-analytics/src/rollup/rollup_delta_projector.rs` (XOR-дайджест и Gapless Watermark)

```rust
#![forbid(unsafe_code)]
use sha2::{Digest, Sha256};

/// Коммутативный 256-битный XOR-аккумулятор для O(1) сверки `H_rollup === H_journal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RollupXorDigest256(pub [u8; 32]);

impl RollupXorDigest256 {
    /// Ровно один вызов на источник (`fin_journal_line.id` или `fin_journal_corr_pair.id` = `rpt_bucket_delta.source_id`),
    /// НИКОГДА по entry_id: два одинаковых слагаемых в XOR взаимно уничтожаются. `H_journal` строится тем же методом.
    pub fn apply_source(&mut self, line_or_pair_id: &str, canonical_jcs_bytes: &[u8]) {
        let mut h = Sha256::new();
        h.update(line_or_pair_id.as_bytes());
        h.update(b"|");
        h.update(canonical_jcs_bytes);
        let digest: [u8; 32] = h.finalize().into();
        for (dst, src) in self.0.iter_mut().zip(digest.iter()) {
            *dst ^= *src;
        }
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Машина состояний RYOW-чтения `WAIT FOR LSN` (PG 19.0)

```mermaid
stateDiagram-v2
    [*] --> ValidateLsn : QueryRequest с min_write_lsn
    ValidateLsn --> Rejected400 : Невалидный формат hex/hex
    ValidateLsn --> AcquireStandby : Валидный LSN (нормализованный wal_insert_end_lsn)
    AcquireStandby --> WaitTopLevel : Соединение standby_ro_pool получено
    AcquireStandby --> FallbackPrimary : Ошибка пула standby
    WaitTopLevel --> BeginRepeatableReadRo : status == 'success' (до 150ms)
    WaitTopLevel --> FallbackPrimary : status == 'timeout' | 'not in recovery'
    FallbackPrimary --> BeginRepeatableReadRo : Соединение primary_pool
    BeginRepeatableReadRo --> Apply8Guc : 1-RTT set_config(..., true)
    Apply8Guc --> CostGuardExplain : Запрос Studio / динамический AST
    Apply8Guc --> ExecuteQuery : Канонический шаблон
    CostGuardExplain --> RedirectAsyncExport : Cost/Rows превышен
    CostGuardExplain --> ExecuteQuery : План одобрен (InitPlan + Index Only Scan)
    ExecuteQuery --> SealedPostProcess : INV-SEM-2 (reject_on_partial / SCP)
    SealedPostProcess --> [*] : Commit RO + Return QueryPage
```

### 3.2 Ограничения версий и эксплуатационные инварианты PG 19.0 / SQLite 3.54 / Odyssey

| Компонент / Дефект | Точный симптом | Обязательный инженерный обход в AiFina 2.0 |
|---|---|---|
| **PG 19.0 `WAIT FOR LSN` 8 KiB WAL page boundary** (исправлено в `REL_19_STABLE` / `19.1`) | При окончании `COMMIT` ровно на границе 8 KiB страницы `pg_current_wal_insert_lsn()` возвращает адрес `+24 B` (или `+40 B` в начале 16 MiB сегмента); ~1 из 2 000 ожиданий висит до `TIMEOUT`. | Запрашивать токен на primary строго отдельным extended-запросом после `COMMIT`: `SELECT axioma.wal_insert_end_lsn()`; настроить `wal_writer_delay = '10ms'`, `wal_writer_flush_after = 0`. Запрещены `$1`-параметры, вызов внутри `DO`/функций и вызов после взятия снимка. |
| **PG 19.0 `REPACK (CONCURRENTLY)`** | Не поддерживает родительские партиционированные и `UNLOGGED`-таблицы; падает при `> 104M` параллельных DML; **не MVCC-безопасен** (транзакции со снимком старше старта увидят пустую таблицу). | Запускать строго по дочерним партициям вне транзакции в регламентное окно с коротким `lock_timeout` и `hot_standby_feedback = on`; мониторинг через `pg_stat_progress_repack`. |
| **PG 19 `pg_stash_advice` план-стабилизация** | На «китовом» тенанте статистика способна спровоцировать `Seq Scan`. | `SELECT pg_create_advice_stash('skd_v2_plans'); SELECT pg_set_stashed_advice('skd_v2_plans', <query_id>, 'INDEX_ONLY_SCAN(jl idx_fin_journal_line_osv_covering)'); ALTER ROLE aifina_analytics_ro SET pg_stash_advice.stash_name = 'skd_v2_plans';`. |
| **RYOW `WAIT FOR LSN` через transaction-pooling Odyssey** | `WAIT FOR LSN` (autocommit) и последующий `BEGIN` могут уйти на РАЗНЫЕ серверные бэкенды; при нескольких standby в одном `storage` снимок берётся на отстающей реплике (потеря своей записи). | Маршрут `aifina_analytics_ro` разрешается РОВНО в один standby (монотонный replay LSN для всех его бэкендов); при N standby — N отдельных `storage`/`database`-маршрутов и N `sqlx`-пулов, выбор пула до `WAIT FOR LSN`. |
| **Odyssey 1.3+ / `sqlx 0.9` (#4423)** | `maintain_params = yes` по умолчанию переносит сессионные параметры между TX; отмена future `sqlx` оставляет грязный буфер. | `maintain_params no`, `pool_smart_discard yes`, `pool_reserve_prepared_statement yes`, `PgPoolOptions::before_acquire` + `SIGUSR2` после DDL. |
| **SQLite `3.54.1` `STRICT`** | Нет `ROLLUP`/`CUBE`, нет `INCLUDE`, `NULL` сортируется первым (`T05`), `SUM(INTEGER)` падает при переполнении `i64` (`T02`). | `WITH leaf AS MATERIALIZED (...) UNION ALL` с `grp_mask`, явные `NULLS LAST` + `, id ASC`, барьер `|minor| <= 999_999_999_999_999`. |
| **Массовый импорт `> 10 000` строк** | Прямой синхронный upsert бакетов создаёт конкуренцию на горячих счетах. | Писать дельты в `rpt_bucket_delta (compacted = false)`, фоновый `RollupDeltaProjector` сворачивает батчами за `<= 50 ms` под `pg_advisory_xact_lock` с детерминированным `ORDER BY` PK (`0` `40P01`). |

### 3.3 Таблица кодов ошибок RFC 9457 (`urn:aifina:problem:analytics:*`)

| HTTP | `code` | `type` | Когда возвращается | `hint` |
|---:|---|---|---|---|
| `400` | `aifina.analytics.period_scope_required` | `urn:aifina:problem:analytics:period_scope_required` | Отсутствует `period_scope` без opt-in `UNSCOPED_CROSS_PERIOD` (`ERR_QUERY_PERIOD_SCOPE_REQUIRED`). | Передайте ограниченный интервал `BusinessDate` `{from, to}` или явный флаг `UNSCOPED_CROSS_PERIOD` для системного отчёта. |
| `400` | `aifina.analytics.invalid_lsn` | `urn:aifina:problem:analytics:invalid_lsn` | Невалидный `X-Axioma-Write-Lsn` (`min_write_lsn`). | Укажите корректный PostgreSQL LSN вида `0/0301A000`. |
| `400` | `aifina.analytics.asymmetric_fanout` | `urn:aifina:problem:analytics:asymmetric_fanout` | Группировка меры одного факта по недостижимому `1:N` измерению другого факта. | Сгруппируйте отчёт по конформному измерению (`doc_id`, `party_id`, `period_month`) через Grain Lattice. |
| `403` | `aifina.analytics.scope_partial_restricted` | `urn:aifina:problem:analytics:scope_partial_restricted` | `reject_on_partial` при `read_sensitive = false` и наличии чувствительных строк (`INV-SEM-2`). | Запросите разрешение на чтение чувствительных данных или переключите рабочий отчёт в режим `sealed_contour_partial`. |
| `403` | `aifina.analytics.stale_policy_epoch` | `urn:aifina:problem:analytics:stale_policy_epoch` | `policy_epoch` токена отстаёт от `org_security_state.policy_epoch`. | Обновите контекст сессии и повторите запрос с актуальной `policy_epoch`. |
| `409` | `aifina.analytics.minor_overflow` | `urn:aifina:problem:analytics:minor_overflow` | Накопленное сальдо превысило `±999_999_999_999_999` (`T02`). | Сузьте период отчёта или проверьте проводки на аномальные суммы. |
| `422` | `aifina.analytics.cost_ceiling_exceeded` | `urn:aifina:problem:analytics:cost_ceiling_exceeded` | `QueryCostGuard` отклонил план (`Cost`, `Rows`, `Seq Scan`, `SubPlan`, `ChasmTrap`). | Используйте асинхронный экспорт `POST /api/v1/reports/export/xlsx` или сузьте фильтр периода/счёта. |
| `500` | `aifina.analytics.audit_obligation_failed` | `urn:aifina:problem:analytics:audit_obligation_failed` | Сбой синхронной записи `AuditReadObligation` в `authz_read_audit` (`M09` fail-closed). | Транзакция откачена; повторите запрос после восстановления журнала аудита. |

---

## 4. Матрица верификации и тестов

### 4.1 Обязательные тест-сьюты (`crates/aifina-rs/crates/aifina-analytics/tests/`)

| Тестовый файл | Тест-функции | Входные векторы и проверяемые инварианты |
|---|---|---|
| `expand_bifurcate_rollup_test.rs` | `prop_active_passive_contract_split_500`, `active_overdraft_emits_red_saldo`, `passive_overdraft_emits_red_saldo`, `pbu18_check_layer_imbalance_detected` | `500` прогонов `proptest` (Dual-DB SQLite + PG 19): дебиторка `+150_000_00` по `Д-1` + аванс `-100_000_00` по `Д-2` -> развёрнутое `Дт 150_000_00 / Кт 100_000_00` (не свёрнутое `50_000_00`); на `AccountKind::Active` `-100_00` остаётся в `dr_minor = -100_00` + `SYS_ACTIVE_RED_SALDO`; `bu - (nu + pr + vr) != 0` на закрытом периоде -> `PBU18_LAYER_IMBALANCE`. |
| `lambda_tail_merge_parity_test.rs` | `prop_lambda_tail_merge_matches_raw_300`, `out_of_order_commit_gapless_watermark`, `rejects_unscoped_period_without_opt_in`, `keyset_cursor_no_drift_or_dupes`, `rollup_xor_hash_matches_journal` | `300` проводок (вкл. `N:M` из `fin_journal_corr_pair`, вставки задним числом, коммит `seq = 100` после материализации `seq = 101`, `is_red_storno = true`): JCS результата `Lambda Tail Merge` побайтово равен прямому агрегату; `rollup_xor_hash_256` сходится; отсутствие периода -> `400 aifina.analytics.period_scope_required`; `(sort_key, ulid)` даёт 100% строк; паритет SQLite 3.54 === PG 19 до `0` копеек. |
| `sealed_contour_k3_test.rs` | `reject_on_partial_returns_403`, `scp_k3_and_dominance_50pct_with_complementary_suppression`, `direction_scope_intersection_no_diff_leak`, `audit_read_obligation_fail_closed_m09` | Отдел из 1 директора (`500_000_00`, `> 50%`) + 2–4 инженеров + соседние отделы: комплементарный добор гарантирует `count(suppressed) >= 2`, `pool_k >= 3`, `2 * pool_max <= pool_sum`, баланс `Σ Дт === Σ Кт` со строкой `__SEALED__`; `A ∪ B \ A` не раскрывает разность; при ошибке записи `authz_read_audit` возвращается `0` строк (`M09`). |
| `pg19_rollup_cube_parity_test.rs` | `pg19_rollup_cube_matches_sqlite_materialized_union`, `explain_json_enforces_initplan_and_index_only_scan`, `wait_for_lsn_8kib_boundary_normalization_and_fallback`, `cross_tenant_rls_zero_rows_m07`, `multi_fact_grain_lattice_zero_fanout` | Сравнение `PG 19 ROLLUP/CUBE` (под `FORCE RLS`) с SQLite `WITH leaf AS MATERIALIZED UNION ALL` до `0` копеек; `QueryCostGuard` пропускает `InitPlan + Index Only Scan` и блокирует `Seq Scan`/`SubPlan`/`ChasmTrap`; проверка нормализации `0/0301A018 -> 0/0301A000` и `0/01000028 -> 0/01000000` + fallback при `timeout`; `0` утечек чужого `org_id`. |

### 4.2 Протокол бенчмарка `tools/perf/BENCHMARK_VS_1C_PROTOCOL.md`

- **Корпус:** `10 000 000` строк `fin_journal_line`, `50 000` деловых партнёров, `3` книги (`RSBU`, `MGMT`, `MGMT_ELIM`), `36` календарных месяцев.
- **Профили:** холодный кэш (`pg_buffercache` сброшен + `DISCARD`) и прогретый кэш; 4 сценария (Общая ОСВ, ОСВ по счёту расчётов, Шахматка `CUBE`, Карточка счёта 100 строк по keyset-курсору).
- **Целевые SLO:** двигательный `SemanticQuery p95 <= 150 ms` (проверяется в `P7.1`), сквозной UI E2E paint `p95 <= 300 ms` (проверяется в `P7.4`).

### 4.3 Команды приёмки

```bash
MANIFEST="$PWD/crates/aifina-rs/Cargo.toml"
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-analytics -p aifina-ports -p aifina-api -p aifina-server --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- -p aifina-analytics
cargo test --manifest-path "$MANIFEST" -p aifina-store-pg --test rls_mutation_suite
bash tools/bin/aifina-gate.sh fast
```
