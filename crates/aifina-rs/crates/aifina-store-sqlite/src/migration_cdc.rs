//! SQLite `STRICT` CDC capture/replay, `T07` chunked snapshot export/import (`<= 500` rows),
//! `PRAGMA foreign_key_check`, `Cloud-Offline` `409` matrix, and `sync_conflict_archive` helpers.

use std::collections::{BTreeSet, HashSet};

use aifina_core::ProblemDetails;
use aifina_schema_gen::{LogicalType, baseline_table_specs};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

/// Maximum CDC / export batch size (`T07 <= 500` rows).
pub const SQLITE_MIGRATION_MAX_BATCH_ROWS: usize = 500;

/// Row read from `sys_migration_cdc_log`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteCdcRecord {
    /// Monotonic SQLite `INTEGER PRIMARY KEY` sequence (0 `AUTOINCREMENT`).
    pub cdc_seq: i64,
    /// Organization ID.
    pub org_id: String,
    /// Table name.
    pub table_name: String,
    /// `'I'`, `'U'`, or `'D'`.
    pub op_kind: String,
    /// Primary key JSON object.
    pub pk_tuple_jcs: String,
    /// New row image JSON (stringified `i64`s).
    pub row_payload_jcs: Option<String>,
    /// Old row image JSON (stringified `i64`s).
    pub old_row_payload_jcs: Option<String>,
    /// Capture timestamp (UTC ms).
    pub recorded_at: i64,
}

/// Offline sync operations checked against `sync_cursor.mode` (`Material #23 §3.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineSyncOperation {
    /// Allowed in `STANDALONE` and `CLOUD_REPLICA`.
    UpsertDraft,
    /// Allowed in `STANDALONE` and `CLOUD_REPLICA`.
    DeleteDraft,
    /// Allowed in `STANDALONE` and `CLOUD_REPLICA`.
    RequestPost,
    /// Allowed in `STANDALONE` and `CLOUD_REPLICA`.
    UpsertRefRequest,
    /// Forbidden (`409`) in `CLOUD_REPLICA` (`Cloud-Offline`).
    FiscalNumbering,
    /// Forbidden (`409`) in `CLOUD_REPLICA` (`Cloud-Offline`).
    PostDocument,
    /// Forbidden (`409`) in `CLOUD_REPLICA` (`Cloud-Offline`).
    ReverseEntry,
    /// Forbidden (`409`) in `CLOUD_REPLICA` (`Cloud-Offline`).
    ClosePeriod,
}

/// Seeds `sys_org_local_epoch` and `sys_runtime_lineage` idempotently for `org_id`.
pub fn seed_sqlite_org_authority_and_epoch(
    conn: &Connection,
    org_id: &str,
    active_epoch: i64,
    origin_lineage_id: &str,
    active_lineage_id: &str,
    writer_epoch: i64,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, fenced_reason, updated_at)
         VALUES (?1, ?2, 0, 0, NULL, ?3)
         ON CONFLICT (org_id) DO UPDATE SET active_epoch = excluded.active_epoch, updated_at = excluded.updated_at",
        params![org_id, active_epoch, now_ms],
    )
    .map_err(|e| format!("seed sys_org_local_epoch failed: {e}"))?;

    conn.execute(
        "INSERT INTO sys_runtime_lineage (
             org_id, origin_lineage_id, lineage_id, db_writer_epoch,
             last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at
         ) VALUES (?1, ?2, ?3, ?4, 0, '0', 0, 'CLEAN', ?5)
         ON CONFLICT (org_id) DO NOTHING",
        params![org_id, origin_lineage_id, active_lineage_id, writer_epoch, now_ms],
    )
    .map_err(|e| format!("seed sys_runtime_lineage failed: {e}"))?;
    Ok(())
}

/// Drains concurrent SQLite writers via `BEGIN IMMEDIATE` and atomically enables `cdc_capture_on = 1`.
pub fn enable_sqlite_cdc_capture_drained(
    conn: &Connection,
    org_id: &str,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("BEGIN IMMEDIATE cdc enable failed: {e}"))?;
    let res = conn.execute(
        "UPDATE sys_org_local_epoch SET cdc_capture_on = 1, updated_at = ?2 WHERE org_id = ?1",
        params![org_id, now_ms],
    );
    match res {
        Ok(0) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(format!("missing sys_org_local_epoch for `{org_id}`"))
        }
        Ok(_) => conn
            .execute_batch("COMMIT;")
            .map_err(|e| format!("COMMIT cdc enable failed: {e}")),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(format!("update cdc_capture_on failed: {e}"))
        }
    }
}

