//! SQLite WAL snapshot/CDC backend helpers for `MigrationEndpoint::Sqlite`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::migration::digest_verifier::stringify_row_numbers;
use crate::migration::snapshot_and_cdc::{CdcEventRow, MAX_MIGRATION_BATCH_ROWS, SnapshotPackage};
use crate::migration::table_io::MIGRATION_TABLE_DAG;
use crate::migration::table_io_sqlite::{
    delete_sqlite_row, fetch_sqlite_row_by_pk, upsert_sqlite_row,
};
use crate::pool_factory::PgStoreError;

/// Opens a SQLite connection with strict WAL, FK enforcement, and bounded busy timeout.
pub(crate) fn open_sqlite_migrator(db_path: &Path) -> Result<rusqlite::Connection, PgStoreError> {
    let conn = rusqlite::Connection::open(db_path)
        .map_err(|e| PgStoreError::Backend(format!("open sqlite `{}`: {e}", db_path.display())))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 1000;",
    )
    .map_err(|e| PgStoreError::Backend(format!("sqlite pragma init failed: {e}")))?;
    Ok(conn)
}

pub(crate) fn parse_canonical_json(raw: &str) -> Result<Value, PgStoreError> {
    let val: Value = serde_json::from_str(raw)
        .map_err(|e| PgStoreError::Backend(format!("bad CDC json: {e}")))?;
    Ok(stringify_row_numbers(val))
}

pub(crate) async fn enable_cdc_sqlite(
    db_path: &Path,
    org_id: &str,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let path: PathBuf = db_path.to_path_buf();
    let org = org_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator(&path)?;
        aifina_store_sqlite::migration_cdc::enable_sqlite_cdc_capture_drained(&conn, &org, now_ms)
            .map_err(PgStoreError::Backend)
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite cdc join error: {e}")))?
}

