//! Atomic upgrade of the encrypted SQLite journal and connection-level ceiling protection.
use crate::standalone_db_opener::SqliteOpenError;
use aifina_schema_gen::{DualDbDdlCompiler, universal_journal_tables};
use rusqlite::{
    Connection, OptionalExtension,
    hooks::{AuthAction, AuthContext, Authorization},
};
pub(super) fn backend(e: impl ToString) -> SqliteOpenError {
    SqliteOpenError::Backend(e.to_string())
}
/// Install on every working connection. Only the journal line trigger may consume a ceiling.
pub(crate) fn protect_ceiling(conn: &mut Connection) -> Result<(), SqliteOpenError> {
    conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Insert { table_name }
        | AuthAction::Update { table_name, .. }
        | AuthAction::Delete { table_name }
            if table_name.eq_ignore_ascii_case("fin_storno_ceiling")
                && ctx.accessor != Some("journal_consume_ceiling") =>
        {
            Authorization::Deny
        }
        AuthAction::Insert { table_name }
        | AuthAction::Update { table_name, .. }
        | AuthAction::Delete { table_name }
            if table_name.eq_ignore_ascii_case("fin_soft_post_admission") =>
        {
            Authorization::Deny
        }
        AuthAction::CreateTempTrigger { trigger_name, .. }
        | AuthAction::DropTrigger { trigger_name, .. }
            if trigger_name.eq_ignore_ascii_case("journal_consume_ceiling") =>
        {
            Authorization::Deny
        }
        AuthAction::Pragma {
            pragma_name,
            pragma_value: Some(_),
        } if pragma_name.eq_ignore_ascii_case("writable_schema") => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .map_err(backend)
}
/// Requires the caller's existing immediate transaction.
pub fn apply_journal_migration(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(backend("journal migration requires writer transaction"));
    }
    for table in universal_journal_tables::PREDECESSOR_TABLES {
        for column in universal_journal_tables::columns(table) {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
                    [table, column.name],
                    |r| r.get(0),
                )
                .map_err(backend)?;
            if !exists {
                conn.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {}",
                    DualDbDdlCompiler::sqlite_strict_column(&column)
                ))
                .map_err(backend)?;
            }
        }
    }
    conn.execute_batch(include_str!(
        "../../../sql/universal_journal/queries/upgrade_indexes.sql"
    ))
    .map_err(backend)?;
    let legacy_filing: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='fin_tax_period_lock' AND sql LIKE '%FILED_LOCKED%')",
        [], |r| r.get(0)).map_err(backend)?;
    // Keep indexes and CDC triggers that were installed after the predecessor schema.
    let mut schema_objects = Vec::new();
    if legacy_filing {
        let mut objects = conn.prepare("SELECT sql FROM sqlite_schema WHERE tbl_name='fin_tax_period_lock' AND type IN ('trigger','index') AND sql IS NOT NULL ORDER BY type,name").map_err(backend)?;
        for row in objects
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(backend)?
        {
            schema_objects.push(row.map_err(backend)?);
        }
        drop(objects);
        conn.execute_batch("CREATE TABLE period_upgrade_filing AS SELECT * FROM fin_tax_period_lock; DROP TABLE fin_tax_period_lock;").map_err(backend)?;
    }
    for spec in aifina_schema_gen::baseline_table_specs()
        .into_iter()
        .filter(|s| s.name.starts_with("rpt_rollup_"))
    {
        if let Some(stripe) = spec.columns.iter().find(|c| c.name == "stripe") {
            let needs_column: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1) AND NOT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name='stripe')",[spec.name],|r| r.get(0)).map_err(backend)?;
            if needs_column {
                conn.execute_batch(&format!(
                    "ALTER TABLE {} ADD COLUMN {}",
                    spec.name,
                    DualDbDdlCompiler::sqlite_strict_column(stripe)
                ))
                .map_err(backend)?;
            }
        }
    }
    for table in universal_journal_tables::new_tables()
        .into_iter()
        .filter(|s| !s.name.starts_with("rpt_rollup_"))
        .chain(
            aifina_schema_gen::baseline_table_specs()
                .into_iter()
                .filter(|s| s.name.starts_with("rpt_")),
        )
    {
        conn.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&table).map_err(backend)?)
            .map_err(backend)?;
    }
    check_backfill_admission(conn)?;
    if legacy_filing {
        conn.execute_batch(include_str!("../../../sql/periods/01_lock_projection.sql"))
            .map_err(backend)?;
        for object in schema_objects {
            conn.execute_batch(&object).map_err(backend)?;
        }
    }
    super::tax_history::restore(conn)?;
    super::recovery::recover(conn)?;
    conn.execute_batch(include_str!(
        "../../../sql/universal_journal/queries/backfill_deltas.sql"
    ))
    .map_err(backend)?;
    for table in aifina_schema_gen::period_tables::new_tables() {
        conn.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&table).map_err(backend)?)
            .map_err(backend)?;
    }

    if let Some(id) = conn
        .query_row(
            include_str!("../../../sql/universal_journal/queries/legacy_group.sql"),
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(backend)?
    {
        return Err(backend(format!(
            "Cannot establish legacy journal correspondence for {id}"
        )));
    }
    let settlement_installed: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='fin_open_item' AND type='table')", [], |row| row.get(0)).map_err(backend)?;
    if settlement_installed {
        conn.execute_batch(include_str!(
            "../../../sql/universal_journal/queries/settlement_guard.sql"
        ))
        .map_err(backend)?;
    }
    conn.execute_batch(universal_journal_tables::SQLITE_GUARDS)
        .map_err(backend)
}

// The predecessor columns and delta table now exist. Check only organizations whose
// history needs recovery or backfill while the caller still holds the writer lock.
fn check_backfill_admission(conn: &Connection) -> Result<(), SqliteOpenError> {
    if !conn
        .table_exists(None, "core_organization")
        .map_err(backend)?
    {
        return Ok(());
    }
    let fenced: Option<(String, String)> = conn
        .query_row(
            "SELECT o.id, o.write_fence_state FROM core_organization o
             WHERE o.write_fence_state <> 'ACTIVE' AND (
                 EXISTS (SELECT 1 FROM fin_posting_group g
                         WHERE g.org_id = o.id AND g.recon_bridge_code IS NULL)
              OR EXISTS (SELECT 1 FROM fin_journal_entry e
                         WHERE e.org_id = o.id AND e.posting_group_id IS NULL)
              OR EXISTS (SELECT 1 FROM fin_journal_line l
                         JOIN fin_entry_seal s ON s.org_id = l.org_id AND s.entry_id = l.entry_id
                         WHERE l.org_id = o.id AND NOT EXISTS (
                             SELECT 1 FROM rpt_bucket_delta d
                             WHERE d.org_id = l.org_id AND d.source_id = l.id))
             ) LIMIT 1",
            [],
            |r| r.try_into(),
        )
        .optional()
        .map_err(backend)?;
    if let Some((org, state)) = fenced {
        return Err(backend(format!(
            "AXIOMA_PLACEMENT_FENCED: org {org} write_fence_state is {state}"
        )));
    }
    Ok(())
}
