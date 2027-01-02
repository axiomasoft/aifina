use super::*;

/// Exported SQLite consistent snapshot `(covered_cdc_seqs, table_rows)`.
pub type SqliteSnapshotWithBoundary = (BTreeSet<i64>, Vec<(String, Vec<Value>)>);

/// Exports a single consistent WAL snapshot of `tables` along with the exact `cdc_seq` set visible
/// inside that same snapshot (establishing a lossless boundary across concurrent writes).
pub fn export_sqlite_snapshot_with_boundary(
    conn: &Connection,
    org_id: &str,
    tables: &[&str],
) -> Result<SqliteSnapshotWithBoundary, String> {
    export_snapshot(conn, org_id, tables, |_| Ok(())).map(|(snapshot, ())| snapshot)
}

/// Exports the organization sync cursor from the same WAL snapshot as the rows and CDC boundary.
pub fn export_sqlite_snapshot_with_sync_seq(
    conn: &Connection,
    org_id: &str,
    tables: &[&str],
) -> Result<(SqliteSnapshotWithBoundary, i64), String> {
    export_snapshot(conn, org_id, tables, |tx| {
        tx.query_row(
            "SELECT COALESCE((SELECT last_commit_seq FROM sys_tenant_sync_seq WHERE org_id = ?1), 0)",
            [org_id],
            |r| r.get(0),
        )
    })
}

fn export_snapshot<T>(
    conn: &Connection,
    org_id: &str,
    tables: &[&str],
    read_cursor: impl FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<T>,
) -> Result<(SqliteSnapshotWithBoundary, T), String> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Deferred)
        .map_err(|e| format!("BEGIN DEFERRED snapshot failed: {e}"))?;
    if tables.iter().any(|name| name.starts_with("sdk_")) {
        super::verify_sdk_migration_scope(&tx)?;
    }
    let covered = tx
        .prepare("SELECT cdc_seq FROM sys_migration_cdc_log WHERE org_id = ?1")
        .and_then(|mut stmt| stmt.query_map([org_id], |r| r.get(0))?.collect())
        .map_err(|e| e.to_string())?;
    let mut table_rows = Vec::with_capacity(tables.len());
    for &table in tables {
        let rows = read_sqlite_table_canonical_rows(&tx, org_id, table)?;
        table_rows.push((table.to_owned(), rows));
    }
    let cursor = read_cursor(&tx).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(((covered, table_rows), cursor))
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
            use aifina_schema_gen::sdk_domain_tables::{Storage, tenant_tables};
            if let Some(table) = tenant_tables().find(|t| t.name == other) {
                let cols = table.columns().map(|(name, _, _)| name).collect::<Vec<_>>().join(", ");
                let order = table.primary_key.join(", ");
                let bools = table.columns().filter(|(_, ty, _)| *ty == Storage::Bool)
                    .map(|(name, _, _)| name.to_owned()).collect();
                return Ok((format!("SELECT {cols} FROM {} WHERE org_id = ?1 ORDER BY {order}", table.name), bools));
            }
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
    canonical_rows(conn, table_name, &sql, &bool_cols, [org_id])
}

/// Reads only the requested Merkle buckets, using the migration catalog's bucket column.
pub fn read_sqlite_table_bucket_rows(
    conn: &Connection,
    org_id: &str,
    table_name: &str,
    bucket_column: &str,
    buckets: &[String],
) -> Result<Vec<Value>, String> {
    let (select, bool_cols) = sqlite_table_select_and_bools(table_name)?;
    let column = bucket_column.replace('"', "\"\"");
    let sql = format!(
        "SELECT t.* FROM ({select}) t
         WHERE COALESCE(substr(t.\"{column}\", instr(t.\"{column}\", '_') + 1, 6), '000000')
               IN (SELECT value FROM json_each(?2))"
    );
    let keys = serde_json::to_string(buckets).map_err(|e| e.to_string())?;
    canonical_rows(conn, table_name, &sql, &bool_cols, [org_id, &keys])
}

fn canonical_rows(
    conn: &Connection,
    table_name: &str,
    sql: &str,
    bool_cols: &HashSet<String>,
    bindings: impl rusqlite::Params,
) -> Result<Vec<Value>, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let col_names: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    let mut out = Vec::new();
    let mut rows = stmt.query(bindings).map_err(|e| e.to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::functions::FunctionFlags;

    #[test]
    fn sync_cursor_and_exported_rows_share_the_cdc_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        let file = tempfile::NamedTempFile::new()?;
        let db = Connection::open(file.path())?;
        let writer = Connection::open(file.path())?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA trusted_schema = ON;
             CREATE TABLE sys_tenant_sync_seq(org_id TEXT PRIMARY KEY, last_commit_seq INTEGER);
             INSERT INTO sys_tenant_sync_seq VALUES ('source', 17), ('sibling', 40);
             CREATE VIEW sys_migration_cdc_log AS
                 SELECT org_id, advance_writer(last_commit_seq) AS cdc_seq FROM sys_tenant_sync_seq;
             CREATE VIEW sys_outbox AS SELECT org_id, 'evt' AS event_id, 'sync' AS topic,
                 '{}' AS payload_jcs, 'PENDING' AS status, last_commit_seq AS occurred_at_ms,
                 0 AS created_at_ms, 0 AS tx_xid FROM sys_tenant_sync_seq;",
        )?;
        db.create_scalar_function(
            "advance_writer",
            1,
            FunctionFlags::SQLITE_UTF8,
            move |ctx| {
                writer.execute(
                    "UPDATE sys_tenant_sync_seq SET last_commit_seq = 18 WHERE org_id = 'source'",
                    [],
                )?;
                ctx.get::<i64>(0)
            },
        )?;

        let ((covered, tables), seq) =
            export_sqlite_snapshot_with_sync_seq(&db, "source", &["sys_outbox"])?;
        assert_eq!(covered, BTreeSet::from([17]));
        assert_eq!(tables[0].1.len(), 1);
        assert_eq!(tables[0].1[0]["occurred_at_ms"], "17");
        assert_eq!(seq, 17);
        let latest: i64 = db.query_row(
            "SELECT last_commit_seq FROM sys_tenant_sync_seq WHERE org_id = 'source'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(latest, 18);
        let (_, empty_seq) = export_sqlite_snapshot_with_sync_seq(&db, "absent", &[])?;
        assert_eq!(empty_seq, 0);
        Ok(())
    }

    #[test]
    fn boundary_only_export_works_without_a_sync_cursor_table()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE sys_migration_cdc_log(org_id TEXT, cdc_seq INTEGER);
                          INSERT INTO sys_migration_cdc_log VALUES ('source', 8);",
        )?;
        assert_eq!(
            export_sqlite_snapshot_with_boundary(&db, "source", &[])?,
            (BTreeSet::from([8]), vec![])
        );
        assert!(export_sqlite_snapshot_with_sync_seq(&db, "source", &[]).is_err());
        assert!(db.is_autocommit());
        Ok(())
    }
}
