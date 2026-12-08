//! Idempotent SQLite 3.54+ STRICT migration for the 7 `ru_vat_*` operational tables and guards.

use rusqlite::Connection;

use crate::standalone_db_opener::{SqliteOpenError, verify_foreign_keys_barrier};

/// Applies the `ru_vat_*` tables and triggers on an active writer transaction, verifying FK integrity.
pub fn migrate(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(SqliteOpenError::Backend(
            "ru_vat upgrade requires an active writer transaction".into(),
        ));
    }
    let backend = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    let sql = aifina_schema_gen::ru_vat_tables::upgrade_sql(false)
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    conn.execute_batch(&sql).map_err(backend)?;
    verify_foreign_keys_barrier(conn)
}
