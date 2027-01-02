//! Schema-driven SQLite `STRICT` target row upsert, single-row PK pre-image fetch,
//! and delete helpers covering 100% of `MIGRATION_TABLE_DAG` tables.

use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value};

use crate::migration::table_io::{
    ColBindType, b_opt, b_req, binary_value, i_opt, i_req, s_opt, s_req, table_meta,
};
use crate::pool_factory::PgStoreError;

/// Upserts one row into SQLite `table_name` (used by `CLOUD_TO_ONPREM` / target SQLite).
pub fn upsert_sqlite_row(
    conn: &rusqlite::Connection,
    table_name: &str,
    row: &Value,
) -> Result<(), PgStoreError> {
    let meta = table_meta(table_name)?;
    // Migration already holds the writer. Standalone calls need the same boundary
    // around the pre-image read and the changed-column update.
    let tx = conn
        .is_autocommit()
        .then(|| {
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        })
        .transpose()
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    let writer = tx.as_deref().unwrap_or(conn);
    let previous = if !meta.append_only_do_nothing
        && let Some(org) = s_opt(row, &meta.org_col)
    {
        fetch_sqlite_row_by_pk(writer, &org, table_name, row)?
    } else {
        None
    };
    write_sqlite_row(writer, table_name, row, previous.as_ref())?;
    if let Some(tx) = tx {
        tx.commit()
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    }
    Ok(())
}

pub(super) fn write_sqlite_row(
    conn: &rusqlite::Connection,
    table_name: &str,
    row: &Value,
    previous: Option<&Value>,
) -> Result<(), PgStoreError> {
    let meta = table_meta(table_name)?;
    let mut keys = Vec::new();
    let mut updates = Vec::new();
    let mut params_vec: Vec<SqlValue> = Vec::with_capacity(meta.columns.len());
    for col in &meta.columns {
        if let Some(previous) = previous {
            let differs = previous.get(&col.name) != row.get(&col.name);
            let fields =
                if col.name == meta.org_col || col.name == "id" || meta.pk_cols.contains(&col.name)
                {
                    if differs {
                        return Err(PgStoreError::CutoverAborted(format!(
                            "changed SQLite replay key {table_name}.{}",
                            col.name
                        )));
                    }
                    &mut keys
                } else if differs {
                    &mut updates
                } else {
                    continue;
                };
            fields.push(format!("{} = ?{}", col.name, params_vec.len() + 1));
        }
        let v = match col.ty {
            ColBindType::Bytea => {
                binary_value(row, &col.name, col.nullable)?.map_or(SqlValue::Null, SqlValue::Blob)
            }
            ColBindType::BigInt => {
                if col.nullable {
                    match i_opt(row, &col.name)? {
                        Some(n) => SqlValue::Integer(n),
                        None => SqlValue::Null,
                    }
                } else {
                    SqlValue::Integer(i_req(row, &col.name)?)
                }
            }
            ColBindType::Bool => {
                if col.nullable {
                    match b_opt(row, &col.name)? {
                        Some(b) => SqlValue::Integer(i64::from(b)),
                        None => SqlValue::Null,
                    }
                } else {
                    SqlValue::Integer(i64::from(b_req(row, &col.name)?))
                }
            }
            ColBindType::Text
            | ColBindType::Json
            | ColBindType::Numeric
            | ColBindType::ByteaAsSqliteText
            | ColBindType::Timestamptz
            | ColBindType::Xid8 => {
                if col.nullable {
                    match s_opt(row, &col.name) {
                        Some(s) => SqlValue::Text(s),
                        None => SqlValue::Null,
                    }
                } else if col.name == "sealed_by" {
                    SqlValue::Text(
                        s_opt(row, &col.name).unwrap_or_else(|| "sys:migrator".to_owned()),
                    )
                } else if col.name == "tx_xid" {
                    SqlValue::Text(s_opt(row, &col.name).unwrap_or_else(|| "0".to_owned()))
                } else {
                    SqlValue::Text(s_req(row, &col.name)?)
                }
            }
        };
        params_vec.push(v);
    }

    // UPDATE OF origin guards fire even if an unchanged value is assigned to itself.
    let update;
    let sql = if previous.is_some() {
        if updates.is_empty() {
            return Ok(());
        }
        update = format!(
            "UPDATE {table_name} SET {} WHERE {}",
            updates.join(", "),
            keys.join(" AND ")
        );
        &update
    } else {
        meta.sqlite_upsert()
    };
    let written = conn
        .execute(sql, rusqlite::params_from_iter(params_vec))
        .map_err(|e| PgStoreError::Backend(format!("SQLite write `{table_name}` failed: {e}")))?;
    if !meta.append_only_do_nothing && written != 1 {
        return Err(PgStoreError::CutoverAborted(format!(
            "missing SQLite row during {table_name} replay"
        )));
    }
    Ok(())
}

