//! Atomic SQLite 3.54+ STRICT CoA & `BLAKE3` dimensions upgrade migration.
//!
//! - Transfers legacy `fin_account.book_scope` from verified profiles (`MGMT_BASELINE_PROFILE_JCS`
//!   plus any canonical `CoaProfile` rows in `regc_coa_template`) before switching uniqueness.
//! - Rebuilds predecessor `fin_journal_line` tables to install real composite
//!   `(org_id, <slot>) ... ON DELETE RESTRICT` foreign keys visible in `PRAGMA foreign_key_list`.

use std::collections::BTreeMap;

use aifina_ledger::domain::coa::{BookScope, CoaProfile, MGMT_BASELINE_PROFILE_JCS};
use rusqlite::{Connection, OptionalExtension};

use super::backend;
use crate::standalone_db_opener::SqliteOpenError;

const REQUIRED_JLINE_FKS: [(&str, &str); 5] = [
    ("party_id", "party_party"),
    ("contract_id", "cat_contract"),
    ("direction_id", "ref_direction"),
    ("article_id", "ref_article"),
    ("dimension_set_id", "fin_dimension_set"),
];

/// Applies the versioned CoA & Dimensions Data Plane migration inside the caller's `BEGIN IMMEDIATE` TX,
/// transferring legacy `fin_account.book_scope` from verified baseline & installed CoA profiles.
pub fn apply_coa_dimensions_migration(conn: &Connection) -> Result<(), SqliteOpenError> {
    apply_coa_dimensions_migration_inner(conn, None)
}

/// Applies the CoA & Dimensions migration while transferring `fin_account.book_scope` from a
/// validated profile map. Any conflict aborts before switching uniqueness.
pub fn apply_coa_dimensions_migration_with_book_map(
    conn: &Connection,
    book_scope_by_code: &BTreeMap<String, BookScope>,
) -> Result<(), SqliteOpenError> {
    apply_coa_dimensions_migration_inner(conn, Some(book_scope_by_code))
}

