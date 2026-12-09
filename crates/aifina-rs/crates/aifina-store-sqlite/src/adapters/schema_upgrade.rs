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

pub(super) fn migration_ingest(conn: &Connection) -> Result<(), SqliteOpenError> {
    let backend = |s: String| SqliteOpenError::Backend(s);
    if conn.is_autocommit() {
        return Err(backend("migration schema requires a transaction".into()));
    }
    for spec in aifina_schema_gen::baseline_table_specs()
        .into_iter()
        .filter(|s| matches!(s.name, "imp_row" | "imp_batch"))
        .chain(aifina_schema_gen::migration_tables::tables())
        .chain(aifina_schema_gen::agent_tables::tables())
    {
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)
            .map_err(|e| backend(e.to_string()))?;
        conn.execute_batch(&ddl)
            .map_err(|e| backend(e.to_string()))?;
    }
    conn.execute_batch(aifina_org::SQLITE_STRICT_PII_VAULT_DDL)
        .map_err(|e| backend(e.to_string()))
}
