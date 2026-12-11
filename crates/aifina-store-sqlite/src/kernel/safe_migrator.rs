//! Safe SQLite3MC migrator guards:
//! 1. Single-writer `BEGIN IMMEDIATE` enforcement (rejects deferred `BEGIN` on DDL paths).
//! 2. `VACUUM INTO` pre-migration backup snapshot strictly before destructive DDL.
//! 3. 12-step table rebuild guard enforcing `PRAGMA foreign_keys = OFF` strictly OUTSIDE `BEGIN`,
//!    `BEGIN IMMEDIATE`, `PRAGMA foreign_key_check`, and guaranteed `PRAGMA foreign_keys = ON`
//!    restoration + Barrier 3 verification outside `COMMIT`/`ROLLBACK`.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::kernel::sanitized_error::sanitize_rusqlite_error;
use crate::standalone_db_opener::{SqliteOpenError, verify_foreign_keys_barrier};

/// Minimum recommended `busy_timeout` for single-writer SQLite migrations (`5_000 ms`).
pub const MIN_MIGRATOR_BUSY_TIMEOUT_MS: u32 = 5_000;

/// Metadata returned by [`create_vacuum_into_pre_backup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteMigrationBackup {
    /// Path to the verified `VACUUM INTO` snapshot file.
    pub backup_path: PathBuf,
    /// Size of the snapshot file in bytes (`> 0`).
    pub size_bytes: u64,
}

/// Rejects deferred `BEGIN` / `BEGIN DEFERRED` statements in SQLite migration scripts so all
/// migrations acquire the single-writer lock up front via `BEGIN IMMEDIATE`.
pub fn enforce_single_writer_immediate_sql(sql: &str) -> Result<(), SqliteOpenError> {
    for raw_stmt in sql.split(';') {
        let norm = raw_stmt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_uppercase();
        if norm == "BEGIN" || norm == "BEGIN TRANSACTION" || norm.starts_with("BEGIN DEFERRED") {
            return Err(SqliteOpenError::Backend(
                "SQLite migrator requires `BEGIN IMMEDIATE` single-writer transactions; deferred `BEGIN` is forbidden".into(),
            ));
        }
    }
    Ok(())
}

/// Creates a transactional pre-migration backup via `VACUUM INTO ?1` strictly outside an open
/// transaction and verifies the resulting file is non-empty on disk.
pub fn create_vacuum_into_pre_backup(
    conn: &Connection,
    dest_path: &Path,
) -> Result<SqliteMigrationBackup, SqliteOpenError> {
    if !conn.is_autocommit() {
        return Err(SqliteOpenError::Backend(
            "VACUUM INTO pre-backup must run outside an open transaction".into(),
        ));
    }
    let dest_str = dest_path.to_str().ok_or_else(|| {
        SqliteOpenError::Backend("VACUUM INTO destination path must be valid UTF-8".into())
    })?;
    if dest_str.is_empty() || dest_str.contains('\0') || dest_str.contains("..") {
        return Err(SqliteOpenError::Backend(
            "invalid VACUUM INTO backup path".into(),
        ));
    }
    if dest_path.exists() {
        return Err(SqliteOpenError::Backend(
            "VACUUM INTO destination file already exists; supply a fresh pre-backup path".into(),
        ));
    }
    if let Some(parent) = dest_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    }

    const SQL: &str = "VACUUM INTO ?1;";
    conn.execute(SQL, [dest_str])
        .map_err(|e| SqliteOpenError::Backend(sanitize_rusqlite_error(&e, SQL).to_string()))?;

    let meta = fs::metadata(dest_path).map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    if meta.len() == 0 {
        return Err(SqliteOpenError::Backend(
            "VACUUM INTO pre-backup produced an empty file".into(),
        ));
    }
    Ok(SqliteMigrationBackup {
        backup_path: dest_path.to_path_buf(),
        size_bytes: meta.len(),
    })
}

