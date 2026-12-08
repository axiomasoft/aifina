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