#[allow(clippy::type_complexity)]
pub(crate) async fn export_snapshot_sqlite(
    db_path: &Path,
    org_id: &str,
) -> Result<(BTreeSet<i64>, Vec<(String, Vec<Value>)>, i64), PgStoreError> {
    let path: PathBuf = db_path.to_path_buf();
    let org = org_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator(&path)?;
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
    job_id: &str,
    snap: &SnapshotPackage,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let path = db_path.to_path_buf();
    let snap_cloned = snap.clone();
    let job = job_id.to_owned();
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator(&path)?;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let res = (|| -> Result<(), PgStoreError> {
            conn.execute(
                "UPDATE core_organization SET write_fence_state = 'ACTIVE', placement_epoch = ?2 WHERE id = ?1",
                rusqlite::params![&snap_cloned.org_id, snap_cloned.source_epoch],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            conn.execute(
                "UPDATE sys_org_local_epoch SET write_fenced = 0, active_epoch = ?2, updated_at = ?3 WHERE org_id = ?1",
                rusqlite::params![&snap_cloned.org_id, snap_cloned.source_epoch, now_ms],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

            for &tbl in MIGRATION_TABLE_DAG {
                if let Some(rows) = snap_cloned.tables.get(tbl) {
                    for chunk in rows.chunks(MAX_MIGRATION_BATCH_ROWS) {
                        for row in chunk {
                            upsert_sqlite_row(&conn, tbl, row)?;
                        }
                    }
                }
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
                "UPDATE sys_org_local_epoch SET write_fenced = 1, fenced_reason = 'TARGET_IMPORT_PRE_CUTOVER', updated_at = ?2 WHERE org_id = ?1",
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
    org_id: &str,
    capped: usize,
) -> Result<Vec<CdcEventRow>, PgStoreError> {
    let path = db_path.to_path_buf();
    let org = org_id.to_owned();
    let recs = tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator(&path)?;
        aifina_store_sqlite::migration_cdc::poll_sqlite_cdc_unapplied(&conn, &org, capped)
            .map_err(PgStoreError::Backend)
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite poll join error: {e}")))??;

    recs.into_iter()
        .map(|r| {
            Ok(CdcEventRow {
                cdc_seq: r.cdc_seq,
                table_name: r.table_name,
                op_kind: r.op_kind,
                pk_tuple: parse_canonical_json(&r.pk_tuple_jcs)?,
                new_row: r
                    .row_payload_jcs
                    .as_deref()
                    .map(parse_canonical_json)
                    .transpose()?,
                old_row: r
                    .old_row_payload_jcs
                    .as_deref()
                    .map(parse_canonical_json)
                    .transpose()?,
            })
        })
        .collect()
}

pub(crate) async fn apply_cdc_sqlite(
    db_path: &Path,
    org_id: &str,
    job_id: &str,
    source_epoch: i64,
    batch: &[CdcEventRow],
    now_ms: i64,
) -> Result<Vec<(CdcEventRow, Option<Value>)>, PgStoreError> {
    let path = db_path.to_path_buf();
    let org = org_id.to_owned();
    let job = job_id.to_owned();
    let batch_owned = batch.to_vec();
    tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator(&path)?;
        conn.execute_batch("BEGIN IMMEDIATE;").map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let res = (|| -> Result<Vec<(CdcEventRow, Option<Value>)>, PgStoreError> {
            conn.execute(
                "UPDATE core_organization SET write_fence_state = 'ACTIVE', placement_epoch = ?2 WHERE id = ?1",
                rusqlite::params![&org, source_epoch],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            conn.execute(
                "UPDATE sys_org_local_epoch SET write_fenced = 0, active_epoch = ?2, updated_at = ?3 WHERE org_id = ?1",
                rusqlite::params![&org, source_epoch, now_ms],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

            let mut applied = Vec::new();
            for ev in batch_owned {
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
                if !MIGRATION_TABLE_DAG.contains(&ev.table_name.as_str()) {
                    continue;
                }
                let prev = fetch_sqlite_row_by_pk(&conn, &org, &ev.table_name, &ev.pk_tuple)?;
                match ev.op_kind.as_str() {
                    "I" | "U" => {
                        if let Some(ref nr) = ev.new_row {
                            upsert_sqlite_row(&conn, &ev.table_name, nr)?;
                        }
                    }
                    "D" => delete_sqlite_row(&conn, &org, &ev.table_name, &ev.pk_tuple)?,
                    other => return Err(PgStoreError::Backend(format!("unknown CDC op `{other}`"))),
                }
                applied.push((ev, prev));
            }

            conn.execute(
                "UPDATE core_organization SET write_fence_state = 'DRAINING_FREEZE' WHERE id = ?1",
                rusqlite::params![&org],
            )
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
            conn.execute(
                "UPDATE sys_org_local_epoch SET write_fenced = 1, fenced_reason = 'TARGET_IMPORT_PRE_CUTOVER', updated_at = ?2 WHERE org_id = ?1",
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
    org_id: &str,
    seqs: &[i64],
    now_ms: i64,
) -> Result<Vec<(String, String, Option<Value>, Option<Value>)>, PgStoreError> {
    let path = db_path.to_path_buf();
    let org = org_id.to_owned();
    let seq_vec = seqs.to_vec();
    let recs = tokio::task::spawn_blocking(move || {
        let conn = open_sqlite_migrator(&path)?;
        aifina_store_sqlite::migration_cdc::ack_sqlite_cdc_batch(&conn, &org, &seq_vec, now_ms)
            .map_err(PgStoreError::Backend)
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite ack join error: {e}")))??;
    recs.into_iter()
        .map(|r| {
            Ok((
                r.table_name,
                r.op_kind,
                r.old_row_payload_jcs
                    .as_deref()
                    .map(parse_canonical_json)
                    .transpose()?,
                r.row_payload_jcs
                    .as_deref()
                    .map(parse_canonical_json)
                    .transpose()?,
            ))
        })
        .collect()
}
