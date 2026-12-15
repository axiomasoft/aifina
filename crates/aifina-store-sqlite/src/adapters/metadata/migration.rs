//! Native bootstrap and atomic upgrade use the host's immediate write transaction.
use crate::standalone_db_opener::SqliteOpenError;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use rusqlite::{Connection, OptionalExtension};
fn backend(e: impl ToString) -> SqliteOpenError {
    SqliteOpenError::Backend(e.to_string())
}
/// Initialize or upgrade metadata without performing an inner commit.
pub fn apply_metadata_migration(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(backend(
            "metadata upgrade requires an active write transaction",
        ));
    }
    let _mig = crate::adapters::settlement::migration_scope_guard();
    let installed: bool = conn
        .query_row(
            include_str!("../../../sql/metadata/is_installed.sql"),
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;
    if installed {
        let ready: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='studio_index_job') \
                 AND EXISTS(SELECT 1 FROM sqlite_schema WHERE name='reghub_capability_tokens') \
                 AND EXISTS(SELECT 1 FROM sqlite_schema WHERE name='reghub_delivery') \
                 AND EXISTS(SELECT 1 FROM sqlite_schema WHERE name='studio_promote_run') \
                 AND EXISTS(SELECT 1 FROM sqlite_schema WHERE name='ext_physical_name_map') \
                 AND EXISTS(SELECT 1 FROM sqlite_schema WHERE name='axioma_ref_tombstone') \
                 AND EXISTS(SELECT 1 FROM sqlite_schema WHERE name='ext_quarantine_backlog')",
                [],
                |row| row.get(0),
            )
            .map_err(backend)?;
        if !ready {
            for table in baseline_table_specs().into_iter().filter(|t| {
                aifina_schema_gen::reghub_tables::REGHUB_TABLES.contains(&t.name)
                    || t.name.starts_with("studio_")
                    || t.name.starts_with("cst_")
                    || matches!(
                        t.name,
                        "ext_physical_name_map" | "axioma_ref_tombstone" | "ext_quarantine_backlog"
                    )
            }) {
                let ddl = DualDbDdlCompiler::compile_sqlite_strict(&table).map_err(backend)?;
                conn.execute_batch(&ddl).map_err(backend)?;
            }
        }
        conn.execute_batch(&aifina_schema_gen::reghub_tables::read_only_guards(false))
            .map_err(backend)?;
        return Ok(());
    }
    let legacy: bool = conn
        .query_row(
            include_str!("../../../sql/metadata/has_legacy_table.sql"),
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;
    if legacy
        && let Some(id) = conn
            .query_row(
                include_str!("../../../sql/metadata/invalid_legacy.sql"),
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(backend)?
    {
        return Err(backend(format!(
            "Cannot recover legacy document or line {id}"
        )));
    }
    let upgrade: bool = conn
        .query_row(
            include_str!("../../../sql/metadata/needs_identity_upgrade.sql"),
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;
    if upgrade {
        conn.execute_batch(include_str!("../../../sql/metadata/upgrade_identities.sql"))
            .map_err(backend)?;
    }
    let line_objects = if legacy {
        let objects =
            crate::adapters::schema_upgrade::table_indexes_and_triggers(conn, "doc_line")?;
        // Rename before creating any new foreign keys that point to the canonical doc_line.
        conn.execute_batch("ALTER TABLE doc_line RENAME TO legacy_document_lines")
            .map_err(backend)?;
        objects
    } else {
        Vec::new()
    };
    for spec in baseline_table_specs() {
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&spec).map_err(backend)?;
        conn.execute_batch(&ddl).map_err(backend)?;
    }
    let upgrade: bool = conn
        .query_row(
            include_str!("../../../sql/metadata/needs_contract_upgrade.sql"),
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;
    if upgrade {
        conn.execute_batch(include_str!("../../../sql/metadata/upgrade_contracts.sql"))
            .map_err(backend)?;
    }
    if legacy {
        conn.execute_batch(include_str!("../../../sql/metadata/documents.sql"))
            .map_err(backend)?;
        conn.execute_batch(include_str!("../../../sql/metadata/restore_lines.sql"))
            .map_err(backend)?;
        for ddl in line_objects {
            conn.execute_batch(&ddl).map_err(backend)?;
        }
        let mut stmt = conn
            .prepare(include_str!("../../../sql/metadata/previous_numbers.sql"))
            .map_err(backend)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(backend)?;
        for row in rows {
            let (id, org, kind, number) = row.map_err(backend)?;
            if let Some(series) = aifina_ledger::domain::sequence::recover_series(&number)
                .map_err(|e| backend(format!("{id}: {e}")))?
                && conn
                    .execute(
                        include_str!("../../../sql/metadata/recover_watermarks.sql"),
                        rusqlite::params![
                            org,
                            kind,
                            i64::from(series.year),
                            series.node,
                            series.prefix,
                            series.width,
                            series.counter
                        ],
                    )
                    .map_err(backend)?
                    != 1
            {
                return Err(backend(format!(
                    "Conflicting number format in document {id}"
                )));
            }
        }
    }
    conn.execute_batch(&aifina_schema_gen::reghub_tables::read_only_guards(false))
        .map_err(backend)?;
    conn.execute_batch(aifina_schema_gen::METADATA_SQLITE_GUARDS)
        .map_err(backend)?;
    Ok(())
}
