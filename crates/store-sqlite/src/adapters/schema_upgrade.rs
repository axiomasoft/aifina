use crate::{
    SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL as CDC_DDL, standalone_db_opener::SqliteOpenError,
};
use rusqlite::Connection;

const CDC_TABLES: &[(&str, std::ops::Range<usize>)] =
    include!(concat!(env!("OUT_DIR"), "/sqlite_cdc_ranges.rs"));

pub(super) fn install_cdc_if_enabled(
    conn: &Connection,
    tables: impl IntoIterator<Item = &'static str>,
) -> rusqlite::Result<()> {
    let enabled: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='trg_core_organization_cdc_ins')",
        [],
        |row| row.get(0),
    )?;
    if enabled {
        for name in tables {
            if let Some((_, range)) = CDC_TABLES.iter().find(|(table, _)| *table == name) {
                conn.execute_batch(&CDC_DDL[range.clone()])?;
            }
        }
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

// Build the replacement without CDC triggers. Copy only the predecessor's columns by name.
fn upgrade_seller_lines(conn: &Connection, ddl: &str) -> Result<(), SqliteOpenError> {
    let backend = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    let present:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_list('mkt_seller_report_line')
      WHERE [table]='inv_cost_consumption' GROUP BY id HAVING group_concat([from] ORDER BY seq)='org_id,origin_consumption_id'
      AND group_concat([to] ORDER BY seq)='org_id,id')", [], |r|r.get(0)).map_err(backend)?;
    if present {
        return Ok(());
    }
    let objects = table_indexes_and_triggers(conn, "mkt_seller_report_line")?;
    let cols:String=conn.query_row("SELECT group_concat(printf('%w',name)) FROM pragma_table_info('mkt_seller_report_line')",[], |r|r.get(0)).map_err(backend)?;
    let deferred: bool = conn
        .query_row("PRAGMA defer_foreign_keys", [], |r| r.get(0))
        .map_err(backend)?;
    let create = ddl
        .split_once(';')
        .ok_or_else(|| SqliteOpenError::Backend("missing line DDL".into()))?
        .0
        .replace("mkt_seller_report_line", "seller_lines_new");
    conn.execute_batch(&format!(
        "PRAGMA defer_foreign_keys=ON;
        {create};
        INSERT INTO seller_lines_new({cols}) SELECT {cols} FROM mkt_seller_report_line;
        DROP TABLE mkt_seller_report_line;
        ALTER TABLE seller_lines_new RENAME TO mkt_seller_report_line;"
    ))
    .map_err(backend)?;
    for sql in objects {
        conn.execute_batch(&sql).map_err(backend)?;
    }
    if conn
        .prepare("PRAGMA foreign_key_check")
        .and_then(|mut q| q.exists([]))
        .map_err(backend)?
    {
        return Err(SqliteOpenError::Backend(
            "seller line migration violates foreign key".into(),
        ));
    }
    conn.pragma_update(None, "defer_foreign_keys", deferred)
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
    let mut added_org_col = false;
    for (col, def) in [
        ("entity_timezone", "TEXT NOT NULL DEFAULT 'UTC'"),
        ("region_pod", "TEXT"),
        ("search_norm", "TEXT NOT NULL DEFAULT ''"),
        ("_unknown_fields", "TEXT NOT NULL DEFAULT '{}'"),
    ] {
        if has("core_organization", "id")? && !has("core_organization", col)? {
            conn.execute_batch(&format!(
                "ALTER TABLE core_organization ADD COLUMN {col} {def}"
            ))
            .map_err(|e| backend(e.to_string()))?;
            added_org_col = true;
        }
    }
    if added_org_col {
        let cdc_enabled: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='trg_core_organization_cdc_ins')",
                [],
                |row| row.get(0),
            )
            .map_err(|e| backend(e.to_string()))?;
        if cdc_enabled {
            conn.execute_batch(
                "DROP TRIGGER IF EXISTS trg_core_organization_write_admission_upd;
                 DROP TRIGGER IF EXISTS trg_core_organization_write_admission_del;
                 DROP TRIGGER IF EXISTS trg_core_organization_cdc_ins;
                 DROP TRIGGER IF EXISTS trg_core_organization_cdc_upd;
                 DROP TRIGGER IF EXISTS trg_core_organization_cdc_del;",
            )
            .map_err(|e| backend(e.to_string()))?;
            if let Some((_, range)) = CDC_TABLES
                .iter()
                .find(|(table, _)| *table == "core_organization")
            {
                conn.execute_batch(&CDC_DDL[range.clone()])
                    .map_err(|e| backend(e.to_string()))?;
            }
        }
    }
    for table in ["fin_journal_entry", "tax_return_snapshot"] {
        let mut added = false;
        for col in [
            "pinned_pack_sha256",
            "calc_wasm_sha256",
            "rule_trace_sha256",
        ] {
            if has(table, "id")? && !has(table, col)? {
                conn.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN {col} TEXT CHECK ({col} IS NULL OR length({col}) = 64)"
                ))
                .map_err(|e| backend(e.to_string()))?;
                added = true;
            }
        }
        if added {
            let cdc_enabled: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='trg_core_organization_cdc_ins')",
                    [],
                    |row| row.get(0),
                )
                .map_err(|e| backend(e.to_string()))?;
            if cdc_enabled {
                conn.execute_batch(&format!(
                    "DROP TRIGGER IF EXISTS trg_{table}_write_admission_ins;
                     DROP TRIGGER IF EXISTS trg_{table}_write_admission_upd;
                     DROP TRIGGER IF EXISTS trg_{table}_write_admission_del;
                     DROP TRIGGER IF EXISTS trg_{table}_cdc_ins;
                     DROP TRIGGER IF EXISTS trg_{table}_cdc_upd;
                     DROP TRIGGER IF EXISTS trg_{table}_cdc_del;"
                ))
                .map_err(|e| backend(e.to_string()))?;
                if let Some((_, range)) = CDC_TABLES.iter().find(|(t, _)| *t == table) {
                    conn.execute_batch(&CDC_DDL[range.clone()])
                        .map_err(|e| backend(e.to_string()))?;
                }
            }
        }
    }
    let legacy = has("agt_events", "id")? && !has("agt_events", "confirmation_id")?;
    if legacy {
        conn.execute_batch("ALTER TABLE agt_events RENAME TO agt_events_legacy;")
            .map_err(|e| backend(e.to_string()))?;
    }
    // The stock invoice link creates its composite unique index on the document line.
    use aifina_schema_gen::SchemaModule as _;
    let tables: Vec<_> = aifina_schema_gen::baseline_table_specs()
        .into_iter()
        .filter(|s| {
            matches!(
                s.name,
                "doc_header" | "doc_line" | "imp_row" | "imp_batch" | "cmd_receipt"
            )
        })
        .chain(aifina_schema_gen::migration_tables::tables())
        .chain(aifina_schema_gen::stock_tables::tables())
        .chain(aifina_schema_gen::ai_chat_tables())
        .chain(aifina_schema_gen::agent_tables::tables())
        .chain(aifina_schema_gen::legal_tables::tables())
        .chain(aifina_schema_gen::catering_tables::tables())
        .chain(aifina_schema_gen::seller_report_tables::tables())
        .chain(aifina_schema_gen::construction_tables::tables())
        .chain(aifina_schema_gen::holding_tables::tables())
        .chain(aifina_schema_gen::schemas::holding::holding_multicountry_tables())
        .chain(aifina_schema_gen::reghub_tables::tables())
        .chain(aifina_schema_gen::BitemporalPackPinSchema.tables())
        .chain(aifina_schema_gen::LeakFreeCasSchema.tables())
        .chain(aifina_schema_gen::schemas::core::multi_country::MultiCountrySchema.tables())
        .chain(aifina_schema_gen::AxiomaIntegrationsSchema.tables())
        .chain(aifina_schema_gen::AxiomaEdoSchema.tables())
        .chain(aifina_schema_gen::AxiomaBankingSchema.tables())
        .collect();
    for spec in &tables {
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(spec)
            .map_err(|e| backend(e.to_string()))?;
        if spec.name == "mkt_seller_report_line" && has(spec.name, "id")? {
            upgrade_seller_lines(conn, &ddl)?;
        }
        if legacy && spec.name == "agt_events" {
            let old = "id,org_id,run_id,tool_name,created_at_ms,arguments,result,metadata";
            conn.execute_batch(&ddl).and_then(|_|conn.execute_batch(&format!("INSERT INTO agt_events({old}) SELECT {old} FROM agt_events_legacy; DROP TABLE agt_events_legacy;"))).map_err(|e|backend(e.to_string()))?;
        }
        conn.execute_batch(&ddl)
            .map_err(|e| backend(e.to_string()))?;
    }
    let embeddings = aifina_schema_gen::scenario_tables::embedding_ddl(false)
        .map_err(|e| backend(e.to_string()))?;
    conn.execute_batch(&embeddings)
        .map_err(|e| backend(e.to_string()))?;
    install_cdc_if_enabled(conn, tables.iter().map(|spec| spec.name))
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

