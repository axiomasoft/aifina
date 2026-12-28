//! Rebuild predecessor relations from validated row images inside the caller's writer transaction.
use super::migration::backend;
use crate::standalone_db_opener::SqliteOpenError;
use rusqlite::Connection;
pub(super) fn replace(conn: &Connection) -> Result<(), SqliteOpenError> {
    let mixed:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM journal_upgrade_headers WHERE posting_group_id IS NULL) OR EXISTS(SELECT 1 FROM fin_group_anchor) OR EXISTS(SELECT 1 FROM fin_journal_corr_pair)",[],|r|r.get(0)).map_err(backend)?;
    if mixed {
        return Err(backend("incomplete or partially migrated journal history"));
    }
    for (table, stage) in [
        ("fin_posting_group", "journal_upgrade_groups"),
        ("fin_journal_entry", "journal_upgrade_headers"),
        ("fin_journal_line", "journal_upgrade_lines"),
    ] {
        let schema: String = conn
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name=?1 AND type='table'",
                [table],
                |r| r.get(0),
            )
            .map_err(backend)?;
        let mut statement = conn.prepare(
            "SELECT type,sql FROM sqlite_schema WHERE tbl_name=?1 AND type IN ('index','trigger') AND sql IS NOT NULL ORDER BY type,name"
        ).map_err(backend)?;
        let objects = statement
            .query_map([table], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(backend)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(backend)?;
        drop(statement);
        conn.execute_batch(&format!("DROP TABLE {table}; {schema};"))
            .map_err(backend)?;
        // Child FKs resolve against the named unique indexes while the archived rows are copied.
        for (_, sql) in objects.iter().filter(|(kind, _)| kind == "index") {
            conn.execute_batch(sql).map_err(backend)?;
        }
        conn.execute_batch(&format!(
            "INSERT INTO {table} SELECT * FROM {stage}; DROP TABLE {stage};"
        ))
        .map_err(backend)?;
        for (_, sql) in objects.iter().filter(|(kind, _)| kind == "trigger") {
            conn.execute_batch(sql).map_err(backend)?;
        }
    }
    Ok(())
}
