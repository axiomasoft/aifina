# P2.3 · Материал #23 — Accounting-Safe Offline Sync (`<= 400 LOC`), CAS Range и Online ModeMigration (`<= 4 s`, Merkle JCS-BLAKE3, `seal.jcs`)

> **Карточка задачи:** [`P2.3-online-mode-migration-4s-cutover-and-authority-fence.md`](../../P2.3-online-mode-migration-4s-cutover-and-authority-fence.md)
> **Нормативные спецификации:** [`v2/05 §4`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`v2/01 §3 #15, §4.1`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`DDL 00 §1.2, §3.2`](../../../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Назначение:** Полный механический чертёж протокола **Command-Based Outbox + Monotonic Delta-Pull** (`<= 400 LOC`), возобновляемого CAS (`HEAD`/`PATCH` `1 MiB` + `axum-range = "1.0.0"` `HTTP 206/416`), двухфазного **Online ModeMigration** (`Standalone ↔ Cloud`, `0 ms` read pause, `<= 4 s` write freeze с `statement_timeout = 3500ms` / авто-откатом `3800ms`), Merkle `BLAKE3` по ULID-бакетам поверх RFC 8785 JCS со строковыми `i64` и внешнего крипто-анкера `RuntimeAuthority` (`seal.jcs` Ed25519 + `ClaimDisasterRecoveryWriterCommand`).

---

## 1. Карта файлов, крейтов и точных пинов

| Путь в `/home/vostrikov/projects/aifina` | Роль в `P2.3 §2 Locked Write Set` |
| --- | --- |
| `crates/aifina-rs/crates/aifina-store-pg/sql/0002_org_local_epoch_cdc_and_runtime_lineage.sql` | PG 19 таблицы `sys_org_local_epoch`, `sys_migration_cdc_log`, `sys_runtime_lineage`, `sys_tenant_sync_seq`, `sync_entity_changelog`, триггер `axioma.assert_write_admission` + парный `FORCE RLS` |
| `crates/aifina-rs/crates/aifina-store-sqlite/sql/0002_org_local_epoch_cdc_and_runtime_lineage.sql` | Паритетный SQLite `STRICT` DDL (0 `AUTOINCREMENT` — `L04`), `sync_outbox`, `sync_inbox`, `sync_cursor`, `cas_upload_queue`, `sync_conflict_archive`, триггер неизменяемости `origin_lineage_id` |
| `crates/aifina-rs/crates/aifina-store-pg/src/sync/delta_pull_and_outbox.rs` | Ядро Offline Sync (`<= 400 LOC`): пер-тенантный `sys_tenant_sync_seq`, курсор `(server_commit_seq, id)` `LIMIT 500`, PG 19 T14 `ON CONFLICT DO SELECT FOR UPDATE`, матрица `Cloud-Offline`, CAS `HEAD`/`PATCH` `1 MiB` + `axum-range = "1.0.0"` |
| `crates/aifina-rs/crates/aifina-store-pg/src/migration/mode_migration_orchestrator.rs` | Оркестратор 5 направлений (`SHARED_TO_DEDICATED`, `DEDICATED_TO_SHARED`, `CLOUD_TO_ONPREM`, `ONPREM_TO_CLOUD`, `STANDALONE_TO_CLOUD`): Merkle `BLAKE3` + JCS (`serde_json_canonicalizer = "=0.4.1"`), Write Freeze `statement_timeout=3500ms` / авто-откат `3800ms` / предохранитель `5000ms` |
| `crates/aifina-rs/crates/aifina-store-pg/src/authority/{runtime_lineage,runtime_authority_guard,cp_authority_issuer,server_seal_file_anchor}.rs` | `RuntimeAuthorityTokenV1` (Ed25519 + JCS, `TTL <= 180 s`), `ExternalEffectIdempotencyKey`, `ClaimDisasterRecoveryWriterCommand`, `cp_runtime_authority_ledger`, `/var/lib/aifina-authority/seal.jcs` |
| `crates/aifina-rs/crates/aifina-store-sqlite/src/{migration_cdc,local_authority_anchor}.rs` | Экспорт/импорт чанков `<= 500` строк (`T07`), Desktop OS Keychain анкер `aifina.lineage.<lineage_id>` + `ClaimDisasterRecoveryWriterCommand` |
| `crates/aifina-rs/crates/aifina-api/src/middleware/fenced_write_retry.rs` | Перехват `SQLSTATE 55000` (`AXIOMA_PLACEMENT_FENCED`), удержание идемпотентной команды `<= 4500 ms` с опросом `PlacementRouter` каждые `150 ms` |
| `crates/aifina-rs/crates/aifina-store-pg/tests/online_mode_migration_cutover.rs` | Живой `Axum 0.8` E2E: `10 000` строк, `0 ms` read pause, `fence_duration_ms <= 4000 ms`, откат при зависании `> 3800/5000 ms` |
| `crates/aifina-rs/crates/aifina-api/tests/pitr_split_brain_and_cloned_db_fence_e2e.rs` | Chaos PITR Split-Brain PC A -> PC B: `423 aifina.sys.fenced_reconciliation`, `SENT_EXTERNAL_RECONCILED` (`0` дублей), `409 WRITER_SUPERSEDED_BY_RECOVERY` |

**Пины зависимостей (`Cargo.workspace.toml`):** `serde_json_canonicalizer = "=0.4.1"`, `blake3 = "1.5"` (или `>= 1.5`), `ed25519-dalek = "2.1"`, `axum-range = "1.0.0"`, `sqlx = "0.9.1"` (без `chrono`), `rusqlite = "=0.43.0"`, `jiff = "0.2"`.

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. SQL-схема Offline Sync (`sys_tenant_sync_seq`, `sync_entity_changelog`, `sync_outbox`, `sync_inbox`, `sync_cursor`, `cas_upload_queue`)

> **Почему пер-тенантный `sys_tenant_sync_seq` вместо глобального `pg_snapshot_xmin` (`v2/05 §4.1`):** обычные `BIGSERIAL` коммитятся out-of-order, а глобальный `pg_snapshot_xmin` вызывает cross-tenant head-of-line blocking при длинной транзакции у соседа. Инкремент `sys_tenant_sync_seq` на **самом финальном шаге `TenantTx`** держит строковую блокировку тенанта доли миллисекунды и гарантирует строгую монотонность `server_commit_seq` в порядке коммитов внутри одного `org_id`.

```sql
-- =============================================================================
-- 1. PG 19 (crates/aifina-store-pg/sql/0002_org_local_epoch_cdc_and_runtime_lineage.sql)
-- =============================================================================
CREATE TABLE public.sys_tenant_sync_seq (
    org_id          TEXT COLLATE "C" PRIMARY KEY,
    last_commit_seq BIGINT NOT NULL DEFAULT 0 CHECK (last_commit_seq >= 0)
);
CALL axioma.install_paired_force_rls('public', 'sys_tenant_sync_seq', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

CREATE TABLE public.sync_entity_changelog (
    org_id            TEXT COLLATE "C" NOT NULL,
    entity_table      TEXT COLLATE "C" NOT NULL,
    id                TEXT COLLATE "C" NOT NULL,
    server_commit_seq BIGINT NOT NULL,
    op_kind           TEXT COLLATE "C" NOT NULL CHECK (op_kind IN ('UPSERT', 'SUPERSEDE', 'TOMBSTONE_DRAFT', 'POSTED_SEAL')),
    row_version       BIGINT NOT NULL CHECK (row_version >= 1),
    payload_jcs       TEXT COLLATE "C" NOT NULL CHECK (payload_jcs::jsonb IS NOT NULL),
    updated_at_ms     BIGINT NOT NULL,
    -- PK (org_id, id): PrefixedUlid глобально уникален (префикс = таблица), поэтому keyset-курсор (server_commit_seq, id)
    -- строго уникален; при PK (org_id, entity_table, id) два ряда с равным (seq, id) терялись бы на границе страницы.
    PRIMARY KEY (org_id, id)
);
CREATE INDEX idx_sync_entity_changelog_cursor
    ON public.sync_entity_changelog (org_id, server_commit_seq ASC, id ASC);
CALL axioma.install_paired_force_rls('public', 'sync_entity_changelog', 'org_id', NULL, NULL, FALSE, FALSE, FALSE);

-- Финальный шаг каждого пишущего TenantTx (строго после всех доменных записей, непосредственно перед COMMIT):
--   1) seq := bump_tenant_sync_seq(org_id)  -- строковая блокировка до COMMIT => порядок seq == порядок коммитов;
--   2) INSERT ... ON CONFLICT (org_id, id) DO UPDATE в sync_entity_changelog для всех затронутых сущностей с server_commit_seq = seq;
--   3) COMMIT. Запрещено: ставить bump в начало транзакции (сериализация всех писателей организации
--      на всю длину транзакции) или брать seq из SEQUENCE/BIGSERIAL (out-of-order commit => пропуск дельт в Delta-Pull).
--   Писатели обязаны использовать READ COMMITTED (P2.2 TenantTx): ON CONFLICT DO UPDATE перечитывает
--   закоммиченное значение (EvalPlanQual); под REPEATABLE READ конкурентный bump даёт 40001.

-- =============================================================================
-- 2. SQLite 3.54 STRICT (crates/aifina-store-sqlite/sql/0002_...sql, 0 AUTOINCREMENT!)
-- =============================================================================
CREATE TABLE sync_cursor (
    org_id               TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    mode                 TEXT NOT NULL CHECK (mode IN ('STANDALONE', 'CLOUD_REPLICA', 'READ_ONLY_FENCED')),
    placement_epoch      INTEGER NOT NULL CHECK (placement_epoch >= 1),
    writer_epoch         INTEGER NOT NULL DEFAULT 1 CHECK (writer_epoch >= 1),
    server_commit_seq    INTEGER NOT NULL DEFAULT 0,
    last_entity_id       TEXT NOT NULL COLLATE BINARY DEFAULT '',
    last_synced_at_ms    INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE cas_upload_queue (
    org_id               TEXT NOT NULL COLLATE BINARY,
    blake3_hex           TEXT NOT NULL COLLATE BINARY,
    local_vault_relpath  TEXT NOT NULL,
    total_bytes          INTEGER NOT NULL CHECK (total_bytes >= 0),
    confirmed_offset     INTEGER NOT NULL DEFAULT 0 CHECK (confirmed_offset >= 0),
    mime_type            TEXT NOT NULL,
    status               TEXT NOT NULL CHECK (status IN ('PENDING', 'UPLOADING', 'UPLOADED', 'FAILED_QUARANTINE')),
    PRIMARY KEY (org_id, blake3_hex)
) STRICT;

CREATE TABLE sync_outbox (
    org_id                   TEXT NOT NULL COLLATE BINARY,
    outbox_seq               INTEGER NOT NULL,
    idempotency_key          TEXT NOT NULL COLLATE BINARY UNIQUE,
    command_type             TEXT NOT NULL CHECK (command_type IN (
                                 'UPSERT_DRAFT', 'DELETE_DRAFT', 'REQUEST_POST', 'UPSERT_REF_REQUEST'
                             )),
    target_entity_id         TEXT NOT NULL COLLATE BINARY,
    expected_lock_version    INTEGER,
    required_cas_digests     TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(required_cas_digests) = 1),
    command_payload_jcs      TEXT NOT NULL CHECK (json_valid(command_payload_jcs) = 1),
    payload_blake3           TEXT NOT NULL COLLATE BINARY,
    status                   TEXT NOT NULL CHECK (status IN (
                                 'QUEUED', 'AWAITING_CAS', 'IN_FLIGHT', 'ACKED', 'CONFLICT_FORKED', 'REJECTED_DOMAIN'
                             )),
    retry_count              INTEGER NOT NULL DEFAULT 0,
    last_error_code          TEXT,
    created_at_ms            INTEGER NOT NULL,
    PRIMARY KEY (org_id, outbox_seq)
) STRICT;

CREATE TABLE sync_inbox (
    org_id                   TEXT NOT NULL COLLATE BINARY,
    server_commit_seq        INTEGER NOT NULL,
    entity_table             TEXT NOT NULL COLLATE BINARY,
    entity_id                TEXT NOT NULL COLLATE BINARY,
    op_kind                  TEXT NOT NULL CHECK (op_kind IN ('UPSERT', 'SUPERSEDE', 'TOMBSTONE_DRAFT', 'POSTED_SEAL')),
    row_version              INTEGER NOT NULL,
    payload_jcs              TEXT NOT NULL CHECK (json_valid(payload_jcs) = 1),
    applied_at_ms            INTEGER NOT NULL,
    PRIMARY KEY (org_id, server_commit_seq, entity_table, entity_id)
) STRICT;

CREATE TABLE sync_conflict_archive (
    org_id                   TEXT NOT NULL COLLATE BINARY,
    conflict_id              TEXT NOT NULL COLLATE BINARY PRIMARY KEY,
    idempotency_key          TEXT NOT NULL COLLATE BINARY,
    target_entity_id         TEXT NOT NULL COLLATE BINARY,
    local_draft_jcs          TEXT NOT NULL CHECK (json_valid(local_draft_jcs) = 1),
    server_authoritative_jcs TEXT NOT NULL CHECK (json_valid(server_authoritative_jcs) = 1),
    forked_draft_id          TEXT COLLATE BINARY,
    resolved                 INTEGER NOT NULL DEFAULT 0 CHECK (resolved IN (0, 1)),
    detected_at_ms           INTEGER NOT NULL
) STRICT;
```

### 2.2. Ядро Delta-Pull + T14 Push + CAS Range (`delta_pull_and_outbox.rs`)

```rust
// crates/aifina-rs/crates/aifina-store-pg/src/sync/delta_pull_and_outbox.rs
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Row};

pub const DELTA_PULL_MAX_LIMIT: i64 = 500;
pub const CAS_CHUNK_BYTES: usize = 1_048_576; // 1 MiB

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullCursor {
    pub server_commit_seq: i64,
    pub last_entity_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaItem {
    pub server_commit_seq: i64,
    pub entity_table: String,
    pub id: String,
    pub op_kind: String,
    pub row_version: i64,
    pub payload_jcs: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaPage {
    pub items: Vec<DeltaItem>,
    pub next_cursor: PullCursor,
    pub has_more: bool,
}

/// Атомарный инкремент пер-тенантного счётчика в финале TenantTx
pub async fn bump_tenant_sync_seq(conn: &mut PgConnection, org_id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq) VALUES ($1, 1) \
         ON CONFLICT (org_id) DO UPDATE SET last_commit_seq = public.sys_tenant_sync_seq.last_commit_seq + 1 \
         RETURNING last_commit_seq;",
    )
    .bind(org_id)
    .fetch_one(conn)
    .await
}

/// Монотонный Delta-Pull по композитному курсору (server_commit_seq, id), LIMIT <= 500
pub async fn pull_tenant_deltas(
    conn: &mut PgConnection,
    org_id: &str,
    cursor: &PullCursor,
    limit: i64,
) -> Result<DeltaPage, sqlx::Error> {
    let capped = limit.clamp(1, DELTA_PULL_MAX_LIMIT);
    let rows = sqlx::query(
        "SELECT server_commit_seq, entity_table, id, op_kind, row_version, payload_jcs \
         FROM public.sync_entity_changelog \
         WHERE org_id = $1 \
           AND (server_commit_seq, id) > ($2, $3) \
         ORDER BY server_commit_seq ASC, id ASC \
         LIMIT $4;",
    )
    .bind(org_id)
    .bind(cursor.server_commit_seq)
    .bind(&cursor.last_entity_id)
    .bind(capped + 1)
    .fetch_all(conn)
    .await?;

    let has_more = (rows.len() as i64) > capped;
    let mut items = Vec::with_capacity(capped as usize);
    for r in rows.into_iter().take(capped as usize) {
        items.push(DeltaItem {
            server_commit_seq: r.get("server_commit_seq"),
            entity_table: r.get("entity_table"),
            id: r.get("id"),
            op_kind: r.get("op_kind"),
            row_version: r.get("row_version"),
            payload_jcs: r.get("payload_jcs"),
        });
    }
    let next_cursor = items.last().map_or_else(
        || cursor.clone(),
        |last| PullCursor {
            server_commit_seq: last.server_commit_seq,
            last_entity_id: last.id.clone(),
        },
    );
    Ok(DeltaPage { items, next_cursor, has_more })
}

/// Проверка заголовка X-Chunk-Blake3 перед записью чанка 1 MiB (инвариант: data-first fsync, receipt-second)
pub fn verify_cas_chunk_blake3(chunk: &[u8], expected_hex: &str) -> Result<(), &'static str> {
    if chunk.is_empty() || chunk.len() > CAS_CHUNK_BYTES {
        return Err("aifina.cas.invalid_chunk_size");
    }
    let actual = blake3::hash(chunk).to_hex();
    if actual.as_str() != expected_hex.to_ascii_lowercase() {
        return Err("aifina.cas.chunk_blake3_mismatch");
    }
    Ok(())
}
```

#### Контракт CAS HTTP (`aifina-api`, `axum-range = "1.0.0"`):
- **Выгрузка (Upload):**
  1. `HEAD /v1/cas/uploads/{upload_id}` -> `200 OK` + `Upload-Complete: true` (дедупликация по `BLAKE3`) либо `Upload-Offset: <bytes>`.
  2. `PATCH /v1/cas/uploads/{upload_id}` чанками по `1 MiB` с заголовками `Upload-Offset: <N>`, `Content-Range: bytes N-M/Total`, `X-Chunk-Blake3: <hex>`. Сервер сверяет `X-Chunk-Blake3`, пишет и делает `fsync` в `.part`-файл (**data-first, receipt-second**), затем обновляет `Upload-Offset`; на последнем чанке сверяет полный `BLAKE3` всего блоба перед атомарным `rename`.
- **Скачивание (Download):** `GET /v1/cas/{blob_id}` с `Range: bytes=<part_size>-` и `If-Range: "<blake3_hex>"` через **`axum-range = "1.0.0"`** (`HTTP 206 Partial Content` / `HTTP 416 Range Not Satisfiable`); клиент проверяет итоговый `BLAKE3` до атомарного `rename` в `LocalVaultCasAdapter`.

### 2.3. Двухфазная Merkle-сверка JCS + `BLAKE3` (`> 2^53` safe) и Online ModeMigration (`<= 4 s`)

```rust
// crates/aifina-rs/crates/aifina-store-pg/src/migration/mode_migration_orchestrator.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const CUTOVER_LOCK_TIMEOUT_MS: u64 = 1_500;
pub const CUTOVER_STATEMENT_TIMEOUT_MS: u64 = 3_500;
pub const CUTOVER_SOFT_ABORT_MS: u64 = 3_800;    // Гарантирует SLA <= 4_000 ms
pub const CUTOVER_HARD_WATCHDOG_MS: u64 = 5_000; // Абсолютный предохранитель (P2.3 §3)
pub const CATCHUP_TAIL_MAX_ROWS: usize = 500;

/// Каноническое хэширование строки таблицы по RFC 8785 JCS (serde_json_canonicalizer =0.4.1) + BLAKE3.
/// КРИТИЧНО: ВСЕ i64-поля (minor units, timestamp_ms, epochs) обязаны быть сериализованы как
/// десятичные ASCII-строки ДО передачи в JCS, иначе IEEE-754 f64 (ryu-js) испортит |v| > 2^53 - 1!
/// Инвариант проверяется fail-closed: любой Value::Number в дереве -> Err (BOOLEAN/NULL/String/Array/Object допустимы).
pub fn hash_canonical_row_blake3(
    table_name: &str,
    row_with_stringified_i64: &serde_json::Value,
) -> Result<[u8; 32], String> {
    fn reject_numbers(v: &serde_json::Value) -> Result<(), String> {
        match v {
            serde_json::Value::Number(n) => Err(format!("raw JSON number {n} forbidden: stringify i64 before JCS")),
            serde_json::Value::Array(a) => a.iter().try_for_each(reject_numbers),
            serde_json::Value::Object(o) => o.values().try_for_each(reject_numbers),
            _ => Ok(()),
        }
    }
    reject_numbers(row_with_stringified_i64)?;
    let jcs_bytes = serde_json_canonicalizer::to_vec(row_with_stringified_i64)
        .map_err(|e| format!("jcs canonicalization failed: {e}"))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"aifina:jcs-v1:");
    hasher.update(table_name.as_bytes());
    hasher.update(b"\0");
    hasher.update(&jcs_bytes);
    Ok(*hasher.finalize().as_bytes())
}

/// Детерминированный ключ бакета: первые 6 символов ULID ПОСЛЕ '_' (префикс 3 ИЛИ 4 буквы!).
/// SQL-эквивалент для серверной группировки: PG `substr(id, strpos(id, '_') + 1, 6)`, SQLite `substr(id, instr(id, '_') + 1, 6)`;
/// фиксированный `substr(id, 5, 6)` для 4-буквенных префиксов даёт другие бакеты -> ложное расхождение Merkle.
pub fn ulid_bucket_key(prefixed_ulid: &str) -> &str {
    let suffix = prefixed_ulid.split_once('_').map_or(prefixed_ulid, |(_, u)| u);
    let end = suffix.len().min(6);
    &suffix[..end]
}

/// Двухфазное Merkle-дерево ULID-бакетов + O(1) инкрементальный XOR-хэш таблицы H_table
#[derive(Debug, Default, Clone)]
pub struct TableMerkleVerifier {
    pub table_name: String,
    pub bucket_digests: BTreeMap<String, [u8; 32]>,
    pub xor_digest: [u8; 32],
}

impl TableMerkleVerifier {
    /// `sorted_row_hashes` обязаны быть отсортированы по байтам самих 32-байтовых хэшей (`sort_unstable()`),
    /// а НЕ в порядке выдачи СУБД — иначе порядок скана PG/SQLite даёт разные корни при равных данных.
    pub fn recompute_bucket(
        &mut self,
        bucket_key: &str,
        sorted_row_hashes: &[[u8; 32]],
    ) {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"aifina:bucket-v1:");
        hasher.update(self.table_name.as_bytes());
        hasher.update(b":");
        hasher.update(bucket_key.as_bytes());
        for h in sorted_row_hashes {
            hasher.update(h);
        }
        self.bucket_digests.insert(bucket_key.to_owned(), *hasher.finalize().as_bytes());
    }

    pub fn xor_toggle_row(&mut self, row_hash: &[u8; 32]) {
        for (acc, b) in self.xor_digest.iter_mut().zip(row_hash.iter()) {
            *acc ^= *b;
        }
    }

    pub fn root_blake3(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"aifina:table-root-v1:");
        hasher.update(self.table_name.as_bytes());
        for (k, v) in &self.bucket_digests {
            hasher.update(k.as_bytes());
            hasher.update(v);
        }
        *hasher.finalize().as_bytes()
    }
}

/// Проверка бюджета окна заморозки: при >= 3800ms запускается линейный откат БЕЗ split-brain
pub fn check_cutover_deadline(freeze_started: Instant) -> Result<Duration, Duration> {
    let elapsed = freeze_started.elapsed();
    if elapsed >= Duration::from_millis(CUTOVER_SOFT_ABORT_MS) {
        Err(elapsed)
    } else {
        Ok(elapsed)
    }
}
```

#### Протокол 4 фаз Online ModeMigration (`SQLite ↔ PG 19`, `0 ms` read pause):
1. **`SEEDING` (0 ms pause):** включить `sys_org_local_epoch.cdc_capture_on = TRUE`; снять срез (`VACUUM INTO` в SQLite / `BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY` + пролог `TenantTx` + `COPY (SELECT ...) TO STDOUT (FORMAT csv)` в PG 19 — под `FORCE RLS` без GUC срез пуст); заливка в PG-приёмник — **только многострочными `INSERT ... VALUES` чанками `t07_safe_chunk_rows(cols)`** (PostgreSQL отвергает `COPY ... FROM` для таблиц, на которые действует RLS, а `FORCE RLS` распространяется и на владельца — `copy_in_raw` здесь запрещён) под `aifina_migrator` + `SET LOCAL session_replication_role = replica` (`P2.3 §3.1`); залить в топологическом DAG-порядке (`sys_* -> ref_* -> fin_entry_seal -> fin_journal_entry -> fin_journal_line -> tax_*`) чанками `t07_safe_chunk_rows(cols)` и предрассчитать `TableMerkleVerifier` исторических ULID-бакетов.
2. **`CDC_CATCHUP` (0 ms pause):** итеративно догонять `sys_migration_cdc_log` батчами `WHERE applied_at IS NULL ORDER BY cdc_seq LIMIT 500` (не `cdc_seq > last` — PG-последовательности коммитятся out-of-order; порядок в пределах одного PK гарантирован строковой блокировкой), XOR-переключать `H_table` источника по `old_row_payload_jcs` / `row_payload_jcs` ровно один раз на `cdc_seq` и пересчитывать только грязные бакеты, пока хвост `<= 500` строк; отозвать токены внешних эффектов и дождаться завершения задач в `DISPATCHING`.
3. **`WRITE_FENCED_CUTOVER` (номинально `700–1000 ms`, SLA `<= 4000 ms`, `0 ms` read pause):**
   - `SET LOCAL lock_timeout = '1500ms'; SET LOCAL statement_timeout = '3500ms';`
   - `SELECT pg_advisory_xact_lock(hashtextextended('org:' || $1, 0));` (дожидается завершения всех пишущих `TenantTx`, держащих `pg_advisory_xact_lock_shared`, оставляя MVCC-чтение `100%` открытым), затем в той же короткой транзакции `UPDATE ... write_fence_state = 'DRAINING_FREEZE', write_fenced = TRUE` и **`COMMIT`** (дальнейшие писатели получают `55000` от statement-level триггера допуска вместо ожидания замка до конца cutover);
   - перенести финальный хвост `applied_at IS NULL` (`<= 500` строк), выполнить `PRAGMA foreign_key_check` (на SQLite), сверить `root_blake3()` грязных бакетов + `xor_digest` + `SUM(Dr) == SUM(Cr)` + `sys_doc_sequence` (`setval(max + 1)`).
4. **Единственная точка линеаризации (`placement_epoch + 1`) и запрет слепого отката:**
   - Атомарный `aifina_cp.cp_cas_placement(org_id, expected_epoch => N, target_pod_id => dst)` переводит `placement_epoch = N + 1`, источник навсегда в `MOVED_READ_ONLY`, целевой узел в `ACTIVE`, и атомарно записывает подписанный Ed25519 `seal.jcs` (`seal.jcs.tmp` -> `fsync(file)` -> `rename` -> `fsync(dir)`).
   - **Инвариант безопасности (0 split-brain):** если превышен порог `3800 ms` (или `5000 ms` watchdog) **до** отправки `cp_cas_placement`, заморозка снимается (`ABORTED_ROLLED_BACK`). После отправки `cp_cas_placement` снимать `write_fenced` на источнике по локальному таймеру **КАТЕГОРИЧЕСКИ ЗАПРЕЩЕНО** без повторного чтения `aifina_cp.cp_tenant_placement` и подтверждения, что `placement_epoch == N`!

### 2.4. `RuntimeAuthorityTokenV1`, `ExternalEffectIdempotencyKey` и `FencedWriteRetryLayer`

```rust
// crates/aifina-rs/crates/aifina-store-pg/src/authority/runtime_lineage.rs
#![forbid(unsafe_code)]

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey}; // verify_strict — инхерентный метод (0 unused `Verifier`)
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const RUNTIME_AUTHORITY_MAX_TTL_MS: i64 = 180_000; // Жёсткий потолок 180 s

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeAuthorityTokenPayloadV1 {
    pub version: String,               // "aifina.runtime_authority.v1"
    pub kid: String,
    pub org_id: String,
    pub pod_id: String,
    pub placement_epoch: String,       // i64 как десятичная строка для JCS
    pub origin_lineage_id: String,     // НЕИЗМЕНЯЕМЫЙ UUIDv4 генезиса БД
    pub lineage_id: String,            // Активный UUIDv4 текущего писателя
    pub expected_writer_epoch: String, // i64 строкой
    pub high_water_effect_seq: String, // i64 строкой
    pub issued_at_utc_ms: String,
    pub expires_at_utc_ms: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeAuthorityTokenV1 {
    pub payload: RuntimeAuthorityTokenPayloadV1,
    pub signature_ed25519_hex: String,
}

impl RuntimeAuthorityTokenV1 {
    pub fn sign(payload: RuntimeAuthorityTokenPayloadV1, key: &SigningKey) -> Result<Self, String> {
        let issued: i64 = payload.issued_at_utc_ms.parse().map_err(|_| "bad issued_at")?;
        let expires: i64 = payload.expires_at_utc_ms.parse().map_err(|_| "bad expires_at")?;
        if expires <= issued || (expires - issued) > RUNTIME_AUTHORITY_MAX_TTL_MS {
            return Err("TTL exceeds hard ceiling of 180_000 ms".into());
        }
        let jcs = serde_json_canonicalizer::to_vec(&payload).map_err(|e| e.to_string())?;
        let sig = key.sign(&jcs);
        Ok(Self {
            payload,
            signature_ed25519_hex: hex::encode(sig.to_bytes()),
        })
    }

    pub fn verify(&self, pubkey: &VerifyingKey, now_utc_ms: i64) -> Result<(), String> {
        let issued: i64 = self.payload.issued_at_utc_ms.parse().map_err(|_| "bad issued_at")?;
        let expires: i64 = self.payload.expires_at_utc_ms.parse().map_err(|_| "bad expires_at")?;
        if expires <= issued || (expires - issued) > RUNTIME_AUTHORITY_MAX_TTL_MS || now_utc_ms >= expires {
            return Err("authority token expired or TTL invalid".into());
        }
        let sig_bytes = hex::decode(&self.signature_ed25519_hex).map_err(|_| "bad sig hex")?;
        let sig = Signature::from_slice(&sig_bytes).map_err(|_| "bad ed25519 sig len")?;
        let jcs = serde_json_canonicalizer::to_vec(&self.payload).map_err(|e| e.to_string())?;
        pubkey.verify_strict(&jcs, &sig).map_err(|_| "ed25519 verification failed".into())
    }
}

/// Детерминированный ключ идемпотентности внешних шлюзов (Банк / 54-ФЗ / ЮЗЭДО / ТКС):
/// строго от НЕИЗМЕНЯЕМОГО `origin_lineage_id`, поэтому ротация `lineage_id` при DR на PC B
/// сохраняет ключ уже отправленных команд и исключает дублирование платежей!
pub fn external_effect_idempotency_key(origin_lineage_id: &str, org_id: &str, cmd_id: &str) -> String {
    let preimage = format!("{origin_lineage_id}:{org_id}:{cmd_id}");
    format!("{:x}", Sha256::digest(preimage.as_bytes()))
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Матрица допустимости операций (`Standalone` vs `Cloud-Offline` vs `Cloud-Online`)

| Операция | `Standalone` (`LocalAuthorityAnchor` `seal.jcs`) | `Cloud-Offline` (нет сети, авторитет PG 19) | `Cloud-Online` (PG 19 `TenantTx`) |
| --- | --- | --- | --- |
| Черновик `DRAFT` (`doc_number IS NULL`) | Разрешено (`LocalImmediateTx`) | **Разрешено:** локальный `DRAFT` + `sync_outbox` (`UPSERT_DRAFT`) | Разрешено (`CommandBus` + `T14`) |
| Фото/скан первички в CAS | Разрешено (`LocalVaultCasAdapter`) | **Разрешено:** `cas_upload_queue` (`PENDING`/`UPLOADING` до выгрузки; зависимая команда `sync_outbox` — `AWAITING_CAS`) | `HEAD` -> `PATCH` `1 MiB` -> `BLAKE3` |
| Заявка на справочник / чтение ОСВ | Разрешено локально | **Разрешено:** заявка в `sync_outbox`; ОСВ из кэша с меткой `server_commit_seq` | Разрешено + фоновый Delta-Pull |
| Фискальный номер `sys_doc_sequence` | Разрешено при валидном `seal.jcs` + `writer_epoch` | **ЗАПРЕЩЕНО (`409`)** | Строго на сервере в `TenantTx` |
| Проведение `POSTED` / `fin_entry_seal`, `REVERSE`, `CLOSE_PERIOD` | Разрешено при валидном `seal.jcs` + `writer_epoch` | **ЗАПРЕЩЕНО (`409`)** (только `REQUEST_POST` -> UI `PENDING_SERVER_POST`) | Строго на сервере (`axioma_ledger_guard`) |

- **Конфликты черновиков (0 LWW!):** при расхождении `optimistic_lock_version` сервер возвращает `CONFLICT_VERSION_MISMATCH` + актуальный снимок; клиент сохраняет серверную строку в основную таблицу, а локальные правки кладёт в `sync_conflict_archive` (`ACCEPT_SERVER` / `OVERWRITE_DRAFT` / `FORK_NEW_DRAFT`).

### 3.2. Бюджет окна заморозки Online ModeMigration (2M строк / ~1.2 ГБ, хвост `<= 500..2000` строк)

| Этап внутри Write Freeze (`SELECT` читатели: **0 мс паузы**) | AiFina 2-фазный Merkle (мс) | Наивный полный скан (мс) |
| --- | ---: | ---: |
| 1. Эксклюзивный `pg_advisory_xact_lock('org:' \|\| org_id)` + фенсинг | `50–60 ms` | `60 ms` |
| 2. Финализация SQLite WAL (`PRAGMA wal_checkpoint(TRUNCATE)`) | `120 ms` | `120 ms` |
| 3. Финальный догон хвоста (`<= 500` строк, чанки T07) | `250–390 ms` | `390 ms` |
| 4. Сверка JCS + `BLAKE3` только грязных ULID-бакетов + `H_table` + `SUM(Dr)==SUM(Cr)` | `50–450 ms` | `6 540 ms` (**FAIL SLA**) |
| 5. `cp_cas_placement (epoch + 1)` + Ed25519 `seal.jcs` + переключение роутера | `80–250 ms` | `80 ms` |
| **Итого Write Freeze** (`SLA <= 4 000 ms`, авто-откат `3 800 ms`, `FencedWriteRetryLayer <= 4 500 ms`) | **`700–1 000 ms`** | **`7 190 ms`** |

### 3.3. Коды ошибок RFC 9457 (`ProblemDetails` + `hint`)

| `type` (`urn:aifina:problem:*`) | `code` | HTTP | Причина и `hint` |
| --- | --- | --- | --- |
| `urn:aifina:problem:sync:offline-authority-required` | `aifina.sync.offline_authority_required` | `409` | Попытка присвоить фискальный номер, провести `POSTED`, сделать `REVERSE` или `CLOSE_PERIOD` в `Cloud-Offline`. `hint`: «Сохраните документ как черновик DRAFT и выполните проведение после восстановления связи с сервером». |
| `urn:aifina:problem:sync:version-conflict` | `aifina.sync.version_conflict` | `409` | Несовпадение `optimistic_lock_version` черновика. `hint`: «Сравните локальную копию в sync_conflict_archive с серверной версией и выберите ACCEPT_SERVER или FORK_NEW_DRAFT». |
| `urn:aifina:problem:sys:fenced-reconciliation` | `aifina.sys.fenced_reconciliation` | `423` | `CLONED_INSTANCE_READ_ONLY` или `FENCED_RECONCILIATION_MODE` после PITR/клонирования. `hint`: «Выполните ClaimDisasterRecoveryWriterCommand и сверку внешних квитанций перед возобновлением записи». |
| `urn:aifina:problem:sys:writer-superseded-by-recovery` | `aifina.sys.writer_superseded_by_recovery` | `409` | Старый «зомби»-узел PC A попытался продлить `RuntimeAuthorityTokenV1` или отправить эффект после DR-промоушена PC B. `hint`: «Узел аннулирован аварийным переключением; переподключите его как свежую реплику». |
| `urn:aifina:problem:cas:chunk-blake3-mismatch` | `aifina.cas.chunk_blake3_mismatch` | `422` | Порча 1+ байта чанка `PATCH` относительно `X-Chunk-Blake3` или итогового `BLAKE3`. `hint`: «Запросите текущий Upload-Offset через HEAD и повторите передачу чанка». |
| `urn:aifina:problem:migration:cutover-aborted` | `aifina.migration.cutover_aborted` | `503` | Расхождение `BLAKE3` на 1 байт или превышение порога `3800 ms` / `statement_timeout = 3500ms`. `hint`: «Переключение безопасно откачено без смены placement_epoch; проверьте сетевую задержку и повторите». |

---

## 4. Матрица верификации и тестов

| Тест-функция / файл | Инъекция / сценарий | Ожидаемый ассерт |
| --- | --- | --- |
| `online_mode_migration_cutover::shared_to_dedicated_and_standalone_to_cloud_10k_rows` | Живой `Axum 0.8` (`FencedWriteRetryLayer` + `CommandBus`), `10 000` строк, параллельные читатели каждые `25 ms` + идемпотентные писатели `POST` | `0` ошибок читателей (`0 ms` read pause), `fence_duration_ms <= 4000`, `0` потерь и `0` дублей проводок, `100%` совпадение `root_blake3()`, `H_table` и `SUM(Dr) == SUM(Cr)` |
| `online_mode_migration_cutover::cutover_timeout_3800ms_and_1byte_corruption_rollback` | Искусственная задержка целевого пода `> 3800 ms`; отдельным прогоном — инверсия 1 бита в `amount_minor` | Автооткат `ABORTED_ROLLED_BACK` без смены `placement_epoch` (после подтверждения `placement_epoch == N` в `cp_tenant_placement`); при порче 1 байта Merkle `BLAKE3` блокирует cutover |
| `online_mode_migration_cutover::jcs_i64_precision_above_2_pow_53` | Сумма `9_007_199_254_740_993` (`2^53 + 1`) vs `9_007_199_254_740_992` (`2^53`) | Строковая JCS-сериализация различает младший бит и возвращает разные `BLAKE3` |
| `online_mode_migration_cutover::offline_sync_t14_tcp_rst_and_cas_range_resume` | Обрыв TCP после `COMMIT` до HTTP 200; обрыв `PATCH` CAS на 60% + порча 1 байта; правка `DRAFT v2` офлайн при `POSTED v3` в облаке | T14 возвращает сохранённый ответ без дубля `sys_doc_sequence`; `X-Chunk-Blake3` отклоняет битый чанк, после `HEAD` докачка завершается; конфликт уходит в `sync_conflict_archive` (`0` LWW) |
| `online_mode_migration_cutover::cloud_offline_blocks_posting_and_fiscal_seq` | `sync_cursor.mode = 'CLOUD_REPLICA'` + попытка локального `POSTED` / `sys_doc_sequence` | Строгий отказ `409 aifina.sync.offline_authority_required` без мутации локальных регистров |
| `pitr_split_brain_and_cloned_db_fence_e2e::pitr_recovery_pc_a_to_pc_b_zero_duplicates` | `5` платежей/ЭДО на PC A (`seq = 5`) -> восстановление бэкапа (`seq = 2`, задачи `3..5` `QUEUED`) на PC B -> `ClaimDisasterRecoveryWriterCommand` -> оживший PC A | При открытии PC B в `CLONED_INSTANCE_READ_ONLY` (`423 aifina.sys.fenced_reconciliation`, `0` вызовов Банк/ЭДО); DR-промоушен находит `3..5` по `sha256(origin_lineage_id:org_id:cmd_id)` и помечает `SENT_EXTERNAL_RECONCILED` (`0` дублей, `RTO <= 30 s`, `RPO == 0`); PC A получает `409 WRITER_SUPERSEDED_BY_RECOVERY` |

### Команды приёмки

```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
# 1. Запрет AUTOINCREMENT в SQLite (L04), ручных CREATE POLICY и не-транзакционного pg_advisory_lock
! grep -rnE '\bAUTOINCREMENT\b' crates/aifina-rs/crates/aifina-store-sqlite/sql crates/aifina-rs/crates/aifina-store-pg/sql
! grep -rnE 'pg_advisory_lock\(' crates/aifina-rs/crates

# 2. Форматирование, clippy, pooler-tx-lint, RLS мутации на таблицах sys_* и zero-skip E2E
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-store-pg -p aifina-store-sqlite -p aifina-api -p aifina-server --all-targets -- -D warnings
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- pooler-tx-lint
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- rls-mutation-suite --mutations=M01..M14 --expect-killed=14
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip -- \
  -p aifina-store-pg --test online_mode_migration_cutover \
  -p aifina-api --test pitr_split_brain_and_cloned_db_fence_e2e
cargo test --manifest-path "$MANIFEST" -p aifina-store-sqlite
```