fn apply_coa_dimensions_migration_inner(
    conn: &Connection,
    explicit_book_map: Option<&BTreeMap<String, BookScope>>,
) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(backend(
            "coa_dimensions migration requires an active BEGIN IMMEDIATE transaction",
        ));
    }

    let legacy_upgrade = !column_exists(conn, "fin_account", "book_scope")?
        || index_exists(conn, "fin_account_org_code_uq")?;

    let effective_map = if legacy_upgrade {
        match explicit_book_map {
            Some(map) => map.clone(),
            None => load_default_book_scope_map(conn)?,
        }
    } else {
        BTreeMap::new()
    };

    // 1. Pre-flight conflict validation BEFORE modifying schema.
    if let Some(bad_id) = conn
        .query_row(
            include_str!("../../../sql/coa_dimensions/queries/check_orphan_version.sql"),
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(backend)?
    {
        return Err(backend(format!(
            "ERR_COA_MIGRATION_CONFLICT: fin_account_version {bad_id} does not match fin_account (org_id, id, code)"
        )));
    }
    if let Some(bad_id) = conn
        .query_row(
            include_str!("../../../sql/coa_dimensions/queries/check_bad_version_class.sql"),
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(backend)?
    {
        return Err(backend(format!(
            "ERR_COA_MIGRATION_CONFLICT: fin_account_version {bad_id} violates account_kind or 000.OB bridge rule"
        )));
    }

    // 2. Additive column upgrades for pre-P3.2 baseline databases.
    add_column_if_missing(
        conn,
        "fin_account",
        "book_scope",
        "ALTER TABLE fin_account ADD COLUMN book_scope TEXT NOT NULL COLLATE BINARY DEFAULT 'RSBU' CHECK (book_scope IN ('RSBU', 'MGMT', 'MGMT_ELIM', 'SHARED'));",
    )?;
    if legacy_upgrade {
        for (code, scope) in &effective_map {
            conn.execute(
                include_str!("../../../sql/coa_dimensions/queries/update_account_book_scope.sql"),
                rusqlite::params![code, scope.as_str()],
            )
            .map_err(backend)?;
        }
    }
    if let Some(dup) = conn
        .query_row(
            include_str!("../../../sql/coa_dimensions/queries/check_dup_account_scope.sql"),
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(backend)?
    {
        return Err(backend(format!(
            "ERR_COA_MIGRATION_CONFLICT: duplicate (org_id, book_scope, code) {dup}"
        )));
    }

    for (col_name, ddl) in [
        (
            "disallow_negative_balance",
            "ALTER TABLE fin_account_version ADD COLUMN disallow_negative_balance INTEGER NOT NULL DEFAULT 0 CHECK (disallow_negative_balance IN (0, 1));",
        ),
        (
            "is_tax_tracked_nu",
            "ALTER TABLE fin_account_version ADD COLUMN is_tax_tracked_nu INTEGER NOT NULL DEFAULT 0 CHECK (is_tax_tracked_nu IN (0, 1));",
        ),
        (
            "fx_reval_mode",
            "ALTER TABLE fin_account_version ADD COLUMN fx_reval_mode TEXT NOT NULL COLLATE BINARY DEFAULT 'none';",
        ),
        (
            "pbu18_category",
            "ALTER TABLE fin_account_version ADD COLUMN pbu18_category TEXT NOT NULL COLLATE BINARY DEFAULT 'excluded';",
        ),
        (
            "subkonto_schema",
            "ALTER TABLE fin_account_version ADD COLUMN subkonto_schema TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(subkonto_schema) = 1);",
        ),
        (
            "reporting_role",
            "ALTER TABLE fin_account_version ADD COLUMN reporting_role TEXT NOT NULL COLLATE BINARY DEFAULT 'none';",
        ),
    ] {
        add_column_if_missing(conn, "fin_account_version", col_name, ddl)?;
    }

    for (col_name, ddl) in [
        (
            "contract_id",
            "ALTER TABLE fin_journal_line ADD COLUMN contract_id TEXT COLLATE BINARY CHECK (contract_id IS NULL OR length(contract_id) BETWEEN 30 AND 31);",
        ),
        (
            "dimension_set_id",
            "ALTER TABLE fin_journal_line ADD COLUMN dimension_set_id TEXT COLLATE BINARY CHECK (dimension_set_id IS NULL OR length(dimension_set_id) BETWEEN 30 AND 31);",
        ),
        (
            "open_item_id",
            "ALTER TABLE fin_journal_line ADD COLUMN open_item_id TEXT COLLATE BINARY CHECK (open_item_id IS NULL OR length(open_item_id) BETWEEN 30 AND 31);",
        ),
    ] {
        add_column_if_missing(conn, "fin_journal_line", col_name, ddl)?;
    }

    // 3. Apply ordered migration parts 01_accounts -> 02_dimensions -> rebuild fin_journal_line FKs -> 03_guards.
    conn.execute_batch(include_str!("../../../sql/coa_dimensions/01_accounts.sql"))
        .map_err(backend)?;
    conn.execute_batch(include_str!(
        "../../../sql/coa_dimensions/02_dimensions.sql"
    ))
    .map_err(backend)?;
    ensure_fin_journal_line_composite_fks(conn)?;
    conn.execute_batch(include_str!("../../../sql/coa_dimensions/03_guards.sql"))
        .map_err(backend)?;
    Ok(())
}

fn load_default_book_scope_map(
    conn: &Connection,
) -> Result<BTreeMap<String, BookScope>, SqliteOpenError> {
    let mut profiles: Vec<String> = vec![MGMT_BASELINE_PROFILE_JCS.to_owned()];
    if table_exists(conn, "regc_coa_template")? {
        let mut stmt = conn
            .prepare("SELECT payload FROM regc_coa_template ORDER BY id ASC;")
            .map_err(backend)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(backend)?;
        for row in rows {
            let payload = row.map_err(backend)?;
            if CoaProfile::parse_strict_jcs(&payload).is_ok() {
                profiles.push(payload);
            }
        }
    }
    let refs: Vec<&str> = profiles.iter().map(String::as_str).collect();
    CoaProfile::verified_book_scope_map(&refs).map_err(|e| backend(e.detail))
}

fn ensure_fin_journal_line_composite_fks(conn: &Connection) -> Result<(), SqliteOpenError> {
    let missing = missing_fin_journal_line_composite_fks(conn)?;
    if missing.is_empty() {
        return Ok(());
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

    let mut fk_clauses = String::new();
    for (col, parent) in &missing {
        fk_clauses.push_str(&format!(
            ",\n    FOREIGN KEY (org_id, {col}) REFERENCES {parent} (org_id, id) ON DELETE RESTRICT"
        ));
    }

    let rebuilt_ddl = format!(
        "CREATE TABLE fin_journal_line__coa_rebuild {}{fk_clauses}{};",
        &orig_sql[open_paren..last_paren],
        &orig_sql[last_paren..]
    );

    let cols: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT name FROM pragma_table_info('fin_journal_line') ORDER BY cid ASC;")
            .map_err(backend)?;
        stmt.query_map([], |r| r.get::<_, String>(0))
            .map_err(backend)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(backend)?
    };
    let col_list = cols
        .iter()
        .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(", ");

    let preserved_ddls: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT sql FROM sqlite_master
                 WHERE type IN ('index', 'trigger')
                   AND tbl_name = 'fin_journal_line'
                   AND sql IS NOT NULL
                 ORDER BY type ASC, name ASC;",
            )
            .map_err(backend)?;
        stmt.query_map([], |r| r.get::<_, String>(0))
            .map_err(backend)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(backend)?
    };

    conn.execute_batch(&rebuilt_ddl).map_err(backend)?;
    conn.execute_batch(&format!(
        "INSERT INTO fin_journal_line__coa_rebuild ({col_list}) SELECT {col_list} FROM fin_journal_line;
         DROP TABLE fin_journal_line;
         ALTER TABLE fin_journal_line__coa_rebuild RENAME TO fin_journal_line;"
    ))
    .map_err(backend)?;
    for ddl in preserved_ddls {
        conn.execute_batch(&format!("{ddl};")).map_err(backend)?;
    }

    let fk_violation: Option<String> = conn
        .query_row("PRAGMA foreign_key_check(fin_journal_line);", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()
        .map_err(backend)?;
    if let Some(tbl) = fk_violation {
        return Err(backend(format!(
            "ERR_COA_MIGRATION_CONFLICT: foreign_key_check failed on {tbl}"
        )));
    }
    if !missing_fin_journal_line_composite_fks(conn)?.is_empty() {
        return Err(backend(
            "ERR_COA_MIGRATION_CONFLICT: fin_journal_line composite FKs not installed",
        ));
    }
    Ok(())
}

fn missing_fin_journal_line_composite_fks(
    conn: &Connection,
) -> Result<Vec<(&'static str, &'static str)>, SqliteOpenError> {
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

    let mut missing = Vec::new();
    for &(col, parent) in &REQUIRED_JLINE_FKS {
        let present = by_id.values().any(|(table, on_delete, pairs)| {
            table == parent
                && on_delete.eq_ignore_ascii_case("RESTRICT")
                && pairs.len() == 2
                && pairs[0].0 == "org_id"
                && pairs[0].1 == "org_id"
                && pairs[1].0 == col
                && pairs[1].1 == "id"
        });
        if !present {
            missing.push((col, parent));
        }
    }
    Ok(missing)
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool, SqliteOpenError> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1);",
        rusqlite::params![table],
        |r| r.get(0),
    )
    .map_err(backend)
}

fn index_exists(conn: &Connection, index: &str) -> Result<bool, SqliteOpenError> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1);",
        rusqlite::params![index],
        |r| r.get(0),
    )
    .map_err(backend)
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool, SqliteOpenError> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2);",
        rusqlite::params![table, column],
        |r| r.get(0),
    )
    .map_err(backend)
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    alter_sql: &str,
) -> Result<(), SqliteOpenError> {
    if !column_exists(conn, table, column)? {
        conn.execute_batch(alter_sql).map_err(backend)?;
    }
    Ok(())
}
