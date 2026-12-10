use crate::standalone_db_opener::SqliteOpenError;
use rusqlite::Connection;

pub(super) fn install_cdc_if_enabled(conn: &Connection, triggers: &str) -> rusqlite::Result<()> {
    let enabled: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='trg_core_organization_cdc_ins')",
        [],
        |row| row.get(0),
    )?;
    if enabled {
        conn.execute_batch(triggers)?;
    }
    Ok(())
}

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
    crate::apply_sqlite_p27_partner_tx2_migrations(conn).map_err(|e| backend(e.to_string()))?;
    let has = |table: &str, col: &str| {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            [table, col],
            |r| r.get::<_, bool>(0),
        )
        .map_err(|e| backend(e.to_string()))
    };
    let grants = "agt_autonomy_grants";
    let nonnegative = "INTEGER NOT NULL DEFAULT 0";
    for (table, col, ty, check) in [
        (
            "agt_session",
            "is_tainted",
            nonnegative,
            "is_tainted IN (0,1)",
        ),
        (
            "agt_run",
            "reserved_microcredits",
            nonnegative,
            "reserved_microcredits>=0",
        ),
        (
            "agt_run",
            "captured_microcredits",
            nonnegative,
            "captured_microcredits>=0",
        ),
        (grants, "cap_minor", nonnegative, "cap_minor>=0"),
        (grants, "used_minor", nonnegative, "used_minor>=0"),
        (
            grants,
            "currency",
            "TEXT",
            "currency IS NULL OR length(currency)=3",
        ),
    ] {
        if has(table, "id")? && !has(table, col)? {
            conn.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {col} {ty} CHECK({check})"
            ))
            .map_err(|e| backend(e.to_string()))?
        }
    }
    let legacy = has("agt_events", "id")? && !has("agt_events", "confirmation_id")?;
    if legacy {
        conn.execute_batch("ALTER TABLE agt_events RENAME TO agt_events_legacy;")
            .map_err(|e| backend(e.to_string()))?;
    }
    for spec in aifina_schema_gen::baseline_table_specs()
        .into_iter()
        .filter(|s| matches!(s.name, "imp_row" | "imp_batch" | "cmd_receipt" | "doc_line"))
        .chain(aifina_schema_gen::migration_tables::tables())
        .chain(aifina_schema_gen::stock_tables::tables())
        .chain(aifina_schema_gen::agent_tables::tables())
        .chain(aifina_schema_gen::legal_tables::tables())
        .chain(aifina_schema_gen::catering_tables::tables())
        .chain(aifina_schema_gen::seller_report_tables::tables())
    {
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)
            .map_err(|e| backend(e.to_string()))?;
        if legacy && spec.name == "agt_events" {
            let old = "id,org_id,run_id,tool_name,created_at_ms,arguments,result,metadata";
            conn.execute_batch(&ddl).and_then(|_|conn.execute_batch(&format!("INSERT INTO agt_events({old}) SELECT {old} FROM agt_events_legacy; DROP TABLE agt_events_legacy;"))).map_err(|e|backend(e.to_string()))?;
        }
        conn.execute_batch(&ddl)
            .map_err(|e| backend(e.to_string()))?;
    }
    install_cdc_if_enabled(
        conn,
        include_str!(concat!(env!("OUT_DIR"), "/resto_cdc.sql")),
    )
    .map_err(|e| backend(e.to_string()))?;
    conn.execute_batch(aifina_org::SQLITE_STRICT_PII_VAULT_DDL)
        .map_err(|e| backend(e.to_string()))
}

#[test]
fn assistant_metering_sqlite_install_and_foreign_session() -> Result<(), Box<dyn std::error::Error>>
{
    let mut db = Connection::open_in_memory()?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction()?;
    migration_ingest(&tx)?;
    let strict: bool = tx.query_row(
        "SELECT strict FROM pragma_table_list WHERE name='cllm_metering_records'",
        [],
        |r| r.get(0),
    )?;
    assert!(strict);
    tx.execute_batch("CREATE TABLE IF NOT EXISTS core_organization(id TEXT PRIMARY KEY) STRICT; INSERT INTO core_organization(id) VALUES('org_00000000000000000000000001'),('org_00000000000000000000000002'); INSERT INTO agt_session(org_id,id,actor_id,created_at_ms) VALUES('org_00000000000000000000000001','ses_00000000000000000000000003','act_00000000000000000000000004',1)")?;
    assert!(tx.execute("INSERT INTO agt_taint_envelope(org_id,id,session_id,pii_surrogate_vault_cipher) VALUES('org_00000000000000000000000002','vlt_00000000000000000000000005','ses_00000000000000000000000003',zeroblob(40))",[]).is_err());
    Ok(())
}

/// Preserve data, indexes and checks when changing a column's namespace.
/// Table and target are fixed migration identifiers. Discover the unique predecessor by suffix.
pub(super) fn rename_prefixed_column(
    conn: &Connection,
    table: &'static str,
    target: &'static str,
) -> rusqlite::Result<()> {
    let old = installed_column(conn, table, target)?;
    if old != target {
        let quoted = old.replace('"', "\"\"");
        conn.execute_batch(&format!(
            r#"ALTER TABLE {table} RENAME COLUMN "{quoted}" TO {target}"#
        ))?;
    }
    Ok(())
}

pub(super) fn installed_column(
    conn: &Connection,
    table: &str,
    target: &str,
) -> rusqlite::Result<String> {
    let suffix = target.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    conn.query_row(
        "SELECT min(name) FROM pragma_table_info(?1) WHERE substr(name, -length(?2))=?2 HAVING count(*)=1",
        [table, suffix], |row| row.get(0),
    )
}

/// Generate predecessor test triggers against the columns in the archived schema.
#[cfg(test)]
pub(super) fn predecessor_recon_cdc(conn: &Connection, cdc: &str) -> rusqlite::Result<String> {
    let mut cdc = cdc.to_owned();
    for column in aifina_schema_gen::finbridge_tables::RECON_BALANCE_COLUMNS {
        let installed = installed_column(conn, "finbridge_acc62_recon", column)?;
        cdc = cdc.replace(column, &installed);
    }
    Ok(cdc)
}

#[test]
fn namespace_upgrade_preserves_reconciliation_balances() -> rusqlite::Result<()> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("BEGIN; CREATE TABLE balance(id TEXT PRIMARY KEY, source_open_ar_minor INTEGER NOT NULL CHECK(source_open_ar_minor>=0));
        INSERT INTO balance VALUES ('checkpoint',4200);")?;
    for _ in 0..2 {
        rename_prefixed_column(&conn, "balance", "subledger_open_ar_minor")?;
    }
    let balance: i64 = conn.query_row(
        "SELECT subledger_open_ar_minor FROM balance WHERE id='checkpoint'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(balance, 4200);
    assert!(
        conn.execute("INSERT INTO balance VALUES ('new',-1)", [])
            .is_err()
    );
    Ok(())
}
