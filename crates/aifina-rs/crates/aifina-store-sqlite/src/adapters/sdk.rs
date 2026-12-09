use rusqlite::{Connection, Result};

/// Install the shipped STRICT baseline into a disposable SDK test database.
pub fn check_baseline() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    db.execute_batch(include_str!(
        "../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))
}
/// Persist the latest validated project snapshot for the local inspector.
pub fn record_inspection(report: &str) -> Result<()> {
    let db = Connection::open(".aifina/dev.sqlite")?;
    db.execute_batch("PRAGMA journal_mode=WAL;CREATE TABLE IF NOT EXISTS sdk_inspector(id INTEGER PRIMARY KEY,report TEXT NOT NULL) STRICT;")?;
    db.execute("INSERT INTO sdk_inspector VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET report=excluded.report WHERE report<>excluded.report",[report])?;
    Ok(())
}
