//! Atomic SQLite 3.54+ STRICT settlement migration (clean install & P3.3 upgrade)
//! and connection-level authorizer enforcing trigger-only `fin_open_item` mutations.

use std::cell::Cell;
use std::collections::BTreeMap;

use aifina_schema_gen::{DualDbDdlCompiler, fx_revaluation_tables, settlement_tables};
use rusqlite::{
    Connection, OptionalExtension,
    hooks::{AuthAction, AuthContext, Authorization},
};

use crate::standalone_db_opener::SqliteOpenError;

thread_local! {
    static IN_SETTLEMENT_MIGRATION: Cell<bool> = const { Cell::new(false) };
}

struct MigrationScopeGuard;

impl MigrationScopeGuard {
    fn enter() -> Self {
        IN_SETTLEMENT_MIGRATION.with(|flag| flag.set(true));
        Self
    }
}

impl Drop for MigrationScopeGuard {
    fn drop(&mut self) {
        IN_SETTLEMENT_MIGRATION.with(|flag| flag.set(false));
    }
}

fn backend(e: impl ToString) -> SqliteOpenError {
    SqliteOpenError::Backend(e.to_string())
}

/// Installs the hardened SQLite connection authorizer protecting `fin_storno_ceiling`,
/// `fin_soft_post_admission`, `fin_open_item` (trigger-only UPDATE, no DELETE), and critical triggers.
pub fn install_connection_authorizer(conn: &mut Connection) -> Result<(), SqliteOpenError> {
    conn.authorizer(Some(|ctx: AuthContext<'_>| {
        let migrating = IN_SETTLEMENT_MIGRATION.with(Cell::get);
        match ctx.action {
            AuthAction::Insert { table_name }
            | AuthAction::Update { table_name, .. }
            | AuthAction::Delete { table_name }
                if table_name.eq_ignore_ascii_case("fin_storno_ceiling")
                    && ctx.accessor != Some("journal_consume_ceiling") =>
            {
                Authorization::Deny
            }
            AuthAction::Insert { table_name }
                if (table_name.eq_ignore_ascii_case("fin_soft_post_admission")
                    || table_name.eq_ignore_ascii_case("fin_period_reopen_approval")
                    || table_name.eq_ignore_ascii_case("fin_tax_amended_delta")
                    || table_name.eq_ignore_ascii_case("fin_tax_amended_snapshot_link"))
                    && ctx.accessor.is_none()
                    && crate::adapters::periods::admission::issuing() =>
            {
                Authorization::Allow
            }
            AuthAction::Insert { table_name }
            | AuthAction::Update { table_name, .. }
            | AuthAction::Delete { table_name }
                if table_name.eq_ignore_ascii_case("fin_soft_post_admission")
                    || table_name.eq_ignore_ascii_case("fin_period_reopen_approval")
                    || table_name.eq_ignore_ascii_case("fin_tax_amended_delta")
                    || table_name.eq_ignore_ascii_case("fin_tax_amended_snapshot_link") =>
            {
                Authorization::Deny
            }
            AuthAction::Update { table_name, .. }
                if table_name.eq_ignore_ascii_case("fin_open_item")
                    && !matches!(
                        ctx.accessor,
                        Some(
                            "trg_sqlite_fin_settlement_leg_apply_delta"
                                | "trg_sqlite_fin_fx_revaluation_apply_delta"
                        )
                    ) =>
            {
                Authorization::Deny
            }
            AuthAction::Delete { table_name }
                if !migrating && table_name.eq_ignore_ascii_case("fin_open_item") =>
            {
                Authorization::Deny
            }
            AuthAction::CreateTempTrigger { trigger_name, .. }
            | AuthAction::DropTrigger { trigger_name, .. }
                if !migrating
                    && (trigger_name.eq_ignore_ascii_case("journal_consume_ceiling")
                        || trigger_name
                            .eq_ignore_ascii_case("trg_sqlite_fin_settlement_leg_apply_delta")
                        || trigger_name
                            .eq_ignore_ascii_case("trg_sqlite_fin_settlement_batch_seal")
                        || trigger_name.eq_ignore_ascii_case(
                            "trg_sqlite_fin_line_02_storno_unalloc_guard",
                        )
                        || trigger_name
                            .eq_ignore_ascii_case("trg_sqlite_fin_fx_revaluation_apply_delta")
                        || trigger_name
                            .eq_ignore_ascii_case("trg_sqlite_worm_fin_fx_revaluation_upd")
                        || trigger_name
                            .eq_ignore_ascii_case("trg_sqlite_worm_fin_fx_revaluation_del")) =>
            {
                Authorization::Deny
            }
            AuthAction::Pragma {
                pragma_name,
                pragma_value: Some(value),
            } if pragma_name.eq_ignore_ascii_case("recursive_triggers")
                && !matches!(
                    value.to_ascii_lowercase().as_str(),
                    "1" | "on" | "yes" | "true"
                ) =>
            {
                Authorization::Deny
            }
            AuthAction::Pragma {
                pragma_name,
                pragma_value: Some(_),
            } if pragma_name.eq_ignore_ascii_case("writable_schema") => Authorization::Deny,
            _ => Authorization::Allow,
        }
    }))
    .map_err(backend)
}