/// Executes a SQLite 12-step table rebuild enforcing the exact documented SQLite safety sequence:
/// 1. Refuses to run if `conn` is already inside a transaction (`PRAGMA foreign_keys = OFF` is a
///    silent no-op inside `BEGIN`!).
/// 2. Optionally creates a `VACUUM INTO` pre-backup when `pre_backup_path` is provided.
/// 3. Executes `PRAGMA foreign_keys = OFF;` strictly OUTSIDE `BEGIN`.
/// 4. Opens a single-writer `BEGIN IMMEDIATE;` transaction and runs `rebuild_steps`.
/// 5. Executes `PRAGMA foreign_key_check;` inside the transaction and rolls back on any violation.
/// 6. Commits (`COMMIT;`) and unconditionally restores `PRAGMA foreign_keys = ON;` outside `BEGIN`,
///    followed by [`verify_foreign_keys_barrier`].
pub fn execute_12_step_table_rebuild<F>(
    conn: &Connection,
    pre_backup_path: Option<&Path>,
    rebuild_steps: F,
) -> Result<Option<SqliteMigrationBackup>, SqliteOpenError>
where
    F: FnOnce(&Connection) -> Result<(), SqliteOpenError>,
{
    if !conn.is_autocommit() {
        return Err(SqliteOpenError::Backend(
            "12-step table rebuild must begin in autocommit mode so `PRAGMA foreign_keys = OFF` runs outside BEGIN".into(),
        ));
    }

    let backup = match pre_backup_path {
        Some(path) => Some(create_vacuum_into_pre_backup(conn, path)?),
        None => None,
    };

    // Enforce bounded busy_timeout before acquiring single-writer lock.
    let busy_sql = format!("PRAGMA busy_timeout = {MIN_MIGRATOR_BUSY_TIMEOUT_MS};");
    conn.execute_batch(&busy_sql).map_err(|e| {
        SqliteOpenError::Backend(sanitize_rusqlite_error(&e, &busy_sql).to_string())
    })?;

    // Step 1: Disable FK enforcement strictly OUTSIDE `BEGIN`.
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .map_err(|e| {
            SqliteOpenError::Backend(
                sanitize_rusqlite_error(&e, "PRAGMA foreign_keys = OFF;").to_string(),
            )
        })?;

    // Step 2: Acquire single-writer lock immediately via `BEGIN IMMEDIATE`.
    if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE;") {
        let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
        return Err(SqliteOpenError::Backend(
            sanitize_rusqlite_error(&e, "BEGIN IMMEDIATE;").to_string(),
        ));
    }

    let outcome = rebuild_steps(conn).and_then(|()| {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check;").map_err(|e| {
            SqliteOpenError::Backend(
                sanitize_rusqlite_error(&e, "PRAGMA foreign_key_check;").to_string(),
            )
        })?;
        let has_violation = stmt.exists([]).map_err(|e| {
            SqliteOpenError::Backend(
                sanitize_rusqlite_error(&e, "PRAGMA foreign_key_check;").to_string(),
            )
        })?;
        if has_violation {
            return Err(SqliteOpenError::Backend(
                "12-step rebuild failed PRAGMA foreign_key_check; rolled back".into(),
            ));
        }
        Ok(())
    });

    match outcome {
        Ok(()) => {
            if let Err(e) = conn.execute_batch("COMMIT;") {
                let _ = conn.execute_batch("ROLLBACK;");
                let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
                return Err(SqliteOpenError::Backend(
                    sanitize_rusqlite_error(&e, "COMMIT;").to_string(),
                ));
            }
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK;");
            let _ = conn.execute_batch("PRAGMA foreign_keys = ON;");
            return Err(err);
        }
    }

    // Step 12: Restore FK enforcement strictly OUTSIDE `COMMIT` and re-verify Barrier 3.
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|e| {
            SqliteOpenError::Backend(
                sanitize_rusqlite_error(&e, "PRAGMA foreign_keys = ON;").to_string(),
            )
        })?;
    verify_foreign_keys_barrier(conn)?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_writer_guard_vacuum_into_and_12_step_rebuild_enforce_invariants()
    -> Result<(), Box<dyn std::error::Error>> {
        assert!(enforce_single_writer_immediate_sql("BEGIN; UPDATE t SET a=1; COMMIT;").is_err());
        assert!(
            enforce_single_writer_immediate_sql("BEGIN DEFERRED; UPDATE t SET a=1; COMMIT;")
                .is_err()
        );
        assert!(
            enforce_single_writer_immediate_sql("BEGIN IMMEDIATE; UPDATE t SET a=1; COMMIT;")
                .is_ok()
        );

        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("migrator_test.db");
        let backup_path = dir.path().join("pre_migration.db");
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE parent (id INTEGER PRIMARY KEY) STRICT;
             CREATE TABLE child (id INTEGER PRIMARY KEY, parent_id INTEGER NOT NULL REFERENCES parent(id)) STRICT;
             INSERT INTO parent VALUES (1);
             INSERT INTO child VALUES (10, 1);",
        )?;

        // Attempting 12-step rebuild while already inside BEGIN must fail closed.
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        assert!(execute_12_step_table_rebuild(&conn, None, |_| Ok(())).is_err());
        conn.execute_batch("ROLLBACK;")?;

        // Valid 12-step rebuild with VACUUM INTO pre-backup succeeds and restores foreign_keys=ON.
        let backup = execute_12_step_table_rebuild(&conn, Some(&backup_path), |tx| {
            let fk: i64 = tx
                .query_row("PRAGMA foreign_keys;", [], |r| r.get(0))
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            assert_eq!(fk, 0, "foreign_keys must be OFF during 12-step rebuild");
            tx.execute_batch(
                "CREATE TABLE parent_new (id INTEGER PRIMARY KEY, label TEXT NOT NULL DEFAULT 'ok') STRICT;
                 INSERT INTO parent_new (id) SELECT id FROM parent;
                 DROP TABLE parent;
                 ALTER TABLE parent_new RENAME TO parent;",
            )
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            Ok(())
        })?;
        assert!(backup.is_some_and(|b| b.size_bytes > 0 && b.backup_path.exists()));
        verify_foreign_keys_barrier(&conn)?;

        // Broken FK introduced during rebuild must roll back and still restore foreign_keys=ON!
        let bad = execute_12_step_table_rebuild(&conn, None, |tx| {
            tx.execute("INSERT INTO child VALUES (11, 999)", [])
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            Ok(())
        });
        assert!(bad.is_err());
        verify_foreign_keys_barrier(&conn)?;
        let count: i64 = conn.query_row("SELECT count(*) FROM child;", [], |r| r.get(0))?;
        assert_eq!(count, 1, "failed PRAGMA foreign_key_check must roll back");
        Ok(())
    }
}
