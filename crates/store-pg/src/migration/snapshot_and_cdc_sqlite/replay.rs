//! Atomic import of SQLite snapshot rows and CDC batches.
use super::{apply_sqlite_digest_state_delta, clone_dek, open_sqlite_migrator};
use crate::migration::snapshot_and_cdc::{CdcEventRow, MAX_MIGRATION_BATCH_ROWS, SnapshotPackage};
use crate::migration::table_io::{MIGRATION_TABLE_DAG, table_meta};
use crate::migration::table_io_sqlite::{
    delete_sqlite_row, fetch_sqlite_row_by_pk, upsert_sqlite_row, write_sqlite_row,
};
use crate::pool_factory::PgStoreError;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use zeroize::Zeroizing;

fn verify_sdk_org(table: &str, org: &str, row: &Value) -> Result<(), PgStoreError> {
    if table.starts_with("sdk_") && row["org_id"] != org {
        return Err(PgStoreError::CutoverAborted(format!(
            "foreign organization in {table}"
        )));
    }
    Ok(())
}

fn replayed_sqlite_row_matches(
    table: &str,
    previous: Option<&Value>,
    incoming: &Value,
) -> Result<bool, PgStoreError> {
    let Some(previous) = previous else {
        return Ok(false);
    };
    if previous == incoming {
        return Ok(true);
    }
    if table_meta(table)?.append_only_do_nothing {
        return Err(PgStoreError::CutoverAborted(format!(
            "conflicting immutable SQLite row in `{table}`"
        )));
    }
    Ok(false)
}

// Snapshot and CDC both carry the source rollups, including the original snapshot_xmin.
// Recomputing them when replaying a seal would substitute a target-local sequence number.
fn replay_transaction<T>(
    conn: &mut rusqlite::Connection,
    has_seals: bool,
    replay: impl FnOnce(&rusqlite::Connection) -> Result<T, PgStoreError>,
) -> Result<T, PgStoreError> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    tx.pragma_update(None, "defer_foreign_keys", true)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    if has_seals {
        tx.execute("DROP TRIGGER main.journal_publish_rollups", [])
            .map_err(|e| {
                PgStoreError::Backend(format!("suspend journal rollup projection: {e}"))
            })?;
    }
    let result = replay(&tx)?;
    if has_seals {
        tx.execute_batch(include_str!(
            "../../../../store-sqlite/sql/universal_journal/05_projections.sql"
        ))
        .map_err(|e| PgStoreError::Backend(format!("restore journal rollup projection: {e}")))?;
    }
    tx.commit()
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok(result)
}

fn restore_snapshot_rows(
    conn: &rusqlite::Connection,
    org_id: &str,
    tables: &BTreeMap<String, Vec<Value>>,
) -> Result<(), PgStoreError> {
    let mut final_states = Vec::new();
    let versioned_employments: BTreeSet<_> = tables
        .get("hr_position_occupancy")
        .into_iter()
        .flatten()
        .filter_map(|row| row["employment_id"].as_str())
        .collect();
    for &table in MIGRATION_TABLE_DAG {
        let Some(rows) = tables.get(table) else {
            continue;
        };
        for batch in rows.chunks(MAX_MIGRATION_BATCH_ROWS) {
            for row in batch {
                verify_sdk_org(table, org_id, row)?;
                let previous = fetch_sqlite_row_by_pk(conn, org_id, table, row)?;
                let stage_slot = table == "hr_employment"
                    && !row["staffing_slot_id"].is_null()
                    && row["id"]
                        .as_str()
                        .is_some_and(|id| versioned_employments.contains(id));
                if replayed_sqlite_row_matches(table, previous.as_ref(), row)? {
                    if !stage_slot {
                        continue;
                    }
                    let has_history = conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM hr_position_occupancy WHERE org_id=?1 AND employment_id=?2)",
                        (org_id, row["id"].as_str()), |r| r.get::<_, bool>(0),
                    ).map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    if has_history {
                        continue;
                    }
                }
                match table {
                    "hr_employment" if stage_slot => {
                        // The original slot counts towards capacity only for legacy employees
                        // without occupancy history. Install that history before assigning it.
                        let mut unassigned = row.clone();
                        unassigned["staffing_slot_id"] = Value::Null;
                        write_sqlite_row(conn, table, &unassigned, previous.as_ref())?;
                    }
                    "doc_header" if row["status"] != "DRAFT" => {
                        let mut draft = row.clone();
                        draft["status"] = Value::String("DRAFT".into());
                        for column in ["number", "posted_at", "posted_by"] {
                            draft[column] = Value::Null;
                        }
                        upsert_sqlite_row(conn, table, &draft)?;
                    }
                    "tax_period_lock" if row["lock_status"] == "FILED_LOCKED" => {
                        // The tax ledger requires an open filing unit while its entries are inserted.
                        let mut open = row.clone();
                        open["lock_status"] = Value::String("OPEN".into());
                        upsert_sqlite_row(conn, table, &open)?;
                    }
                    // Journal posting creates its own OPEN locks. Install the source filing
                    // evidence only after both journal and VAT main-book history are present.
                    "fin_tax_period_lock" if row["lock_status"] != "OPEN" => {}
                    _ => {
                        write_sqlite_row(conn, table, row, previous.as_ref())?;
                        continue;
                    }
                }
                final_states.push((table, row));
            }
        }
    }
    for (table, row) in final_states {
        upsert_sqlite_row(conn, table, row)?;
    }
    Ok(())
}