/// Applies the settlement Data Plane upgrade inside the caller's active `BEGIN IMMEDIATE` TX.
///
/// Rebuilds predecessor `fin_journal_line` when the composite FK to `fin_open_item(org_id, book_code, id)`
/// is missing, preserving all sealed rows, `fin_journal_corr_pair` rows, indexes, and triggers.
pub fn apply_settlement_migration(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(backend(
            "settlement migration requires an active BEGIN IMMEDIATE transaction",
        ));
    }
    let _guard = MigrationScopeGuard::enter();

    for table in settlement_tables::new_tables() {
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&table).map_err(backend)?;
        conn.execute_batch(&ddl).map_err(backend)?;
    }

    ensure_fin_journal_line_open_item_fk(conn)?;
    ensure_fin_open_item_fx_bounds(conn)?;

    for table in fx_revaluation_tables::new_tables() {
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&table).map_err(backend)?;
        conn.execute_batch(&ddl).map_err(backend)?;
    }

    conn.execute_batch(settlement_tables::SQLITE_GUARDS)
        .map_err(backend)?;
    conn.execute_batch(fx_revaluation_tables::SQLITE_GUARDS)
        .map_err(backend)?;

    for tbl in ["fin_journal_line", "fin_open_item", "fin_settlement_leg"] {
        let fk_violation: Option<String> = conn
            .query_row(&format!("PRAGMA foreign_key_check({tbl});"), [], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .map_err(backend)?;
        if let Some(bad) = fk_violation {
            return Err(backend(format!(
                "ERR_SETTLEMENT_MIGRATION_CONFLICT: foreign_key_check failed on {bad}"
            )));
        }
    }
    if !has_open_item_composite_fk(conn)? {
        return Err(backend(
            "ERR_SETTLEMENT_MIGRATION_CONFLICT: fin_journal_line open_item_id FK not installed",
        ));
    }
    Ok(())
}