/// Atomically opens or revokes external effect admission (`effect_admission_open`) in SQLite.
pub fn set_sqlite_effect_admission(
    conn: &Connection,
    org_id: &str,
    open: bool,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("BEGIN IMMEDIATE effect admission failed: {e}"))?;
    let res = conn.execute(
        "UPDATE sys_org_local_epoch SET effect_admission_open = ?2, updated_at = ?3 WHERE org_id = ?1",
        params![org_id, i64::from(open), now_ms],
    );
    match res {
        Ok(0) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(format!("missing sys_org_local_epoch for `{org_id}`"))
        }
        Ok(_) => conn
            .execute_batch("COMMIT;")
            .map_err(|e| format!("COMMIT effect admission failed: {e}")),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(format!("update effect_admission_open failed: {e}"))
        }
    }
}

/// Commits the source write fence in a single `BEGIN IMMEDIATE` transaction so no active writers remain.
pub fn set_sqlite_write_fence(
    conn: &Connection,
    org_id: &str,
    write_fenced: bool,
    org_fence_state: &str,
    reason: Option<&str>,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("BEGIN IMMEDIATE fence failed: {e}"))?;
    let res = (|| -> Result<(), String> {
        let r1 = conn
            .execute(
                "UPDATE core_organization SET write_fence_state = ?2 WHERE id = ?1",
                params![org_id, org_fence_state],
            )
            .map_err(|e| e.to_string())?;
        let r2 = conn
            .execute(
                "UPDATE sys_org_local_epoch
                 SET write_fenced = ?2,
                     effect_admission_open = CASE
                         WHEN ?2 = 1 THEN 0
                         WHEN ?5 = 'ACTIVE' THEN 1
                         ELSE effect_admission_open
                     END,
                     fenced_reason = ?3,
                     updated_at = ?4
                 WHERE org_id = ?1",
                params![
                    org_id,
                    i64::from(write_fenced),
                    reason,
                    now_ms,
                    org_fence_state
                ],
            )
            .map_err(|e| e.to_string())?;
        if r1 == 0 || r2 == 0 {
            return Err(format!("missing org/epoch rows for `{org_id}`"));
        }
        Ok(())
    })();
    match res {
        Ok(()) => conn
            .execute_batch("COMMIT;")
            .map_err(|e| format!("COMMIT fence failed: {e}")),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

/// Promotes `placement_epoch` and `active_epoch` on SQLite and opens writes (`ACTIVE`).
pub fn promote_sqlite_local_epoch(
    conn: &Connection,
    org_id: &str,
    new_epoch: i64,
    now_ms: i64,
) -> Result<(), String> {
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("BEGIN IMMEDIATE promote failed: {e}"))?;
    let res = (|| -> Result<(), String> {
        conn.execute(
            "UPDATE core_organization SET placement_epoch = ?2, write_fence_state = 'ACTIVE' WHERE id = ?1",
            params![org_id, new_epoch],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE sys_org_local_epoch
             SET active_epoch = ?2,
                 write_fenced = 0,
                 effect_admission_open = 1,
                 fenced_reason = NULL,
                 updated_at = ?3
             WHERE org_id = ?1",
            params![org_id, new_epoch, now_ms],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })();
    match res {
        Ok(()) => conn
            .execute_batch("COMMIT;")
            .map_err(|e| format!("COMMIT promote failed: {e}")),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

/// Polls unapplied CDC entries `WHERE applied_at IS NULL ORDER BY cdc_seq ASC LIMIT <= 500`.
pub fn poll_sqlite_cdc_unapplied(
    conn: &Connection,
    org_id: &str,
    limit: usize,
) -> Result<Vec<SqliteCdcRecord>, String> {
    let capped = limit.clamp(1, SQLITE_MIGRATION_MAX_BATCH_ROWS) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT cdc_seq, org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at
             FROM sys_migration_cdc_log
             WHERE org_id = ?1 AND applied_at IS NULL
             ORDER BY cdc_seq ASC
             LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![org_id, capped], |r| {
            Ok(SqliteCdcRecord {
                cdc_seq: r.get(0)?,
                org_id: r.get(1)?,
                table_name: r.get(2)?,
                op_kind: r.get(3)?,
                pk_tuple_jcs: r.get(4)?,
                row_payload_jcs: r.get(5)?,
                old_row_payload_jcs: r.get(6)?,
                recorded_at: r.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

/// Counts unapplied CDC rows (`applied_at IS NULL`) for `org_id`.
pub fn count_sqlite_cdc_lag(conn: &Connection, org_id: &str) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM sys_migration_cdc_log WHERE org_id = ?1 AND applied_at IS NULL",
        params![org_id],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

/// Acknowledges `cdc_seqs` on SQLite source ONLY where `applied_at IS NULL`, returning the exact
/// rows newly acknowledged so source XOR digest advances strictly once per `cdc_seq`.
pub fn ack_sqlite_cdc_batch(
    conn: &Connection,
    org_id: &str,
    cdc_seqs: &[i64],
    now_ms: i64,
) -> Result<Vec<SqliteCdcRecord>, String> {
    if cdc_seqs.is_empty() {
        return Ok(Vec::new());
    }
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    let mut newly_acked = Vec::new();
    let res = (|| -> Result<(), String> {
        let mut stmt = conn
            .prepare(
                "UPDATE sys_migration_cdc_log
                 SET applied_at = ?3
                 WHERE org_id = ?1 AND cdc_seq = ?2 AND applied_at IS NULL
                 RETURNING cdc_seq, org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at",
            )
            .map_err(|e| e.to_string())?;
        for &seq in cdc_seqs {
            if let Some(rec) = stmt
                .query_row(params![org_id, seq, now_ms], |r| {
                    Ok(SqliteCdcRecord {
                        cdc_seq: r.get(0)?,
                        org_id: r.get(1)?,
                        table_name: r.get(2)?,
                        op_kind: r.get(3)?,
                        pk_tuple_jcs: r.get(4)?,
                        row_payload_jcs: r.get(5)?,
                        old_row_payload_jcs: r.get(6)?,
                        recorded_at: r.get(7)?,
                    })
                })
                .optional()
                .map_err(|e| e.to_string())?
            {
                newly_acked.push(rec);
            }
        }
        Ok(())
    })();
    match res {
        Ok(()) => {
            conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
            Ok(newly_acked)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(e)
        }
    }
}

/// Runs `PRAGMA foreign_key_check;` on SQLite and fails closed on any referential integrity violation.
pub fn verify_sqlite_foreign_keys(conn: &Connection) -> Result<(), String> {
    let mut stmt = conn
        .prepare("PRAGMA foreign_key_check;")
        .map_err(|e| e.to_string())?;
    let violations: Vec<(String, i64, String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if !violations.is_empty() {
        return Err(format!("SQLite foreign_key_check failed: {violations:?}"));
    }
    Ok(())
}

/// Exported SQLite consistent snapshot `(covered_cdc_seqs, table_rows)`.
pub type SqliteSnapshotWithBoundary = (BTreeSet<i64>, Vec<(String, Vec<Value>)>);

/// Exports a single consistent WAL snapshot of `tables` along with the exact `cdc_seq` set visible
/// inside that same snapshot (establishing a lossless boundary across concurrent writes).
pub fn export_sqlite_snapshot_with_boundary(
    conn: &Connection,
    org_id: &str,
    tables: &[&str],
) -> Result<SqliteSnapshotWithBoundary, String> {
    conn.execute_batch("BEGIN DEFERRED;")
        .map_err(|e| format!("BEGIN DEFERRED snapshot failed: {e}"))?;
    let res = (|| -> Result<SqliteSnapshotWithBoundary, String> {
        let mut covered = BTreeSet::new();
        {
            let mut stmt = conn
                .prepare("SELECT cdc_seq FROM sys_migration_cdc_log WHERE org_id = ?1")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![org_id], |r| r.get::<_, i64>(0))
                .map_err(|e| e.to_string())?;
            for r in rows {
                covered.insert(r.map_err(|e| e.to_string())?);
            }
        }
        let mut table_rows = Vec::with_capacity(tables.len());
        for &tbl in tables {
            let rows = read_sqlite_table_canonical_rows(conn, org_id, tbl)?;
            table_rows.push((tbl.to_owned(), rows));
        }
        Ok((covered, table_rows))
    })();
    let _ = conn.execute_batch("COMMIT;");
    res
}

fn sqlite_table_select_and_bools(table_name: &str) -> Result<(String, HashSet<String>), String> {
    match table_name {
        "sys_outbox" => Ok((
            "SELECT event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms, tx_xid \
             FROM sys_outbox WHERE org_id = ?1 ORDER BY event_id ASC"
                .to_owned(),
            HashSet::new(),
        )),
        "sync_entity_changelog" => Ok((
            "SELECT org_id, entity_table, id, server_commit_seq, op_kind, row_version, payload_jcs, updated_at_ms \
             FROM sync_entity_changelog WHERE org_id = ?1 ORDER BY id ASC"
                .to_owned(),
            HashSet::new(),
        )),
        "sys_external_effect_intent" => Ok((
            "SELECT org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, \
                    gateway_kind, payload_jcs, state, external_receipt_ref, updated_at_ms \
             FROM sys_external_effect_intent WHERE org_id = ?1 ORDER BY cmd_id ASC"
                .to_owned(),
            HashSet::new(),
        )),
        "custody_blob" => Ok((
            "SELECT org_id, blob_ref, sha256_hex, content_type, size_bytes, payload_bytes, \
                    hold_mode, retain_until_epoch_secs, created_at \
             FROM custody_blob WHERE org_id = ?1 ORDER BY blob_ref ASC"
                .to_owned(),
            HashSet::new(),
        )),
        other => {
            let specs = baseline_table_specs();
            let spec = specs
                .into_iter()
                .find(|s| s.name == other && (s.rls.tenant_scoped || s.rls.shared_nullable_org))
                .ok_or_else(|| format!("unsupported SQLite migration table `{other}`"))?;
            let cols_csv: String = spec
                .columns
                .iter()
                .filter(|c| {
                    !(spec.name == "core_organization"
                        && matches!(c.name, "placement_epoch" | "write_fence_state"))
                })
                .map(|c| c.name)
                .collect::<Vec<_>>()
                .join(", ");
            let order_csv = spec.primary_key.join(" ASC, ");
            let bool_cols: HashSet<String> = spec
                .columns
                .iter()
                .filter(|c| c.ty == LogicalType::BoolFlag)
                .map(|c| c.name.to_owned())
                .collect();
            Ok((
                format!(
                    "SELECT {cols_csv} FROM {} WHERE {} = ?1 ORDER BY {order_csv} ASC",
                    spec.name, spec.rls.org_column
                ),
                bool_cols,
            ))
        }
    }
}

/// Canonical text representation of JSON columns shared by snapshot, CDC and digest readers.
pub fn canonical_json_columns(
    table: &str,
    row: &mut Value,
    sqlite_text: bool,
) -> Result<(), String> {
    use std::{collections::BTreeMap, sync::OnceLock};
    static COLUMNS: OnceLock<BTreeMap<&str, Vec<&str>>> = OnceLock::new();
    let tables = COLUMNS.get_or_init(|| {
        baseline_table_specs()
            .into_iter()
            .map(|spec| {
                (
                    spec.name,
                    spec.columns
                        .iter()
                        .filter(|col| col.ty == LogicalType::SearchableJson)
                        .map(|col| col.name)
                        .collect(),
                )
            })
            .collect()
    });
    for col in tables.get(table).into_iter().flatten() {
        if let Some(value) = row.get_mut(*col)
            && !value.is_null()
        {
            let text = if sqlite_text {
                let raw = value
                    .as_str()
                    .ok_or_else(|| format!("{table}.{col}: expected JSON text"))?;
                let parsed: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
                aifina_core::canonicalize_jcs_string(&parsed)
            } else {
                aifina_core::canonicalize_jcs_string(value)
            }
            .map_err(|e| e.to_string())?;
            *value = Value::String(text);
        }
    }
    Ok(())
}

/// Reads all rows for `org_id` from `table_name` with all `INTEGER`s stringified and bools normalized.
pub fn read_sqlite_table_canonical_rows(
    conn: &Connection,
    org_id: &str,
    table_name: &str,
) -> Result<Vec<Value>, String> {
    let (sql, bool_cols) = sqlite_table_select_and_bools(table_name)?;
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let col_names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let mut out = Vec::new();
    let mut rows = stmt.query(params![org_id]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let mut obj = Map::new();
        for (idx, col) in col_names.iter().enumerate() {
            let val_ref = row.get_ref(idx).map_err(|e| e.to_string())?;
            let json_val = match val_ref {
                rusqlite::types::ValueRef::Null => Value::Null,
                rusqlite::types::ValueRef::Integer(i) => {
                    if bool_cols.contains(col.as_str()) {
                        Value::Bool(i != 0)
                    } else {
                        Value::String(i.to_string())
                    }
                }
                rusqlite::types::ValueRef::Real(_) => {
                    return Err(format!("L01 forbidden REAL column `{table_name}.{col}`"));
                }
                rusqlite::types::ValueRef::Text(b) => {
                    Value::String(String::from_utf8_lossy(b).into_owned())
                }
                rusqlite::types::ValueRef::Blob(b) => {
                    Value::String(format!("\\x{}", hex::encode(b)))
                }
            };
            obj.insert(col.clone(), json_val);
        }
        let mut row = Value::Object(obj);
        canonical_json_columns(table_name, &mut row, true)?;
        out.push(row);
    }
    Ok(out)
}

/// Enforces the `Cloud-Offline` (`sync_cursor.mode = 'CLOUD_REPLICA'`) admissibility matrix (`Material #23 §3.1`),
/// returning `409 aifina.sync.offline_authority_required` without mutating any local registers.
pub fn assert_sqlite_sync_operation_allowed(
    conn: &Connection,
    org_id: &str,
    op: OfflineSyncOperation,
) -> Result<(), ProblemDetails> {
    let mode: Option<String> = conn
        .query_row(
            "SELECT mode FROM sync_cursor WHERE org_id = ?1",
            params![org_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("failed to read sync_cursor: {e}"),
            )
        })?;

    let active_mode = mode.as_deref().unwrap_or("READ_ONLY_FENCED");
    if active_mode == "READ_ONLY_FENCED" {
        return Err(ProblemDetails::from_code(
            "aifina.sys.fenced_reconciliation",
            "local instance is READ_ONLY_FENCED",
        ));
    }
    if active_mode == "CLOUD_REPLICA"
        && matches!(
            op,
            OfflineSyncOperation::FiscalNumbering
                | OfflineSyncOperation::PostDocument
                | OfflineSyncOperation::ReverseEntry
                | OfflineSyncOperation::ClosePeriod
        )
    {
        return Err(ProblemDetails::from_code(
            "aifina.sync.offline_authority_required",
            format!(
                "operation {op:?} requires Cloud-Online server authority (forbidden in CLOUD_REPLICA)"
            ),
        ));
    }
    Ok(())
}

/// Archives a draft conflict into `sync_conflict_archive` without LWW overwrite (`Material #23 §3.1`).
#[allow(clippy::too_many_arguments)]
pub fn archive_sync_conflict(
    conn: &Connection,
    org_id: &str,
    conflict_id: &str,
    idempotency_key: &str,
    target_entity_id: &str,
    local_draft_jcs: &str,
    server_authoritative_jcs: &str,
    forked_draft_id: Option<&str>,
    detected_at_ms: i64,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO sync_conflict_archive (
             org_id, conflict_id, idempotency_key, target_entity_id,
             local_draft_jcs, server_authoritative_jcs, forked_draft_id, resolved, detected_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8)",
        params![
            org_id,
            conflict_id,
            idempotency_key,
            target_entity_id,
            local_draft_jcs,
            server_authoritative_jcs,
            forked_draft_id,
            detected_at_ms
        ],
    )
    .map_err(|e| format!("archive_sync_conflict failed: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL;
    use aifina_schema_gen::{baseline_table_specs, compile_all_sqlite_migration};

    #[test]
    fn b2_fenced_sqlite_rejects_external_effect_intent_delete_and_b1_captures_core_org_cdc()
    -> Result<(), String> {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        let base_sql =
            compile_all_sqlite_migration(&baseline_table_specs()).map_err(|e| e.to_string())?;
        conn.execute_batch(&base_sql).map_err(|e| e.to_string())?;
        conn.execute_batch(SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)
            .map_err(|e| e.to_string())?;

        let org = "org_01J00000000000000000000991";
        let ten = "ten_01J00000000000000000000991";
        conn.execute(
            "INSERT INTO core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
             VALUES (?1, 1000, 'Unit Org', 'ZZ', 'USD', 'LEGAL_ENTITY', ?2, 1, 'ACTIVE', '{}')",
            params![org, ten],
        )
        .map_err(|e| e.to_string())?;
        seed_sqlite_org_authority_and_epoch(&conn, org, 1, "lin_u1", "lin_u1", 1, 1000)?;
        enable_sqlite_cdc_capture_drained(&conn, org, 1100)?;

        // B1: updating core_organization.settings & period_locked_until emits CDC, while fence-only flip does not!
        conn.execute(
            "UPDATE core_organization SET settings = '{\"tax\":\"OSNO\"}', period_locked_until = 202606 WHERE id = ?1",
            params![org],
        )
        .map_err(|e| e.to_string())?;
        let cdc_org_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sys_migration_cdc_log WHERE org_id = ?1 AND table_name = 'core_organization'",
                params![org],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(
            cdc_org_cnt, 1,
            "B1: core_organization portable update must emit 1 CDC row"
        );
        let org_rows = read_sqlite_table_canonical_rows(&conn, org, "core_organization")?;
        assert_eq!(org_rows.len(), 1);
        assert_eq!(org_rows[0]["settings"], "{\"tax\":\"OSNO\"}");
        assert_eq!(org_rows[0]["period_locked_until"], "202606");
        assert!(org_rows[0].get("write_fence_state").is_none());
        assert!(org_rows[0].get("placement_epoch").is_none());

        // Seed a SENT and a DISPATCHING intent while unfenced.
        conn.execute(
            "INSERT INTO sys_external_effect_intent
             (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
             VALUES (?1, 'cmd_01J00000000000000000000901', 'idem_sent', 1, 1, 1, 'BANK', '{}', 'SENT', 1000),
                    (?1, 'cmd_01J00000000000000000000902', 'idem_disp', 2, 1, 1, 'BANK', '{}', 'DISPATCHING', 1000)",
            params![org],
        )
        .map_err(|e| e.to_string())?;

        // Fence source (write_fenced=1, effect_admission_open=0):
        // - fence-only core_organization flip must NOT emit extra CDC row!
        set_sqlite_write_fence(&conn, org, true, "DRAINING_FREEZE", Some("CUTOVER"), 1200)?;
        let cdc_org_after_fence: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sys_migration_cdc_log WHERE org_id = ?1 AND table_name = 'core_organization'",
                params![org],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(
            cdc_org_after_fence, 1,
            "fence-only write_fence_state flip must NOT emit spurious CDC rows"
        );

        // B2: deleting SENT intent MUST fail closed when write_fenced=1 and effect_admission_open=0!
        let del_both = conn.execute(
            "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000901'",
            params![org],
        );
        assert!(
            del_both.is_err(),
            "B2: deleting SENT intent with write_fenced=1 & effect_admission_open=0 MUST fail"
        );

        // Reopen write_fenced=0 while keeping effect_admission_open=0: DELETE still blocked, reconciliation UPDATE allowed!
        set_sqlite_write_fence(&conn, org, false, "ACTIVE", None, 1300)?;
        set_sqlite_effect_admission(&conn, org, false, 1301)?;
        let del_closed_adm = conn.execute(
            "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000901'",
            params![org],
        );
        assert!(
            del_closed_adm.is_err(),
            "B2: deleting SENT intent with effect_admission_open=0 MUST fail"
        );
        conn.execute(
            "UPDATE sys_external_effect_intent SET state = 'SENT_EXTERNAL_RECONCILED' WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000902'",
            params![org],
        )
        .map_err(|e| format!("DISPATCHING reconciliation update must succeed before write fence: {e}"))?;

        // Set write_fenced=1 with effect_admission_open=1: DELETE still blocked!
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 1 WHERE org_id = ?1",
            params![org],
        )
        .map_err(|e| e.to_string())?;
        let del_fenced_only = conn.execute(
            "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000901'",
            params![org],
        );
        assert!(
            del_fenced_only.is_err(),
            "B2: deleting SENT intent with write_fenced=1 MUST fail"
        );

        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sys_external_effect_intent WHERE org_id = ?1",
                params![org],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(remaining, 2, "B2: zero intents may be deleted while fenced");
        Ok(())
    }
}
