//! Idempotent SQLite 3.54+ STRICT migration for the `ru_vat_*` operational tables and guards.

use aifina_schema_gen::ru_vat_tables::{UpgradeTarget, upgrade_sql};
use rusqlite::Connection;

use crate::adapters::schema_upgrade::table_indexes_and_triggers;
use crate::migration_cdc::verify_sqlite_foreign_keys;
use crate::standalone_db_opener::{SqliteOpenError, verify_foreign_keys_barrier};

/// Applies the `ru_vat_*` tables and triggers on an active writer transaction, verifying FK integrity.
pub fn migrate(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(SqliteOpenError::Backend(
            "ru_vat upgrade requires an active writer transaction".into(),
        ));
    }
    verify_foreign_keys_barrier(conn)?;
    let backend = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    let legacy: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table'
             AND name='tax_vat_170_proportion_snap' AND instr(sql,'CONSTRAINT vat_170_elected_barrier')=0)",
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;
    let objects = legacy
        .then(|| table_indexes_and_triggers(conn, "tax_vat_170_proportion_snap"))
        .transpose()?;
    let restore_immediate = legacy
        && !conn
            .query_row("PRAGMA defer_foreign_keys", [], |row| row.get::<_, bool>(0))
            .map_err(backend)?;
    let sql = upgrade_sql(UpgradeTarget::Sqlite {
        legacy_snapshot_objects: objects.as_deref(),
    })
    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    conn.execute_batch(&sql).map_err(backend)?;
    if restore_immediate {
        // SQLite clears pending violations when this pragma is disabled. Check the
        // rebuilt catalog first, then restore the caller's original enforcement mode.
        verify_sqlite_foreign_keys(conn).map_err(SqliteOpenError::Backend)?;
        conn.pragma_update(None, "defer_foreign_keys", false)
            .map_err(backend)?;
    }
    Ok(())
}
