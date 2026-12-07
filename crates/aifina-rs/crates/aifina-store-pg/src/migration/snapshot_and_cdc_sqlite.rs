//! SQLite WAL (`sqlite3mc 2.7.1` encrypted & plaintext) snapshot/CDC backend helpers
//! for `MigrationEndpoint::Sqlite`, with fail-closed table coverage and crash-atomic
//! `sys_migration_digest_state` co-commit.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use aifina_store_sqlite::storage_safety_gate::StorageSafetyGuard;
use serde_json::Value;
use tokio::sync::{Mutex as TokioMutex, OwnedMutexGuard};
use zeroize::Zeroizing;

use crate::migration::digest_verifier::{
    TableMerkleVerifier, hash_canonical_row_blake3, row_bucket_key, stringify_row_numbers,
};
use crate::migration::snapshot_and_cdc::{
    CdcEventRow, MAX_MIGRATION_BATCH_ROWS, PersistedTableDigestState, SnapshotPackage,
};
use crate::migration::snapshot_and_cdc_pg::{
    decode_bucket_digests_json, encode_bucket_digests_json, xor_hex_toggle,
};
use crate::migration::table_io::{MIGRATION_TABLE_DAG, table_meta};
use crate::migration::table_io_sqlite::{
    delete_sqlite_row, fetch_sqlite_row_by_pk, upsert_sqlite_row,
};
use crate::pool_factory::PgStoreError;

fn inproc_sqlite_rw_lock_for(db_path: &Path) -> Arc<TokioMutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<PathBuf, Arc<TokioMutex<()>>>>> = OnceLock::new();
    let canonical = std::fs::canonicalize(db_path).unwrap_or_else(|_| db_path.to_path_buf());
    let map = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(canonical)
            .or_insert_with(|| Arc::new(TokioMutex::new(()))),
    )
}

/// Guarded SQLite migrator connection retaining the exclusive `StorageSafetyGuard` when encrypted.
/// Field order guarantees `conn` drops first, `.aifina.lock` drops second, and the in-process
/// serializer releases last so concurrent in-process writers never race on `.aifina.lock`.
pub(crate) struct SqliteMigratorConn {
    pub conn: rusqlite::Connection,
    _lock_guard: Option<StorageSafetyGuard>,
    _inproc_rw_guard: Option<OwnedMutexGuard<()>>,
}

/// Opens a read-only SQLite connection (`open_hardened_connection(..., read_only = true, ...)` when
/// encrypted, running all 3 fail-closed barriers without acquiring `.aifina.lock`).
pub(crate) fn open_sqlite_migrator_ro(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
) -> Result<rusqlite::Connection, PgStoreError> {
    if let Some(key) = dek {
        let (conn, _guard) = open_hardened_connection(
            db_path,
            key,
            true,
            SyncProfile::StrictPowerLoss,
            DeviceProfile::Desktop,
        )
        .map_err(|e| {
            PgStoreError::Backend(format!(
                "open encrypted sqlite3mc RO `{}` failed: {e}",
                db_path.display()
            ))
        })?;
        return Ok(conn);
    }
    let conn = rusqlite::Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|e| PgStoreError::Backend(format!("open sqlite RO `{}`: {e}", db_path.display())))?;
    conn.execute_batch("PRAGMA busy_timeout = 1000;")
        .map_err(|e| PgStoreError::Backend(format!("sqlite RO pragma init failed: {e}")))?;
    let _: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master;", [], |r| r.get(0))
        .map_err(|e| {
            PgStoreError::Backend(format!(
                "sqlite `{}` unreadable without DEK (encrypted or corrupt): {e}",
                db_path.display()
            ))
        })?;
    Ok(conn)
}