fn ensure_fin_open_item_fx_bounds(conn: &Connection) -> Result<(), SqliteOpenError> {
    let orig_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'fin_open_item';",
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;
    if orig_sql.contains("fx_settlement_mode = 'NONE'") {
        return Ok(());
    }
    let open_item_spec = settlement_tables::new_tables()
        .into_iter()
        .find(|t| t.name == "fin_open_item")
        .ok_or_else(|| backend("fin_open_item spec missing"))?;
    let compiled = DualDbDdlCompiler::compile_sqlite_strict(&open_item_spec).map_err(backend)?;
    let start = compiled
        .find("CREATE TABLE IF NOT EXISTS fin_open_item")
        .ok_or_else(|| backend("malformed fin_open_item DDL: missing CREATE TABLE"))?;
    let end = compiled[start..]
        .find("STRICT;")
        .ok_or_else(|| backend("malformed fin_open_item DDL: missing STRICT;"))?;
    let create_stmt = compiled[start..start + end + "STRICT;".len()].replacen(
        "CREATE TABLE IF NOT EXISTS fin_open_item",
        "CREATE TABLE fin_open_item__fx_rebuild",
        1,
    );
    let col_list = table_columns(conn, "fin_open_item")?.join(", ");
    let preserved_ddls = table_indexes_and_triggers(conn, "fin_open_item")?;
    let dependents = referencing_objects_for_table(conn, "fin_open_item")?;

    conn.execute_batch("PRAGMA defer_foreign_keys = ON;")
        .map_err(backend)?;
    conn.execute_batch(&create_stmt).map_err(backend)?;
    for (kind, name, _) in dependents.iter().rev() {
        let kw = if kind == "view" { "VIEW" } else { "TRIGGER" };
        conn.execute_batch(&format!(
            "DROP {kw} IF EXISTS \"{}\";",
            name.replace('"', "\"\"")
        ))
        .map_err(backend)?;
    }
    conn.execute_batch(&format!(
        "INSERT INTO fin_open_item__fx_rebuild ({col_list}) SELECT {col_list} FROM fin_open_item;
         DROP TABLE fin_open_item;
         ALTER TABLE fin_open_item__fx_rebuild RENAME TO fin_open_item;"
    ))
    .map_err(backend)?;
    for ddl in preserved_ddls {
        conn.execute_batch(&format!("{ddl};")).map_err(backend)?;
    }
    for (_, _, obj_sql) in dependents {
        conn.execute_batch(&format!("{obj_sql};"))
            .map_err(backend)?;
    }
    Ok(())
}

fn has_open_item_composite_fk(conn: &Connection) -> Result<bool, SqliteOpenError> {
    type FkSpec = (String, String, Vec<(String, String)>);
    let mut by_id: BTreeMap<i64, FkSpec> = BTreeMap::new();
    let mut stmt = conn
        .prepare(
            "SELECT id, \"table\", \"from\", \"to\", on_delete
             FROM pragma_foreign_key_list('fin_journal_line')
             ORDER BY id ASC, seq ASC;",
        )
        .map_err(backend)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map_err(backend)?;
    for row in rows {
        let (id, table, from, to, on_delete) = row.map_err(backend)?;
        by_id
            .entry(id)
            .or_insert_with(|| (table, on_delete, Vec::new()))
            .2
            .push((from, to));
    }
    Ok(by_id.values().any(|(table, on_delete, pairs)| {
        table == "fin_open_item"
            && on_delete.eq_ignore_ascii_case("RESTRICT")
            && pairs.len() == 3
            && pairs[0] == ("org_id".to_owned(), "org_id".to_owned())
            && pairs[1] == ("book_code".to_owned(), "book_code".to_owned())
            && pairs[2] == ("open_item_id".to_owned(), "id".to_owned())
    }))
}