/// Fetches a single SQLite row by primary key (stringified `i64`s, normalized bools).
pub fn fetch_sqlite_row_by_pk(
    conn: &rusqlite::Connection,
    org_id: &str,
    table_name: &str,
    pk: &Value,
) -> Result<Option<Value>, PgStoreError> {
    let meta = table_meta(table_name)?;
    let cols_csv = meta
        .columns
        .iter()
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut clauses = vec![format!("{} = ?1", meta.org_col)];
    let mut bind_vals = vec![SqlValue::Text(org_id.to_owned())];
    let mut idx = 2usize;
    for pk_col in &meta.pk_cols {
        if pk_col == &meta.org_col {
            continue;
        }
        clauses.push(format!("{pk_col} = ?{idx}"));
        bind_vals.push(SqlValue::Text(s_req(pk, pk_col)?));
        idx += 1;
    }
    let sql = format!(
        "SELECT {cols_csv} FROM {} WHERE {}",
        meta.name,
        clauses.join(" AND ")
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| PgStoreError::Backend(format!("SQLite prepare pk `{table_name}`: {e}")))?;
    let mut rows = stmt
        .query(rusqlite::params_from_iter(bind_vals))
        .map_err(|e| PgStoreError::Backend(format!("SQLite query pk `{table_name}`: {e}")))?;
    let Some(row) = rows
        .next()
        .map_err(|e| PgStoreError::Backend(format!("SQLite next pk `{table_name}`: {e}")))?
    else {
        return Ok(None);
    };

    let mut obj = Map::new();
    for (i, col) in meta.columns.iter().enumerate() {
        let val_ref = row
            .get_ref(i)
            .map_err(|e| PgStoreError::Backend(format!("SQLite col `{}`: {e}", col.name)))?;
        let json_val = match val_ref {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(n) => {
                if col.ty == ColBindType::Bool {
                    Value::Bool(n != 0)
                } else {
                    Value::String(n.to_string())
                }
            }
            rusqlite::types::ValueRef::Real(_) => {
                return Err(PgStoreError::Backend(format!(
                    "L01 forbidden REAL column `{table_name}.{}`",
                    col.name
                )));
            }
            rusqlite::types::ValueRef::Text(b) => {
                Value::String(String::from_utf8_lossy(b).into_owned())
            }
            rusqlite::types::ValueRef::Blob(b) => Value::String(format!("\\x{}", hex::encode(b))),
        };
        obj.insert(col.name.clone(), json_val);
    }
    super::table_io::portable_row(table_name, Value::Object(obj), true).map(Some)
}

/// Deletes a single SQLite row by primary key.
pub fn delete_sqlite_row(
    conn: &rusqlite::Connection,
    org_id: &str,
    table_name: &str,
    pk: &Value,
) -> Result<(), PgStoreError> {
    let meta = table_meta(table_name)?;
    let mut clauses = vec![format!("{} = ?1", meta.org_col)];
    let mut bind_vals = vec![SqlValue::Text(org_id.to_owned())];
    let mut idx = 2usize;
    for pk_col in &meta.pk_cols {
        if pk_col == &meta.org_col {
            continue;
        }
        clauses.push(format!("{pk_col} = ?{idx}"));
        bind_vals.push(SqlValue::Text(s_req(pk, pk_col)?));
        idx += 1;
    }
    let sql = format!("DELETE FROM {} WHERE {}", meta.name, clauses.join(" AND "));
    conn.execute(&sql, rusqlite::params_from_iter(bind_vals))
        .map_err(|e| PgStoreError::Backend(format!("SQLite delete `{table_name}` failed: {e}")))?;
    Ok(())
}

#[test]
fn imported_sequence_is_scoped_without_rewinding_local_writes()
-> Result<(), Box<dyn std::error::Error>> {
    let db = rusqlite::Connection::open_in_memory()?;
    let _guard =
        aifina_store_sqlite::tenant_isolation::register_context_udfs(&db, Default::default())?;
    db.execute_batch(&aifina_schema_gen::compile_all_sqlite_migration(
        &aifina_schema_gen::baseline_table_specs(),
    )?)?;
    db.execute_batch(aifina_store_sqlite::sdk_adapters::SDK_SQLITE_STRICT_SCHEMA_SQL)?;
    let local =
        "INSERT INTO sdk_info_register(org_id,register_key,valid_from,dimensions_json,values_json)
               VALUES ('resident','tax','2026-01-01','{}','{}')";
    db.execute(local, [])?;
    // An online installer may have indexed the old PK before the column upgrade.
    db.execute(
        "CREATE UNIQUE INDEX idx_sdk_info_register_org_seq ON sdk_info_register(org_id,seq)",
        [],
    )?;
    let tx = db.unchecked_transaction()?;
    aifina_store_sqlite::adapters::apply_data_plane_migrations(&tx)?;
    tx.commit()?;
    for seq in ["1", "42", "42"] {
        upsert_sqlite_row(
            &db,
            "sdk_info_register",
            &serde_json::json!({
                "seq":seq,"org_id":"incoming","register_key":"new","valid_from":"2026-01-01",
                "dimensions_json":"{}","values_json":"{}"
            }),
        )?;
    }
    db.execute(local, [])?;
    assert!(db.last_insert_rowid() > 42);
    let aligned: bool = db.query_row(
        "SELECT count(*)=2 AND count(DISTINCT org_id)=2 FROM sdk_info_register WHERE seq=1",
        [],
        |row| row.get(0),
    )?;
    assert!(aligned);
    Ok(())
}
