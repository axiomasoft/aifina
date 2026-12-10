//! Idempotent SQLite 3.54+ STRICT migration for the `ru_vat_*` operational tables and guards.

use aifina_schema_gen::ru_vat_tables::{ADVANCE_ORIGINAL_CONSTRAINT, UpgradeTarget, upgrade_sql};
use rusqlite::{Connection, OptionalExtension};

use crate::adapters::schema_upgrade::table_indexes_and_triggers;
use crate::migration_cdc::verify_sqlite_foreign_keys;
use crate::standalone_db_opener::{SqliteOpenError, verify_foreign_keys_barrier};

pub(super) const ADVANCE: &str = "ru_vat_advance_ledger";
const PREDECESSOR: &str = include_str!("../../../sql/ru_vat/advance_predecessor.sql");

fn legacy_advance_objects(conn: &Connection) -> Result<Option<Vec<String>>, SqliteOpenError> {
    let installed: Option<String> = conn
        .query_row(
            "SELECT sql FROM main.sqlite_schema WHERE type='table' AND name=?1",
            [ADVANCE],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    let Some(ddl) = installed else {
        return Ok(None);
    };
    // sqlite_schema strips IF NOT EXISTS and the statement terminator.
    let predecessor = PREDECESSOR
        .trim_end_matches([';', '\n'])
        .replacen(" IF NOT EXISTS", "", 1);
    if ddl == predecessor {
        return table_indexes_and_triggers(conn, ADVANCE).map(Some);
    }
    if ddl.contains(ADVANCE_ORIGINAL_CONSTRAINT) {
        return Ok(None);
    }
    Err(SqliteOpenError::Backend(
        "unexpected ru_vat_advance_ledger CHECK or table definition".into(),
    ))
}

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
    let advance_objects = legacy_advance_objects(conn)?;
    let rebuilt = legacy || advance_objects.is_some();
    let restore_immediate = rebuilt
        && !conn
            .query_row("PRAGMA defer_foreign_keys", [], |row| row.get::<_, bool>(0))
            .map_err(backend)?;
    let sql = upgrade_sql(UpgradeTarget::Sqlite {
        legacy_snapshot_objects: objects.as_deref(),
        legacy_advance_objects: advance_objects.as_deref(),
    })
    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    conn.execute_batch(&sql).map_err(backend)?;
    if rebuilt {
        // SQLite clears pending violations when this pragma is disabled. Check the
        // rebuilt catalog first, then restore the caller's original enforcement mode.
        verify_sqlite_foreign_keys(conn).map_err(SqliteOpenError::Backend)?;
    }
    if restore_immediate {
        conn.pragma_update(None, "defer_foreign_keys", false)
            .map_err(backend)?;
    }
    Ok(())
}