fn ensure_fin_journal_line_open_item_fk(conn: &Connection) -> Result<(), SqliteOpenError> {
    if has_open_item_composite_fk(conn)? {
        return Ok(());
    }
    let has_corr_pair: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'fin_journal_corr_pair');",
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;

    let mut corr_ddl: Option<String> = None;
    let mut corr_cols_csv = String::new();
    let mut corr_extras: Vec<String> = Vec::new();
    if has_corr_pair {
        corr_ddl = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'fin_journal_corr_pair';",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(backend)?;
        let cols = table_columns(conn, "fin_journal_corr_pair")?;
        corr_cols_csv = cols.join(", ");
        corr_extras = table_indexes_and_triggers(conn, "fin_journal_corr_pair")?;
        conn.execute_batch(
            "CREATE TABLE _settlement_mig_corr_pair AS SELECT * FROM fin_journal_corr_pair;
             DROP TABLE fin_journal_corr_pair;",
        )
        .map_err(backend)?;
    }

    let orig_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'fin_journal_line';",
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;
    let open_paren = orig_sql
        .find('(')
        .ok_or_else(|| backend("malformed fin_journal_line DDL: missing '('"))?;
    let last_paren = orig_sql
        .rfind(')')
        .ok_or_else(|| backend("malformed fin_journal_line DDL: missing ')'"))?;
    let fk_clause = ",\n    FOREIGN KEY (org_id, book_code, open_item_id) REFERENCES fin_open_item (org_id, book_code, id) ON DELETE RESTRICT";
    let rebuilt_ddl = format!(
        "CREATE TABLE fin_journal_line__settlement_rebuild {}{fk_clause}{};",
        &orig_sql[open_paren..last_paren],
        &orig_sql[last_paren..]
    );
    let col_list = table_columns(conn, "fin_journal_line")?.join(", ");
    let preserved_ddls = table_indexes_and_triggers(conn, "fin_journal_line")?;
    let dependents = referencing_objects_for_table(conn, "fin_journal_line")?;

    conn.execute_batch(&rebuilt_ddl).map_err(backend)?;
    for (kind, name, _) in dependents.iter().rev() {
        let kw = if kind == "view" { "VIEW" } else { "TRIGGER" };
        conn.execute_batch(&format!(
            "DROP {kw} IF EXISTS \"{}\";",
            name.replace('"', "\"\"")
        ))
        .map_err(backend)?;
    }
    conn.execute_batch(&format!(
        "INSERT INTO fin_journal_line__settlement_rebuild ({col_list}) SELECT {col_list} FROM fin_journal_line;
         DROP TABLE fin_journal_line;
         ALTER TABLE fin_journal_line__settlement_rebuild RENAME TO fin_journal_line;"
    ))
    .map_err(backend)?;
    for ddl in preserved_ddls {
        conn.execute_batch(&format!("{ddl};")).map_err(backend)?;
    }
    for (_, _, obj_sql) in dependents {
        conn.execute_batch(&format!("{obj_sql};"))
            .map_err(backend)?;
    }

    if let Some(ddl) = corr_ddl {
        conn.execute_batch(&format!("{ddl};")).map_err(backend)?;
        conn.execute_batch(&format!(
            "INSERT INTO fin_journal_corr_pair ({corr_cols_csv}) SELECT {corr_cols_csv} FROM _settlement_mig_corr_pair;
             DROP TABLE _settlement_mig_corr_pair;"
        ))
        .map_err(backend)?;
        for extra in corr_extras {
            conn.execute_batch(&format!("{extra};")).map_err(backend)?;
        }
    }
    Ok(())
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<String>, SqliteOpenError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT name FROM pragma_table_info('{table}') ORDER BY cid ASC;"
        ))
        .map_err(backend)?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(backend)?;
    rows.map(|r| {
        r.map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
            .map_err(backend)
    })
    .collect()
}

fn table_indexes_and_triggers(
    conn: &Connection,
    table: &str,
) -> Result<Vec<String>, SqliteOpenError> {
    let mut stmt = conn
        .prepare(
            "SELECT sql FROM sqlite_master
             WHERE type IN ('index', 'trigger') AND tbl_name = ?1 AND sql IS NOT NULL
             ORDER BY type ASC, name ASC;",
        )
        .map_err(backend)?;
    let rows = stmt
        .query_map([table], |r| r.get::<_, String>(0))
        .map_err(backend)?;
    rows.map(|r| r.map_err(backend)).collect()
}

fn referencing_objects_for_table(
    conn: &Connection,
    table: &str,
) -> Result<Vec<(String, String, String)>, SqliteOpenError> {
    let pattern = format!("%{table}%");
    let mut stmt = conn
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
             WHERE type IN ('trigger', 'view') AND tbl_name <> ?1 AND sql IS NOT NULL
               AND (sql LIKE ?2 OR tbl_name IN (SELECT name FROM sqlite_master WHERE type = 'view' AND sql LIKE ?2))
             ORDER BY CASE WHEN type = 'view' THEN 0 ELSE 1 END, name ASC;",
        )
        .map_err(backend)?;
    let rows = stmt
        .query_map(rusqlite::params![table, pattern], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(backend)?;
    rows.map(|r| r.map_err(backend)).collect()
}
