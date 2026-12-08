use crate::standalone_db_opener::SqliteOpenError;
use rusqlite::Connection;

/// Read application and extension objects before rebuilding their table in the writer transaction.
pub(super) fn table_indexes_and_triggers(
    conn: &Connection,
    table: &str,
) -> Result<Vec<String>, SqliteOpenError> {
    let backend = |error: rusqlite::Error| SqliteOpenError::Backend(error.to_string());
    let mut stmt = conn
        .prepare(
            "SELECT sql FROM sqlite_schema WHERE tbl_name=?1 AND type IN ('index','trigger')
         AND sql IS NOT NULL ORDER BY rowid",
        )
        .map_err(backend)?;
    stmt.query_map([table], |r| r.get(0))
        .map_err(backend)?
        .collect::<Result<_, _>>()
        .map_err(backend)
}
