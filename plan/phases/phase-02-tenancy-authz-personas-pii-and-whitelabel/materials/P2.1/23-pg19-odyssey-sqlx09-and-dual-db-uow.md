# P2.1 · Материал #23 — `aifina-store-pg` (`sqlx 0.9`), `Yandex Odyssey 1.3+`, роли `NOBYPASSRLS`, `sea-query 1.0.2` и Dual-DB `UnitOfWork`

> **Карточка задачи:** [`P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md`](../../P2.1-control-plane-ddl-tiered-pg19-odyssey-and-roles.md)
> **Нормативные спецификации:** [`v2/05 §3, §5.1`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`v2/01 §4.1`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`DDL 00 §1.2, §3`](../../../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Назначение:** Готовый к сборке инженерный чертёж для `aifina-store-pg` поверх `sqlx 0.9.1` (0 `chrono`, защита от cancellation race `#4423`), конфигурации **Yandex Odyssey 1.3+**, бесправных ролей PG 19 `NOBYPASSRLS` + `Noisy Neighbor Shield`, чанкования `T07` на `sea-query = 1.0.2`, PG 19 `T14` (`ON CONFLICT DO SELECT FOR UPDATE`) и единого Dual-DB `UnitOfWork`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Целевые файлы (`P2.1 §2 Locked Write Set`)

| Путь в `/home/vostrikov/projects/aifina` | Ответственность |
| --- | --- |
| `crates/aifina-rs/crates/aifina-store-pg/Cargo.toml` | `sqlx = "0.9.1"` (`default-features = false`, `["runtime-tokio","postgres","tls-rustls"]`), `sea-query = "1.0.2"`, `sea-query-sqlx = "0.9.1"`, `#![forbid(unsafe_code)]` |
| `crates/aifina-rs/crates/aifina-store-pg/src/pool_factory.rs` | `DataPlanePoolFactory`: `statement_cache_capacity(128)`, `before_acquire` против `sqlx #4423`, запрет `enable_migrations = true` на HTTP/воркер-узлах |
| `crates/aifina-rs/crates/aifina-store-pg/src/placement_router.rs` | `PlacementRouter`: L1 кэш `OrgId -> PodRoute { placement_epoch }`, RW vs RO, `WAIT FOR LSN` + `axioma.wal_insert_end_lsn()` (обход 8 KiB PG 19.0 бага) |
| `crates/aifina-rs/crates/aifina-store-pg/src/token_bucket.rs` | `PerOrgTokenBucket`: жёсткий потолок `<= 4` параллельных OLTP-транзакций на `OrgId` (`Shared Pod`), ожидание `<= 1500 ms` -> `HTTP 429` |
| `crates/aifina-rs/crates/aifina-store-pg/src/outbox.rs` | `OutboxPort` + PG 19 `T14` `cmd_receipt` (`ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE RETURNING ..., (OLD.idempotency_key IS NULL) AS is_new`) |
| `crates/aifina-rs/crates/aifina-store-pg/src/control_plane/{migrations,tenant_pod_repo,affinity_allocator,pod_maintenance}.rs` | 11 таблиц `aifina_cp`, `Holding/Partner Affinity`, 4 триггера эвакуации, `REPACK (CONCURRENTLY)` строго по дочерним партициям |
| `infra/pg19/init/00_cluster_roles_and_extensions.sql` | 9 бесправных ролей кластера PG 19 (`NOSUPERUSER NOBYPASSRLS`) + `Noisy Neighbor Shield` + схемы `axioma`/`ext` |
| `infra/pg19/docker-compose.tiered-pg19.yml` | PG 19.0 GA (`PGDATA=/var/lib/postgresql/19/docker`, `scram-sha-256`, `lz4`, `jit=off`, `wal_writer_delay=10ms`, `wal_writer_flush_after=0`) |
| `infra/odyssey/odyssey.conf` | **Yandex Odyssey 1.3+**: `pool "transaction"`, `maintain_params no`, `pool_smart_discard yes`, `pool_reserve_prepared_statement yes`, RW/Worker/RO пулы |
| `crates/aifina-rs/crates/aifina-store-pg/tests/control_plane_ddl_and_affinity.rs` | Проверка `pg_roles` (`rolsuper=false`, `rolbypassrls=false`), `pg_db_role_setting`, 11 таблиц `aifina_cp`, proptest `>= 300` прогонов Affinity |
| `crates/aifina-rs/crates/aifina-api/tests/placement_router_and_noisy_neighbor_e2e.rs` | Живой `Axum 0.8` E2E: `20` медленных запросов `Org_A` (4 active + `429`) vs `Org_B < 30ms`, `WAIT FOR LSN` fallback |

### 1.2. Манифест `crates/aifina-store-pg/Cargo.toml`

```toml
[package]
name = "aifina-store-pg"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish = false

[lints]
workspace = true # unsafe_code = "forbid", unwrap_used = "deny", float_arithmetic = "deny"

[dependencies]
aifina-core.workspace = true
aifina-ports.workspace = true
# КРИТИЧНО: default-features = false -> 0 chrono (RUSTSEC-2026-0543) и 0 sqlite (0 конфликта links="sqlite3")
sqlx = { version = "0.9.1", default-features = false, features = ["runtime-tokio", "postgres", "tls-rustls"] }
sea-query = { version = "1.0.2", features = ["backend-postgres", "derive", "thread-safe"] }
# Без фичи jiff/chrono в sea-query-sqlx: даты/метки биндятся как TEXT ('YYYY-MM-DD') и BIGINT (unix_ms)
sea-query-sqlx = { version = "0.9.1", default-features = false, features = ["sqlx-postgres"] }
jiff.workspace = true
serde.workspace = true
serde_json.workspace = true
serde_json_canonicalizer.workspace = true
blake3.workspace = true
ed25519-dalek.workspace = true
tokio.workspace = true
thiserror.workspace = true
tracing.workspace = true
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Инициализация бесправных ролей PG 19 + `Noisy Neighbor Shield` (`00_cluster_roles_and_extensions.sql`)

```sql
-- infra/pg19/init/00_cluster_roles_and_extensions.sql
-- Все роли строго NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS (P2.1 §3, DDL 00 §3.1)
CREATE ROLE aifina_owner        NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_cp_owner     NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE axioma_app          NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE axioma_ledger_guard NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;

CREATE ROLE aifina_migrator     LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_runtime      LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_worker       LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_cp_runtime   LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;
CREATE ROLE aifina_replicator   LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE REPLICATION   NOBYPASSRLS;

GRANT aifina_owner        TO aifina_migrator;
GRANT axioma_ledger_guard TO aifina_migrator;
GRANT axioma_app          TO aifina_runtime;
GRANT axioma_app          TO aifina_worker;

-- Noisy Neighbor Shield (ADR-010 §3, P2.1 §3)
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

ALTER ROLE aifina_cp_runtime SET TimeZone = 'UTC';
ALTER ROLE aifina_cp_runtime SET jit = 'off';
ALTER ROLE aifina_cp_runtime SET transaction_timeout = '10s';
ALTER ROLE aifina_cp_runtime SET statement_timeout = '3s';
ALTER ROLE aifina_cp_runtime SET lock_timeout = '2s';

ALTER ROLE aifina_migrator SET TimeZone = 'UTC';
ALTER ROLE aifina_migrator SET lock_timeout = '5s';
ALTER ROLE aifina_migrator SET statement_timeout = '300s';

CREATE SCHEMA IF NOT EXISTS ext    AUTHORIZATION aifina_owner;
CREATE SCHEMA IF NOT EXISTS axioma AUTHORIZATION aifina_owner;
CREATE EXTENSION IF NOT EXISTS btree_gist WITH SCHEMA ext;
CREATE EXTENSION IF NOT EXISTS pg_trgm    WITH SCHEMA ext;

REVOKE CREATE ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public, ext, axioma
    TO axioma_app, axioma_ledger_guard, aifina_runtime, aifina_worker, aifina_migrator;

-- Workaround бага PG 19.0 (8 KiB WAL page-boundary в WAIT FOR LSN, исправлен в 19.1, v2/05 §5.1):
-- если pg_current_wal_insert_lsn() попадает ровно на границу страницы 8192 Б, добавляем 1 байт/смещение заголовка.
CREATE OR REPLACE FUNCTION axioma.wal_insert_end_lsn()
RETURNS pg_lsn LANGUAGE sql VOLATILE PARALLEL UNSAFE AS $$
    SELECT CASE
        WHEN (pg_current_wal_insert_lsn() - '0/0'::pg_lsn) % 8192 = 0
            THEN pg_current_wal_insert_lsn() + 1
        ELSE pg_current_wal_insert_lsn()
    END;
$$;
ALTER FUNCTION axioma.wal_insert_end_lsn() OWNER TO aifina_owner;
GRANT EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() TO axioma_app, aifina_runtime, aifina_worker;
```

### 2.2. Конфигурация **Yandex Odyssey 1.3+** (`infra/odyssey/odyssey.conf`)

```text
# infra/odyssey/odyssey.conf — Yandex Odyssey 1.3+ (Transaction Pooling)
daemonize no
pid_file "/var/run/odyssey.pid"
log_format "%p %t %l [%i %s] (%c) %m\n"
log_to_stdout yes
log_syslog no
log_debug no
workers 4
resolvers 1
readahead 8192
cache_coroutine 100000
coroutine_stack_size 24

listen {
    host "*"
    port 6432
    backlog 256
}

storage "pg19_pod_0001_primary" {
    type "remote"
    host "pg19-pod-0001-primary"
    port 5432
}

storage "pg19_pod_0001_standby" {
    type "remote"
    host "pg19-pod-0001-standby"
    port 5432
}

database "aifina_pod_0001" {
    user "aifina_runtime" {
        authentication "scram-sha-256"
        storage "pg19_pod_0001_primary"
        pool "transaction"
        pool_size 48
        pool_timeout 2000
        pool_ttl 300
        # КРИТИЧНО (v2/05 §3): запретить перенос параметров клиента между серверными соединениями
        maintain_params no
        pool_discard no
        pool_smart_discard yes
        pool_cancel yes
        pool_rollback yes
        # Обязательно для sqlx 0.9 Parse/Bind/Execute в transaction pooling (лимит клиента <= 128)
        pool_reserve_prepared_statement yes
        client_fwd_error yes
    }

    user "aifina_worker" {
        authentication "scram-sha-256"
        storage "pg19_pod_0001_primary"
        pool "transaction"
        pool_size 8
        pool_timeout 5000
        maintain_params no
        pool_discard no
        pool_smart_discard yes
        pool_cancel yes
        pool_rollback yes
        pool_reserve_prepared_statement yes
        client_fwd_error yes
    }
}

# Выделенный RO-пул для top-level WAIT FOR LSN ДО BEGIN (v2/05 §5.1)
database "aifina_pod_0001_ro" {
    user "aifina_runtime" {
        authentication "scram-sha-256"
        storage "pg19_pod_0001_standby"
        pool "transaction"
        pool_size 32
        pool_timeout 1500
        maintain_params no
        pool_discard no
        pool_smart_discard yes
        pool_cancel yes
        pool_rollback yes
        pool_reserve_prepared_statement yes
        client_fwd_error yes
    }
}
```

### 2.3. `DataPlanePoolFactory` (защита `sqlx #4423`), `PerOrgTokenBucket` и `PlacementRouter` (`WAIT FOR LSN`)

```rust
// crates/aifina-rs/crates/aifina-store-pg/src/pool_factory.rs
#![forbid(unsafe_code)]

use std::str::FromStr;
use std::time::Duration;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolProfile {
    HttpOltp,
    BackgroundWorker,
    ReadOnlyStandby,
    DirectMigrator,
}

#[derive(Debug, Clone)]
pub struct PoolFactoryConfig {
    pub dsn: String,
    pub profile: PoolProfile,
    pub max_connections: u32,
    pub acquire_timeout_ms: u64,
    pub enable_migrations: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum PgStoreError {
    #[error("migrations are strictly forbidden on non-migrator pools")]
    MigrationsForbiddenOnRuntimePool,
    #[error("invalid tenant prologue context: {0}")]
    InvalidPrologue(String),
    #[error("placement epoch fenced (AXIOMA_PLACEMENT_FENCED): {0}")]
    PlacementFenced(String),
    #[error("idempotency payload hash mismatch (409)")]
    IdempotencyPayloadMismatch,
    #[error("per-org shared-pod concurrency cap exceeded (max 4 OLTP tx)")]
    OrgRateLimited,
    #[error("backend error: {0}")]
    Backend(String),
}

pub struct DataPlanePoolFactory;

impl DataPlanePoolFactory {
    pub async fn connect(cfg: &PoolFactoryConfig) -> Result<PgPool, PgStoreError> {
        if cfg.enable_migrations && cfg.profile != PoolProfile::DirectMigrator {
            return Err(PgStoreError::MigrationsForbiddenOnRuntimePool);
        }

        // statement_cache_capacity(128) закрывает разрастание кэша prepared statements в Odyssey (#1623)
        let connect_opts = PgConnectOptions::from_str(&cfg.dsn)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?
            .statement_cache_capacity(128);

        let pool = PgPoolOptions::new()
            .max_connections(cfg.max_connections)
            .acquire_timeout(Duration::from_millis(cfg.acquire_timeout_ms))
            .test_before_acquire(false)
            // Защита от sqlx 0.9 cancellation race (#4423): при отмене async future во время begin_with
            // соединение может вернуться в пул с незавершённой транзакцией. Вне транзакции
            // now() == statement_timestamp(); расхождение закрывает грязное соединение.
            .before_acquire(|conn, _meta| {
                Box::pin(async move {
                    let is_clean_idle: bool =
                        sqlx::query_scalar("SELECT now() = statement_timestamp()")
                            .fetch_one(&mut *conn)
                            .await?;
                    Ok(is_clean_idle)
                })
            })
            .connect_with(connect_opts)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        Ok(pool)
    }
}
```

```rust
// crates/aifina-rs/crates/aifina-store-pg/src/token_bucket.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Непереопределяемые потолки Noisy Neighbor Shield на Shared Pod (ADR-010, P2.1 §3)
pub const HARD_MAX_CONCURRENT_OLTP_PER_ORG: usize = 4;
pub const HARD_MAX_WAIT_MS_PER_ORG: u64 = 1_500;

pub struct PerOrgTokenBucket {
    buckets: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl Default for PerOrgTokenBucket {
    fn default() -> Self {
        Self { buckets: Mutex::new(HashMap::new()) }
    }
}

impl PerOrgTokenBucket {
    /// Запрашиваемый лимит и таймаут жёстко зажаты сверху (caller не может поднять потолок > 4 / > 1500ms)
    pub async fn acquire_shared_pod_slot(
        &self,
        org_id: &str,
        requested_wait_ms: u64,
    ) -> Result<OwnedSemaphorePermit, crate::pool_factory::PgStoreError> {
        let sem = {
            let mut guard = self
                .buckets
                .lock()
                .map_err(|_| crate::pool_factory::PgStoreError::Backend("mutex poisoned".into()))?;
            Arc::clone(
                guard
                    .entry(org_id.to_owned())
                    .or_insert_with(|| Arc::new(Semaphore::new(HARD_MAX_CONCURRENT_OLTP_PER_ORG))),
            )
        };
        let capped_wait = Duration::from_millis(requested_wait_ms.min(HARD_MAX_WAIT_MS_PER_ORG));
        match tokio::time::timeout(capped_wait, sem.acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(crate::pool_factory::PgStoreError::OrgRateLimited),
        }
    }
}
```

### 2.4. Dual-DB `UnitOfWork`, `t07_safe_chunk_rows(cols)`, `sea-query = 1.0.2` и PG 19 `T14` (`ON CONFLICT DO SELECT FOR UPDATE`)

```rust
// crates/aifina-rs/crates/aifina-ports/src/uow.rs (0 axum / sqlx / rusqlite / tokio)
use std::future::Future;

/// Единый расчёт безопасного чанка под T07 (DDL 00 §1.2, v2/05 §3):
/// строго <= 500 строк И <= 16_000 bind-параметров (запас > 16_766 до потолка SQLite 32_766 и PG 65_535).
#[inline]
pub const fn t07_safe_chunk_rows(cols_per_row: usize) -> usize {
    assert!(cols_per_row > 0, "cols_per_row must be > 0");
    const HARD_ROW_CAP: usize = 500;
    const SAFE_PARAM_BUDGET: usize = 16_000;
    let by_params = SAFE_PARAM_BUDGET / cols_per_row;
    if by_params == 0 {
        1
    } else if by_params < HARD_ROW_CAP {
        by_params
    } else {
        HARD_ROW_CAP
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotentClaimOutcome {
    ClaimedFresh,
    AlreadyCompleted { cached_response_jcs: String },
    AlreadyInProgress,
}

#[derive(Debug, Clone)]
pub struct TenantPrologueCtx {
    pub tenant_id: String,             // ten_01J...
    pub org_id: String,                // org_01J...
    pub actor_id: String,              // usr_01J...
    pub active_persona: String,        // builtin.owner | lead_accountant | external_auditor | ...
    pub visible_direction_ids: String, // "*" или CSV "dir_...,dir_..."
    pub read_sensitive: bool,
    pub sandbox: bool,
    pub placement_epoch: i64,
}

pub trait UnitOfWork: Send + Sync {
    type Tx<'tx>: StorageTx + Send
    where
        Self: 'tx;

    fn begin_write<'a>(
        &'a self,
        ctx: &'a TenantPrologueCtx,
    ) -> impl Future<Output = Result<Self::Tx<'a>, String>> + Send + 'a;

    fn begin_read<'a>(
        &'a self,
        ctx: &'a TenantPrologueCtx,
    ) -> impl Future<Output = Result<Self::Tx<'a>, String>> + Send + 'a;
}

pub trait StorageTx {
    fn claim_idempotency_key(
        &mut self,
        idempotency_key: &str,
        command_type: &str,
        payload_sha256: &str,
    ) -> impl Future<Output = Result<IdempotentClaimOutcome, String>> + Send;

    fn commit(self) -> impl Future<Output = Result<(), String>> + Send;
    fn rollback(self) -> impl Future<Output = Result<(), String>> + Send;
}
```

```rust
// crates/aifina-rs/crates/aifina-store-pg/src/outbox.rs — PG 19 T14 + sea-query 1.0.2 dynamic filter
use sea_query::{Expr, Iden, Order, PostgresQueryBuilder, Query};
use sea_query_sqlx::SqlxBinder;
use sqlx::{AssertSqlSafe, PgConnection, Row};
use crate::pool_factory::PgStoreError;

/// PG 19 нативный T14: ON CONFLICT DO SELECT FOR UPDATE RETURNING ..., (OLD.idempotency_key IS NULL) AS is_new.
/// ВАЖНО:
/// 1) Роли `axioma_app` на `cmd_receipt` требуется INSERT + SELECT + колоночный UPDATE (status, result_json)
///    и симметричные SELECT + UPDATE политики RLS! На чистых WORM-таблицах (без UPDATE) — DO SELECT без FOR UPDATE.
/// 2) Входные батчи обязаны дедуплицироваться до INSERT (в PG 19 дубль ключа в одном INSERT возвращает 2 строки).
/// 3) BEFORE INSERT триггеры срабатывают и при конфликте -> они обязаны быть чистыми (без побочных эффектов).
pub async fn claim_cmd_receipt_pg19(
    conn: &mut PgConnection,
    org_id: &str,
    idempotency_key: &str,
    command_type: &str,
    payload_sha256: &str,
) -> Result<(bool, String, String, Option<String>), PgStoreError> {
    let row = sqlx::query(
        "INSERT INTO public.cmd_receipt \
             (org_id, idempotency_key, command_type, payload_sha256, status, result_json) \
         VALUES ($1, $2, $3, $4, 'IN_PROGRESS', NULL) \
         ON CONFLICT (org_id, idempotency_key) DO SELECT FOR UPDATE \
         RETURNING status, payload_sha256, result_json, \
                   (OLD.idempotency_key IS NULL) AS is_new;",
    )
    .bind(org_id)
    .bind(idempotency_key)
    .bind(command_type)
    .bind(payload_sha256)
    .fetch_one(conn)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    let is_new: bool = row.get("is_new");
    let stored_hash: String = row.get("payload_sha256");
    if !is_new && stored_hash != payload_sha256 {
        return Err(PgStoreError::IdempotencyPayloadMismatch);
    }
    Ok((is_new, row.get("status"), stored_hash, row.get("result_json")))
}

#[derive(Iden)]
enum SysOutbox {
    Table,
    OrgId,
    EventId,
    Topic,
    Status,
    PayloadJcs,
    CreatedAtMs,
}

/// Пример динамического фильтра на sea-query = "1.0.2" с обязательным tie-breaker ORDER BY (T05)
pub async fn list_pending_outbox_dynamic(
    conn: &mut PgConnection,
    org_id: &str,
    topic_filter: Option<&str>,
    after_event_id: Option<&str>,
    limit: u64,
) -> Result<Vec<(String, String)>, PgStoreError> {
    let mut q = Query::select();
    q.columns([SysOutbox::EventId, SysOutbox::PayloadJcs])
        .from(SysOutbox::Table)
        .and_where(Expr::col(SysOutbox::OrgId).eq(org_id))
        .and_where(Expr::col(SysOutbox::Status).eq("PENDING"));

    if let Some(topic) = topic_filter {
        q.and_where(Expr::col(SysOutbox::Topic).eq(topic));
    }
    if let Some(cursor) = after_event_id {
        q.and_where(Expr::col(SysOutbox::EventId).gt(cursor));
    }
    // T05: явный уникальный tie-breaker по PrefixedUlid COLLATE "C"
    q.order_by(SysOutbox::EventId, Order::Asc)
        .limit(limit.min(500));

    let (sql, values) = q.build_sqlx(PostgresQueryBuilder);
    let rows = sqlx::query_with(AssertSqlSafe(sql), values)
        .fetch_all(conn)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    Ok(rows
        .into_iter()
        .map(|r| (r.get::<String, _>(0), r.get::<String, _>(1)))
        .collect())
}
```

#### Топ-уровневый `WAIT FOR LSN` на RO-пуле (с фолбэком на Primary)

```rust
// crates/aifina-rs/crates/aifina-store-pg/src/placement_router.rs (фрагмент RO-маршрутизации)
pub async fn acquire_consistent_ro_or_primary(
    ro_pool: &PgPool,
    rw_pool: &PgPool,
    min_commit_lsn: Option<&str>,
    timeout_ms: u32, // 500ms для OLTP read-after-write, 150ms для аналитического standby_ro_pool
) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, PgStoreError> {
    if let Some(lsn) = min_commit_lsn {
        // Валидация формата pg_lsn (^[0-9A-Fa-f]{1,8}/[0-9A-Fa-f]{1,8}$) перед подстановкой
        let valid_lsn = lsn.split_once('/').is_some_and(|(hi, lo)| {
            (1..=8).contains(&hi.len())
                && (1..=8).contains(&lo.len())
                && hi.bytes().all(|b| b.is_ascii_hexdigit())
                && lo.bytes().all(|b| b.is_ascii_hexdigit())
        });
        if valid_lsn
            && let Ok(mut ro_conn) = ro_pool.acquire().await
        {
            // СТРОГО top-level команда ДО BEGIN (PG 19 WAIT FOR LSN запрещён внутри транзакции)
            let wait_sql = format!(
                "WAIT FOR LSN '{lsn}' WITH (MODE 'standby_replay', TIMEOUT '{timeout_ms}ms', NO_THROW);"
            );
            let status: Result<String, _> = sqlx::query_scalar(AssertSqlSafe(wait_sql))
                .fetch_one(&mut *ro_conn)
                .await;
            if matches!(status.as_deref(), Ok("success")) {
                return Ok(ro_conn);
            }
            // Любой статус != 'success' ('timeout' / 'not in recovery') -> прозрачный fallback на primary
        }
    }
    rw_pool
        .acquire()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Количественные границы и бенчмарк-параметры PG 19 / T07 / T14

| Параметр | Значение / инвариант | Обоснование |
| --- | --- | --- |
| **PG 19 `ON CONFLICT DO SELECT` (T14)** | `~69 000 ops/s`, `1× WAL` (против `~36 000 ops/s` и `60× WAL` у фиктивного `DO UPDATE`) | Не порождает мёртвых кортежей и не срабатывает на WORM `BEFORE UPDATE` триггерах. |
| **Безопасный чанк `t07_safe_chunk_rows(cols)`** | `min(500, 16_000 / cols)` (`cols <= 32` -> `500` строк; `cols = 64` -> `250` строк) | Жёсткий потолок SQLite `32 766` и PG `65 535`; нормативный бюджет `<= 16 000` параметров (`v2/05 §3`, `DDL 00 §1.2`). |
| **Shared Pod capacity (`AffinityAllocator`)** | `<= 4 000` организаций, `<= 150 000 000` строк, `PerOrgTokenBucket <= 4` OLTP tx (`<= 1500 ms` wait) | Предотвращает шумного соседа и гарантирует `< 30 ms` для соседнего тенанта. |
| **4 триггера автоэвакуации (`Shared -> Dedicated`)** | `approx_fin_lines >= 5_000_000` OR `approx_storage_bytes >= 15 GiB (16_106_127_360)` OR `sustained_write_tps_15m > 30` OR `tier_plan IN ('PRO','HOLDING','ENTERPRISE')` | `Holding Affinity` всегда держит все ЮЛ холдинга + `VIRTUAL_ELIMINATION` в одном `aifina_acc_<hex>`. |
| **PG 19 `REPACK (CONCURRENTLY)`** | Только через `aifina_migrator` (`Direct TCP :5432`) и **строго по дочерним партициям** (не по родительской таблице) | Исключает отказ на партиционированных родителях и потерю MVCC-видимости для долгих снапшотов (`v2/05 §5.1`). |
| **Том PG 19 Docker** | `PGDATA=/var/lib/postgresql/19/docker` (mount `/var/lib/postgresql`, НЕ `/var/lib/postgresql/data`) | Официальный макет томов PG 19 + `default_toast_compression = lz4`, `jit = off`, `wal_writer_delay = 10ms`, `wal_writer_flush_after = 0`. |

### 3.2. Закрываемые баги и CVE PG 19 / `sqlx 0.9` / Odyssey 1.3+

1. **`sqlx 0.9` cancellation race (#4423):** отмена Tokio-задачи посреди `Pool::begin_with` возвращает соединение с открытой транзакцией -> `PgPoolOptions::before_acquire` проверяет `SELECT now() = statement_timestamp()` и отбрасывает грязное соединение.
2. **Yandex Odyssey `maintain_params` & `#1623`:** по умолчанию Odyssey переносит клиентские параметры между серверными соединениями -> `maintain_params no` + `pool_smart_discard yes` + `pool_reserve_prepared_statement yes` + клиентский `statement_cache_capacity(128)`.
3. **PG 19.0 `CVE-2026-120145` / `CVE-2026-16237`:** кластер обязан быть `>= PostgreSQL 19.0 GA`, где RLS `USING` проверяется строго ДО пользовательского `WHERE` внутри `ON CONFLICT DO SELECT/UPDATE`.
4. **PG 19.0 `WAIT FOR LSN` 8 KiB WAL page-boundary bug (исправлен в 19.1):** нормализация через `axioma.wal_insert_end_lsn()` + `wal_writer_delay = '10ms'`, `wal_writer_flush_after = 0`.
5. **`RUSTSEC-2026-0543` (`chrono`) & конфликт `links = "sqlite3"`:** `sqlx` подключается строго с `default-features = false` без `chrono` и без `sqlite`.

### 3.3. Коды ошибок RFC 9457 (`ProblemDetails` + `hint`)

| `type` (`urn:aifina:problem:*`) | `code` | HTTP | Причина и `hint` |
| --- | --- | --- | --- |
| `urn:aifina:problem:infra:rate-limited` | `aifina.infra.rate_limited` | `429` | Превышен потолок `PerOrgTokenBucket` (`> 4` OLTP tx на Shared Pod свыше `1500 ms`). Заголовок `Retry-After: 1`. `hint`: «Снизьте параллелизм запросов или переведите пакетные операции в фоновую очередь». |
| `urn:aifina:problem:idempotency:fingerprint-mismatch` | `aifina.idempotency.fingerprint_mismatch` | `409` | Повтор `Idempotency-Key` с другим `payload_sha256` в PG 19 T14 `cmd_receipt`. `hint`: «Сгенерируйте новый Idempotency-Key для изменённой полезной нагрузки». |
| `urn:aifina:problem:sys:placement-fenced` | `aifina.sys.placement_fenced` | `503` / retry | `SQLSTATE 55000` (`AXIOMA_PLACEMENT_FENCED`): устаревшая `placement_epoch`. `hint`: «Сбросьте кэш маршрута в PlacementRouter и повторите запрос на новом поде». |
| `urn:aifina:problem:infra:migrations-forbidden` | `aifina.infra.migrations_forbidden` | `500` | Попытка открыть runtime/worker пул с `enable_migrations = true`. `hint`: «Запускайте DDL-миграции только через CLI-координатор под ролью aifina_migrator на :5432». |

---

## 4. Матрица верификации и тестов

| Тест-функция / файл | Проверяемый сценарий | Ожидаемый ассерт |
| --- | --- | --- |
| `control_plane_ddl_and_affinity::roles_are_nobypassrls_and_nosuperuser` | Запрос `pg_roles` и `pg_db_role_setting` | Все 9 ролей: `rolsuper = false`, `rolbypassrls = false`; `aifina_owner`/`axioma_ledger_guard`/`aifina_cp_owner`: `rolcanlogin = false`; точные таймауты `Noisy Neighbor Shield` на `aifina_runtime`/`aifina_worker` |
| `control_plane_ddl_and_affinity::cp_11_tables_and_epoch_checks` | Накатка `0001_aifina_cp_roles_and_11_tables.sql` | Все 11 таблиц `aifina_cp`, `CHECK (target_epoch = source_epoch + 1)`, `UNIQUE` одного `ACTIVE` гранта на `org_id`, запрет прямого `UPDATE (placement_epoch)` под `aifina_cp_runtime` |
| `control_plane_ddl_and_affinity::proptest_affinity_allocator_300_cases` | `>= 300` прогонов генерации холдингов `L1` и бухфирм `L0` | Все ЮЛ холдинга + `VIRTUAL_ELIMINATION` на одном `aifina_acc_<hex>`; Shared Pod `<= 4000` орг. / `150M` строк; каждый из 4 порогов зажигает `EvacuationTrigger` |
| `control_plane_ddl_and_affinity::sqlx_4423_cancel_race_and_t14_idempotency` | Отмена future посреди `begin_with` + повтор `Idempotency-Key` (одинаковый и мутированный payload) | `before_acquire` закрывает грязное соединение (`pg_stat_activity` `0` `idle in transaction`); T14 возвращает `is_new = false` без 2-го выполнения, мутация -> `409` |
| `control_plane_ddl_and_affinity::t07_chunk_batch_2500_rows_40_cols` | Пакетная вставка `2 500` строк × `40` колонок через `sea-query 1.0.2` | `t07_safe_chunk_rows(40) == 400` (`16_000` параметров), `7` чанков без ошибки превышения лимита параметров |
| `placement_router_and_noisy_neighbor_e2e::noisy_neighbor_429_and_neighbor_under_30ms` | Живой `Axum 0.8`: 20 медленных HTTP-запросов `Org_A` + параллельный запрос `Org_B` | Ровно `4` активных tx у `Org_A`, остальные `429 aifina.infra.rate_limited` + `Retry-After: 1` после `<= 1500 ms`; `Org_B` -> `200 OK < 30 ms` |
| `placement_router_and_noisy_neighbor_e2e::wait_for_lsn_read_after_write_and_fallback` | Мутация через `CommandBus` -> `wal_insert_end_lsn()` -> RO-чтение на отстающем стендбае | `WAIT FOR LSN ... NO_THROW` -> при `timeout` прозрачный fallback на `primary`, `0` stale-read |

### Команды приёмки

```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
! grep -rnE '\b(SUPERUSER|BYPASSRLS|postgres_fdw|dblink)\b' infra crates/aifina-rs/crates
! grep -rnE 'enable_migrations[[:space:]]*[:=][[:space:]]*true' crates/aifina-rs/crates/aifina-server crates/aifina-rs/crates/aifina-api
grep -q 'maintain_params no' infra/odyssey/odyssey.conf
grep -q 'pool_smart_discard yes' infra/odyssey/odyssey.conf
grep -q 'pool_reserve_prepared_statement yes' infra/odyssey/odyssey.conf
grep -q 'PGDATA=/var/lib/postgresql/19/docker' infra/pg19/docker-compose.tiered-pg19.yml

cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-store-pg -p aifina-org -p aifina-api -p aifina-server --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo test --manifest-path "$MANIFEST" -p aifina-store-pg -p aifina-org
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- -p aifina-api --test placement_router_and_noisy_neighbor_e2e
```