/// Opens a read-write SQLite connection (via hardened `sqlite3mc 2.7.1` `open_hardened_connection` +
/// `sqlite3_key_v2` + all 3 fail-closed barriers when `dek` is `Some`, or strict WAL when `None`).
pub(crate) fn open_sqlite_migrator(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
) -> Result<SqliteMigratorConn, PgStoreError> {
    if let Some(key) = dek {
        let inproc_guard = inproc_sqlite_rw_lock_for(db_path).blocking_lock_owned();
        let (conn, guard) = open_hardened_connection(
            db_path,
            key,
            false,
            SyncProfile::StrictPowerLoss,
            DeviceProfile::Desktop,
        )
        .map_err(|e| {
            PgStoreError::Backend(format!(
                "open encrypted sqlite3mc `{}` failed: {e}",
                db_path.display()
            ))
        })?;
        return Ok(SqliteMigratorConn {
            conn,
            _lock_guard: guard,
            _inproc_rw_guard: Some(inproc_guard),
        });
    }
    let conn = rusqlite::Connection::open(db_path)
        .map_err(|e| PgStoreError::Backend(format!("open sqlite `{}`: {e}", db_path.display())))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 1000;",
    )
    .map_err(|e| PgStoreError::Backend(format!("sqlite pragma init failed: {e}")))?;
    // Verify page-1 readability immediately so an encrypted DB without a DEK fails closed!
    let _: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master;", [], |r| r.get(0))
        .map_err(|e| {
            PgStoreError::Backend(format!(
                "sqlite `{}` unreadable without DEK (encrypted or corrupt): {e}",
                db_path.display()
            ))
        })?;
    Ok(SqliteMigratorConn {
        conn,
        _lock_guard: None,
        _inproc_rw_guard: None,
    })
}

pub(crate) fn parse_canonical_json(raw: &str) -> Result<Value, PgStoreError> {
    let val: Value = serde_json::from_str(raw)
        .map_err(|e| PgStoreError::Backend(format!("bad CDC json: {e}")))?;
    Ok(stringify_row_numbers(val))
}

fn clone_dek(dek: Option<&Zeroizing<[u8; 32]>>) -> Option<Zeroizing<[u8; 32]>> {
    dek.map(|k| Zeroizing::new(**k))
}