#[cfg(test)]
mod filed_period;
#[cfg(test)]
mod workforce_and_stock;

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
        let mut guarded = open_sqlite_migrator(&path, dek_c.as_ref())?;
        let has_seals = snap_cloned.tables.get("fin_entry_seal").is_some_and(|rows| !rows.is_empty());
        replay_transaction(&mut guarded.conn, has_seals, |conn| {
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

            restore_snapshot_rows(conn, &snap_cloned.org_id, &snap_cloned.tables)?;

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
        })
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite import join error: {e}")))?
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
        let mut guarded = open_sqlite_migrator(&path, dek_c.as_ref())?;
        let has_seals = batch_owned.iter().any(|ev| ev.table_name == "fin_entry_seal");
        replay_transaction(&mut guarded.conn, has_seals, |conn| {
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

                use rusqlite::OptionalExtension as _;
                let inserted: Option<i64> = conn
                    .query_row(
                        "INSERT INTO sys_migration_cdc_receipt (org_id, job_id, cdc_seq, applied_at_ms)
                         VALUES (?1, ?2, ?3, ?4) ON CONFLICT (org_id, job_id, cdc_seq) DO NOTHING RETURNING cdc_seq",
                        rusqlite::params![&org, &job, ev.cdc_seq, now_ms],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| PgStoreError::Backend(format!("record SQLite CDC receipt: {e}")))?;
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

                for row in ev.new_row.iter().chain(&ev.old_row) {
                    verify_sdk_org(&ev.table_name, &org, row)?;
                }
                let prev = fetch_sqlite_row_by_pk(conn, &org, &ev.table_name, &ev.pk_tuple)?;
                match ev.op_kind.as_str() {
                    "I" | "U" => {
                        if let Some(ref nr) = ev.new_row
                            && !replayed_sqlite_row_matches(&ev.table_name, prev.as_ref(), nr)? {
                            write_sqlite_row(conn, &ev.table_name, nr, prev.as_ref())?;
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
        })
    })
    .await
    .map_err(|e| PgStoreError::Backend(format!("sqlite apply join error: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::{replay_transaction, restore_snapshot_rows};
    use crate::migration::row_bucket_key;
    use aifina_store_sqlite::migration_cdc::read_sqlite_table_canonical_rows;
    use rusqlite::Connection;
    use serde_json::Value;
    use std::collections::BTreeMap;

    pub(super) fn baseline() -> rusqlite::Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!(
            "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        Ok(db)
    }

    pub(super) fn read_tables(
        db: &Connection,
        org: &str,
        tables: &[&str],
    ) -> Result<BTreeMap<String, Vec<Value>>, String> {
        tables
            .iter()
            .map(|&name| {
                Ok((
                    name.to_owned(),
                    read_sqlite_table_canonical_rows(db, org, name)?,
                ))
            })
            .collect()
    }

    #[test]
    fn dimension_set_snapshot_replays_into_empty_baseline() -> Result<(), Box<dyn std::error::Error>>
    {
        let org = "org_01J00000000000000000000001";
        let dimension = "dim_01K22200000000000000000001";
        let source = baseline()?;
        source.execute(
            "INSERT INTO fin_dimension_set(id,org_id,created_at,canonical_blake3_hex,dims_jcs,dim_count)
             VALUES(?1,?2,1000,lower(hex(zeroblob(32))),'{}',1)", [dimension, org],
        )?;
        source.execute(
            "INSERT INTO fin_dimension_set_entry(org_id,dimension_set_id,dim_type_code,target_ulid)
             VALUES(?1,?2,'ITEM','itm_01J00000000000000000000001')",
            [org, dimension],
        )?;
        let read = |db: &Connection| {
            read_tables(db, org, &["fin_dimension_set", "fin_dimension_set_entry"])
        };
        let snapshot = read(&source)?;
        let mut target = baseline()?;
        for _ in 0..2 {
            replay_transaction(&mut target, false, |db| {
                restore_snapshot_rows(db, org, &snapshot)
            })?;
            let actual = read(&target)?;
            assert_eq!(actual, snapshot);
            assert_eq!(
                row_bucket_key(
                    "fin_dimension_set_entry",
                    &actual["fin_dimension_set_entry"][0]
                ),
                "01K222"
            );
        }
        Ok(())
    }
}