#[cfg(test)]
#[path = "../../build_support/cdc.rs"]
mod cdc;
pub(super) mod sdk;

/// The frozen 0003 fixture predates the cash, RegHub, and chat tables in the current CDC catalog.
#[cfg(test)]
pub(super) fn install_baseline_cdc(conn: &Connection) -> rusqlite::Result<()> {
    let primary = aifina_schema_gen::primary_doc_tables::upgrade_sql(false)
        .expect("primary document SQLite DDL");
    conn.execute_batch(&primary)?;
    super::reghub::install_reghub_tables(conn).expect("RegHub SQLite DDL");
    for table in aifina_schema_gen::ai_chat_tables() {
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&table)
            .expect("chat SQLite DDL");
        conn.execute_batch(&ddl)?;
    }
    conn.execute_batch(CDC_DDL)
}

/// Install admission and capture on the tables and column names present in a deployed fixture.
#[cfg(test)]
pub(super) fn install_predecessor_cdc(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(&CDC_DDL[..CDC_TABLES[0].1.start])?;
    let mut specs: std::collections::BTreeMap<_, _> = aifina_schema_gen::baseline_table_specs()
        .into_iter()
        .map(|spec| (spec.name, spec))
        .collect();
    let mut columns = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    for (name, range) in CDC_TABLES {
        let installed = columns
            .query_map([name], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
        if installed.is_empty() {
            continue;
        }
        let sql = &CDC_DDL[range.clone()];
        if *name == "finbridge_acc62_recon" {
            let mut sql = sql.to_owned();
            for column in aifina_schema_gen::finbridge_tables::RECON_BALANCE_COLUMNS {
                sql = sql.replace(column, &installed_column(conn, name, column)?);
            }
            conn.execute_batch(&sql)?;
        } else if let Some(mut spec) = specs.remove(name) {
            spec.columns.retain(|col| installed.contains(col.name));
            let mut triggers = String::new();
            cdc::emit_table(&mut triggers, &spec);
            conn.execute_batch(&triggers)?;
        } else {
            conn.execute_batch(sql)?;
        }
    }
    Ok(())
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