fn apply_sqlite_digest_state_delta(
    conn: &rusqlite::Connection,
    org_id: &str,
    job_id: &str,
    table_name: &str,
    prev: Option<&Value>,
    next: Option<&Value>,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    use rusqlite::OptionalExtension as _;
    let existing: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT row_count, xor_digest_hex, dirty_buckets_json
             FROM sys_migration_digest_state
             WHERE org_id = ?1 AND job_id = ?2 AND table_name = ?3",
            rusqlite::params![org_id, job_id, table_name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| PgStoreError::Backend(format!("load sqlite digest state: {e}")))?;

    let (mut row_count, mut xor_hex, mut dirty_set) = match existing {
        Some((cnt, xh, dj)) => {
            let list: Vec<String> = serde_json::from_str(&dj).unwrap_or_default();
            (cnt, xh, list.into_iter().collect::<BTreeSet<String>>())
        }
        None => (0i64, "00".repeat(32), BTreeSet::new()),
    };

    if let Some(old_row) = prev {
        let h = hash_canonical_row_blake3(table_name, old_row).map_err(PgStoreError::Backend)?;
        xor_hex = xor_hex_toggle(&xor_hex, &h)?;
        row_count = row_count.saturating_sub(1);
        dirty_set.insert(row_bucket_key(table_name, old_row));
    }
    if let Some(new_row) = next {
        let h = hash_canonical_row_blake3(table_name, new_row).map_err(PgStoreError::Backend)?;
        xor_hex = xor_hex_toggle(&xor_hex, &h)?;
        row_count = row_count.saturating_add(1);
        dirty_set.insert(row_bucket_key(table_name, new_row));
    }
    let dirty_json = serde_json::to_string(&dirty_set.into_iter().collect::<Vec<_>>())
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    conn.execute(
        "INSERT INTO sys_migration_digest_state
             (org_id, job_id, table_name, row_count, xor_digest_hex, dirty_buckets_json, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (org_id, job_id, table_name) DO UPDATE SET
             row_count = excluded.row_count,
             xor_digest_hex = excluded.xor_digest_hex,
             dirty_buckets_json = excluded.dirty_buckets_json,
             updated_at_ms = excluded.updated_at_ms",
        rusqlite::params![org_id, job_id, table_name, row_count, xor_hex, dirty_json, now_ms],
    )
    .map_err(|e| PgStoreError::Backend(format!("upsert sqlite digest state: {e}")))?;
    Ok(())
}

pub(crate) async fn seed_digest_state_sqlite(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: &str,
    job_id: &str,
    verifiers: &BTreeMap<String, TableMerkleVerifier>,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let path = db_path.to_path_buf();
    let dek_c = clone_dek(dek);
    let org = org_id.to_owned();
    let job = job_id.to_owned();
    let mut entries: Vec<(String, i64, String, String)> = Vec::with_capacity(verifiers.len());
    for (k, v) in verifiers {
        entries.push((
            k.clone(),
            i64::try_from(v.row_count).unwrap_or(i64::MAX),
            hex::encode(v.xor_digest),
            encode_bucket_digests_json(&v.bucket_digests)?,
        ));
    }
    tokio::task::spawn_blocking(move || {
        let guarded = open_sqlite_migrator(&path, dek_c.as_ref())?;
        let conn = &guarded.conn;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let res = (|| -> Result<(), PgStoreError> {
            for (tbl, cnt, xh, bj) in entries {
                conn.execute(
                    "INSERT INTO sys_migration_digest_state
                         (org_id, job_id, table_name, row_count, xor_digest_hex, dirty_buckets_json, bucket_digests_json, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, '[]', ?6, ?7)
                     ON CONFLICT (org_id, job_id, table_name) DO UPDATE SET
                         row_count = excluded.row_count,
                         xor_digest_hex = excluded.xor_digest_hex,
                         dirty_buckets_json = '[]',
                         bucket_digests_json = excluded.bucket_digests_json,
                         updated_at_ms = excluded.updated_at_ms",
                    rusqlite::params![&org, &job, &tbl, cnt, &xh, &bj, now_ms],
                )
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => conn
                .execute_batch("COMMIT;")
                .map_err(|e| PgStoreError::Backend(e.to_string())),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                Err(e)
            }
        }
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite seed digest join error: {e}")))?
}

pub(crate) async fn load_digest_state_sqlite(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: &str,
    job_id: &str,
) -> Result<Vec<PersistedTableDigestState>, PgStoreError> {
    let path = db_path.to_path_buf();
    let dek_c = clone_dek(dek);
    let org = org_id.to_owned();
    let job = job_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator_ro(&path, dek_c.as_ref())?;
        let mut stmt = conn
            .prepare(
                "SELECT table_name, row_count, xor_digest_hex, dirty_buckets_json, bucket_digests_json
                 FROM sys_migration_digest_state
                 WHERE org_id = ?1 AND job_id = ?2
                 ORDER BY table_name ASC",
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let rows = stmt
            .query_map(rusqlite::params![&org, &job], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let mut out = Vec::new();
        for item in rows {
            let (tbl, cnt, xh, dj, bj) = item.map_err(|e| PgStoreError::Backend(e.to_string()))?;
            let bytes = hex::decode(&xh)
                .map_err(|e| PgStoreError::Backend(format!("bad sqlite xor hex: {e}")))?;
            let arr: [u8; 32] = bytes
                .try_into()
                .map_err(|_| PgStoreError::Backend("sqlite xor must be 32 bytes".to_owned()))?;
            let dirty: Vec<String> = serde_json::from_str(&dj).unwrap_or_default();
            let bucket_digests = decode_bucket_digests_json(&bj)?;
            out.push(PersistedTableDigestState {
                table_name: tbl,
                row_count: usize::try_from(cnt).unwrap_or(0),
                xor_digest: arr,
                dirty_buckets: dirty,
                bucket_digests,
            });
        }
        Ok(out)
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite load digest join error: {e}")))?
}

pub(crate) async fn enable_cdc_sqlite(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: &str,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let path: PathBuf = db_path.to_path_buf();
    let dek_c = clone_dek(dek);
    let org = org_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let guarded = open_sqlite_migrator(&path, dek_c.as_ref())?;
        aifina_store_sqlite::migration_cdc::enable_sqlite_cdc_capture_drained(
            &guarded.conn,
            &org,
            now_ms,
        )
        .map_err(PgStoreError::Backend)
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite cdc join error: {e}")))?
}

#[allow(clippy::type_complexity)]
pub(crate) async fn export_snapshot_sqlite(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: &str,
) -> Result<(BTreeSet<i64>, Vec<(String, Vec<Value>)>, i64), PgStoreError> {
    let path: PathBuf = db_path.to_path_buf();
    let dek_c = clone_dek(dek);
    let org = org_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator_ro(&path, dek_c.as_ref())?;
        let (cov, raw) =
            aifina_store_sqlite::migration_cdc::export_sqlite_snapshot_with_boundary(
                &conn,
                &org,
                MIGRATION_TABLE_DAG,
            )
            .map_err(PgStoreError::Backend)?;
        let seq: i64 = conn
            .query_row(
                "SELECT COALESCE((SELECT last_commit_seq FROM sys_tenant_sync_seq WHERE org_id = ?1), 0)",
                rusqlite::params![&org],
                |r| r.get(0),
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        Ok((cov, raw, seq))
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite snapshot join error: {e}")))?
}

pub(crate) async fn import_snapshot_sqlite(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
    job_id: &str,
    snap: &SnapshotPackage,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let path = db_path.to_path_buf();
    let dek_c = clone_dek(dek);
    let snap_cloned = snap.clone();
    let job = job_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let guarded = open_sqlite_migrator(&path, dek_c.as_ref())?;
        let conn = &guarded.conn;
        conn.execute_batch("BEGIN IMMEDIATE; PRAGMA defer_foreign_keys = ON;")
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let res = (|| -> Result<(), PgStoreError> {
            conn.execute(
                "UPDATE core_organization SET write_fence_state = 'ACTIVE', placement_epoch = ?2 WHERE id = ?1",
                rusqlite::params![&snap_cloned.org_id, snap_cloned.source_epoch],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            conn.execute(
                "UPDATE sys_org_local_epoch SET write_fenced = 0, effect_admission_open = 1, active_epoch = ?2, updated_at = ?3 WHERE org_id = ?1",
                rusqlite::params![&snap_cloned.org_id, snap_cloned.source_epoch, now_ms],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

            let mut headers_to_seal = Vec::new();
            for &tbl in MIGRATION_TABLE_DAG {
                if let Some(rows) = snap_cloned.tables.get(tbl) {
                    for chunk in rows.chunks(MAX_MIGRATION_BATCH_ROWS) {
                        for row in chunk {
                            if matches!(tbl, "doc_header" | "doc_line") &&
                                fetch_sqlite_row_by_pk(conn, &snap_cloned.org_id, tbl, row)?.as_ref() == Some(row) {
                                continue;
                            }
                            if tbl == "doc_header" && row["status"] != "DRAFT" {
                                // Restore lines while the header is a draft. The immutable final
                                // state becomes visible only when the entire snapshot commits.
                                let mut draft = row.clone();
                                draft["status"] = Value::String("DRAFT".into());
                                for col in ["number", "posted_at", "posted_by"] { draft[col] = Value::Null; }
                                upsert_sqlite_row(conn, tbl, &draft)?;
                                headers_to_seal.push(row);
                            } else {
                                upsert_sqlite_row(conn, tbl, row)?;
                            }
                        }
                    }
                }
            }
            for header in headers_to_seal {
                upsert_sqlite_row(conn, "doc_header", header)?;
            }

            conn.execute(
                "INSERT INTO sys_tenant_sync_seq (org_id, last_commit_seq) VALUES (?1, ?2)
                 ON CONFLICT (org_id) DO UPDATE SET last_commit_seq = MAX(last_commit_seq, excluded.last_commit_seq)",
                rusqlite::params![&snap_cloned.org_id, snap_cloned.sync_seq],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

            for &seq in &snap_cloned.covered_cdc_seqs {
                conn.execute(
                    "INSERT INTO sys_migration_cdc_receipt (org_id, job_id, cdc_seq, applied_at_ms)
                     VALUES (?1, ?2, ?3, ?4) ON CONFLICT (org_id, job_id, cdc_seq) DO NOTHING",
                    rusqlite::params![&snap_cloned.org_id, &job, seq, now_ms],
                )
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            }

            conn.execute(
                "UPDATE core_organization SET write_fence_state = 'DRAINING_FREEZE' WHERE id = ?1",
                rusqlite::params![&snap_cloned.org_id],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            conn.execute(
                "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 0, fenced_reason = 'TARGET_IMPORT_PRE_CUTOVER', updated_at = ?2 WHERE org_id = ?1",
                rusqlite::params![&snap_cloned.org_id, now_ms],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            Ok(())
        })();
        match res {
            Ok(()) => conn.execute_batch("COMMIT;").map_err(|e| PgStoreError::Backend(e.to_string())),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                Err(e)
            }
        }
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite import join error: {e}")))?
}

pub(crate) async fn poll_cdc_sqlite(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: &str,
    capped: usize,
) -> Result<Vec<CdcEventRow>, PgStoreError> {
    let path = db_path.to_path_buf();
    let dek_c = clone_dek(dek);
    let org = org_id.to_owned();
    let recs = tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator_ro(&path, dek_c.as_ref())?;
        aifina_store_sqlite::migration_cdc::poll_sqlite_cdc_unapplied(&conn, &org, capped)
            .map_err(PgStoreError::Backend)
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite poll join error: {e}")))??;

    recs.into_iter()
        .map(|r| {
            let parse = |s: &str| super::table_io::parse_portable_row(&r.table_name, s, true);
            Ok(CdcEventRow {
                cdc_seq: r.cdc_seq,
                table_name: r.table_name.clone(),
                op_kind: r.op_kind,
                pk_tuple: parse_canonical_json(&r.pk_tuple_jcs)?,
                new_row: r.row_payload_jcs.as_deref().map(parse).transpose()?,
                old_row: r.old_row_payload_jcs.as_deref().map(parse).transpose()?,
            })
        })
        .collect()
}

pub(crate) async fn apply_cdc_sqlite(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    batch: &[CdcEventRow],
    now_ms: i64,
) -> Result<Vec<(CdcEventRow, Option<Value>)>, PgStoreError> {
    let path = db_path.to_path_buf();
    let dek_c = clone_dek(dek);
    let org = org_id.to_owned();
    let job = job_id.to_owned();
    let batch_owned = batch.to_vec();
    tokio::task::spawn_blocking(move || {
        let guarded = open_sqlite_migrator(&path, dek_c.as_ref())?;
        let conn = &guarded.conn;
        conn.execute_batch("BEGIN IMMEDIATE; PRAGMA defer_foreign_keys = ON;")
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let res = (|| -> Result<Vec<(CdcEventRow, Option<Value>)>, PgStoreError> {
            conn.execute(
                "UPDATE core_organization SET write_fence_state = 'ACTIVE', placement_epoch = ?2 WHERE id = ?1",
                rusqlite::params![&org, source_epoch],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            conn.execute(
                "UPDATE sys_org_local_epoch SET write_fenced = 0, effect_admission_open = 1, active_epoch = ?2, updated_at = ?3 WHERE org_id = ?1",
                rusqlite::params![&org, source_epoch, now_ms],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

            let mut applied = Vec::new();
            for ev in batch_owned {
                if ev.table_name != "sys_tenant_sync_seq" {
                    let _ = table_meta(&ev.table_name)?;
                }

                let inserted: Option<i64> = conn
                    .query_row(
                        "INSERT INTO sys_migration_cdc_receipt (org_id, job_id, cdc_seq, applied_at_ms)
                         VALUES (?1, ?2, ?3, ?4) ON CONFLICT (org_id, job_id, cdc_seq) DO NOTHING RETURNING cdc_seq",
                        rusqlite::params![&org, &job, ev.cdc_seq, now_ms],
                        |r| r.get(0),
                    )
                    .ok();
                if inserted.is_none() {
                    continue;
                }
                if ev.table_name == "sys_tenant_sync_seq" {
                    if let Some(ref nr) = ev.new_row
                        && let Some(seq_str) = nr.get("last_commit_seq").and_then(Value::as_str)
                        && let Ok(seq_val) = seq_str.parse::<i64>()
                    {
                        conn.execute(
                            "INSERT INTO sys_tenant_sync_seq (org_id, last_commit_seq) VALUES (?1, ?2)
                             ON CONFLICT (org_id) DO UPDATE SET last_commit_seq = MAX(last_commit_seq, excluded.last_commit_seq)",
                            rusqlite::params![&org, seq_val],
                        )
                        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    }
                    continue;
                }

                let prev = fetch_sqlite_row_by_pk(conn, &org, &ev.table_name, &ev.pk_tuple)?;
                match ev.op_kind.as_str() {
                    "I" | "U" => {
                        if let Some(ref nr) = ev.new_row {
                            upsert_sqlite_row(conn, &ev.table_name, nr)?;
                        }
                    }
                    "D" => delete_sqlite_row(conn, &org, &ev.table_name, &ev.pk_tuple)?,
                    other => return Err(PgStoreError::Backend(format!("unknown CDC op `{other}`"))),
                }
                let next_img = if ev.op_kind == "D" {
                    None
                } else {
                    ev.new_row.as_ref()
                };
                apply_sqlite_digest_state_delta(
                    conn,
                    &org,
                    &job,
                    &ev.table_name,
                    prev.as_ref(),
                    next_img,
                    now_ms,
                )?;
                applied.push((ev, prev));
            }

            conn.execute(
                "UPDATE core_organization SET write_fence_state = 'DRAINING_FREEZE' WHERE id = ?1",
                rusqlite::params![&org],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            conn.execute(
                "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 0, fenced_reason = 'TARGET_IMPORT_PRE_CUTOVER', updated_at = ?2 WHERE org_id = ?1",
                rusqlite::params![&org, now_ms],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            Ok(applied)
        })();
        match res {
            Ok(applied) => {
                conn.execute_batch("COMMIT;").map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(applied)
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                Err(e)
            }
        }
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite apply join error: {e}")))?
}

pub(crate) async fn ack_cdc_sqlite(
    db_path: &Path,
    dek: Option<&Zeroizing<[u8; 32]>>,
    org_id: &str,
    seqs: &[i64],
    now_ms: i64,
) -> Result<Vec<(String, String, Option<Value>, Option<Value>)>, PgStoreError> {
    let path = db_path.to_path_buf();
    let dek_c = clone_dek(dek);
    let org = org_id.to_owned();
    let seq_vec = seqs.to_vec();
    let recs = tokio::task::spawn_blocking(move || {
        let guarded = open_sqlite_migrator(&path, dek_c.as_ref())?;
        aifina_store_sqlite::migration_cdc::ack_sqlite_cdc_batch(
            &guarded.conn,
            &org,
            &seq_vec,
            now_ms,
        )
        .map_err(PgStoreError::Backend)
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite ack join error: {e}")))??;
    recs.into_iter()
        .map(|r| {
            let parse = |s: &str| super::table_io::parse_portable_row(&r.table_name, s, true);
            Ok((
                r.table_name.clone(),
                r.op_kind,
                r.old_row_payload_jcs.as_deref().map(parse).transpose()?,
                r.row_payload_jcs.as_deref().map(parse).transpose()?,
            ))
        })
        .collect()
}
