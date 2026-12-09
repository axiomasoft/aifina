use crate::standalone_db_opener::SqliteOpenError;
use aifina_schema_gen::{DualDbDdlCompiler, finbridge_tables};
use rusqlite::Connection;

pub(crate) fn install(conn: &Connection) -> Result<(), SqliteOpenError> {
    for spec in finbridge_tables::tables() {
        let sql = DualDbDdlCompiler::compile_sqlite_strict(&spec)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
        conn.execute_batch(&sql)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    }
    let fenced = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='trg_core_organization_cdc_ins')",
        [], |row| row.get::<_, bool>(0),
    ).map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    if fenced {
        conn.execute_batch(include_str!(concat!(env!("OUT_DIR"), "/finbridge_cdc.sql")))
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    }
    Ok(())
}
