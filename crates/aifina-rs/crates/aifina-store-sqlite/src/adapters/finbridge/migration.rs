use crate::{
    migration_cdc::verify_sqlite_foreign_keys,
    standalone_db_opener::{SqliteOpenError, verify_foreign_keys_barrier},
};
use aifina_schema_gen::{DualDbDdlCompiler, finbridge_tables};
use rusqlite::Connection;

fn backend(e: impl ToString) -> SqliteOpenError {
    SqliteOpenError::Backend(e.to_string())
}

pub(crate) fn install(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(backend("FinBridge install requires the writer transaction"));
    }
    let deployed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='uq_finbridge_quarantine_economic' AND tbl_name='finbridge_quarantine')",
        [], |row| row.get(0),
    ).map_err(backend)?;
    for spec in finbridge_tables::tables() {
        let sql = DualDbDdlCompiler::compile_sqlite_strict(&spec).map_err(backend)?;
        if deployed && spec.name == "finbridge_quarantine" {
            rebuild_openings(conn, &sql)?;
        } else {
            conn.execute_batch(&sql).map_err(backend)?;
        }
    }
    let table = "finbridge_acc62_recon";
    let first = finbridge_tables::RECON_BALANCE_COLUMNS[0];
    if super::super::schema_upgrade::installed_column(conn, table, first).map_err(backend)? != first
    {
        // ALTER rewrites column references, but the CDC payload also contains literal JSON keys.
        for op in ["ins", "upd", "del"] {
            conn.execute_batch(&format!("DROP TRIGGER IF EXISTS trg_{table}_cdc_{op}"))
                .map_err(backend)?;
        }
    }
    for column in finbridge_tables::RECON_BALANCE_COLUMNS {
        super::super::schema_upgrade::rename_prefixed_column(conn, "finbridge_acc62_recon", column)
            .map_err(backend)?;
    }
    // Use the immutable receipt ID for its backfilled primary. Any other owner
    // of this journal group hits the unique constraint and aborts the upgrade.
    let missing = include_str!("../../../sql/finbridge/missing_primary_groups.sql");
    conn.execute(
        &format!("INSERT INTO finbridge_fact_posting_group (id,tenant_id,org_id,source_fact_ref,posting_group_id) {missing}"),
        [],
    ).map_err(backend)?;
    let incomplete: bool = conn
        .query_row(&format!("SELECT EXISTS ({missing})"), [], |r| r.get(0))
        .map_err(backend)?;
    if incomplete {
        return Err(backend("incomplete FinBridge primary group backfill"));
    }
    super::super::schema_upgrade::install_cdc_if_enabled(
        conn,
        include_str!(concat!(env!("OUT_DIR"), "/finbridge_cdc.sql")),
    )
    .map_err(backend)?;
    Ok(())
}

fn rebuild_openings(conn: &Connection, ddl: &str) -> Result<(), SqliteOpenError> {
    verify_foreign_keys_barrier(conn)?;
    let deferred: bool = conn
        .query_row("PRAGMA defer_foreign_keys", [], |r| r.get(0))
        .map_err(backend)?;
    let (total, known): (i64, i64) = conn
        .query_row(
            "SELECT count(*), count(economic_content_sha256) FROM finbridge_quarantine",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(backend)?;
    // The deployed global unique index makes each known opening an unambiguous identity seed.
    let inserted = conn
        .execute(
            include_str!("../../../sql/finbridge/backfill_identities.sql"),
            [],
        )
        .map_err(backend)?;
    if i64::try_from(inserted).map_err(backend)? != known {
        return Err(backend("incomplete FinBridge identity backfill"));
    }
    // Keep delivery and all inbound receipt FKs pointed at the original table name.
    conn.execute_batch(
        "PRAGMA defer_foreign_keys=ON;
        CREATE TABLE main.saved_finbridge_openings AS SELECT * FROM finbridge_quarantine;
        DROP TABLE finbridge_quarantine;",
    )
    .map_err(backend)?;
    conn.execute_batch(ddl).map_err(backend)?;
    let restored = conn
        .execute(
            "INSERT INTO finbridge_quarantine SELECT * FROM main.saved_finbridge_openings",
            [],
        )
        .map_err(backend)?;
    if i64::try_from(restored).map_err(backend)? != total {
        return Err(backend("incomplete FinBridge opening recovery"));
    }
    conn.execute_batch("DROP TABLE main.saved_finbridge_openings")
        .map_err(backend)?;
    verify_sqlite_foreign_keys(conn).map_err(backend)?;
    if !deferred {
        conn.pragma_update(None, "defer_foreign_keys", false)
            .map_err(backend)?;
    }
    Ok(())
}
