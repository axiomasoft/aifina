//! Rebuild the deployed payment table inside the fenced writer transaction.
use super::{Connection, SqliteOpenError};
use crate::adapters::schema_upgrade::table_indexes_and_triggers;

pub(super) fn rebuild(db: &Connection) -> Result<(), SqliteOpenError> {
    let backend = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    let legacy:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='bnk_payment_order_58n' AND instr(sql,'CONSTRAINT payment_requisites')=0)",[],|row|row.get(0)).map_err(backend)?;
    if !legacy {
        return Ok(());
    }
    let objects = table_indexes_and_triggers(db, "bnk_payment_order_58n")?;
    // The deployed schema has no inbound cascading FK. Never silently delete extension rows.
    let cascade:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema s,pragma_foreign_key_list(s.name) f WHERE s.type='table' AND f.[table]='bnk_payment_order_58n' AND f.on_delete NOT IN ('NO ACTION','RESTRICT'))",[],|row|row.get(0)).map_err(backend)?;
    if cascade {
        return Err(SqliteOpenError::Backend(
            "unsupported cascading payment reference".into(),
        ));
    }
    let deferred: bool = db
        .query_row("PRAGMA defer_foreign_keys", [], |r| r.get(0))
        .map_err(backend)?;
    db.execute_batch("SAVEPOINT payment_upgrade; PRAGMA defer_foreign_keys=ON;")
        .map_err(backend)?;
    let result = (|| {
        db.execute_batch(
            "CREATE TEMP TABLE saved_orders AS SELECT * FROM bnk_payment_order_58n;
            DROP TABLE bnk_payment_order_58n;",
        )?;
        db.execute_batch(crate::treasury::MIGRATION)?;
        db.execute_batch(
            "INSERT INTO bnk_payment_order_58n SELECT * FROM temp.saved_orders;
            DROP TABLE temp.saved_orders;",
        )?;
        for object in objects {
            db.execute_batch(&object)?;
        }
        Ok(())
    })();
    if result.is_err() {
        db.execute_batch("ROLLBACK TO payment_upgrade")
            .map_err(backend)?;
    }
    db.execute_batch("RELEASE payment_upgrade")
        .map_err(backend)?;
    if !deferred {
        db.execute_batch("PRAGMA defer_foreign_keys=OFF")
            .map_err(backend)?;
    }
    result.map_err(backend)
}

// Recompile CDC payloads under the same writer lock as the additive upgrade.
pub(super) fn bank_columns(db: &Connection) -> rusqlite::Result<()> {
    use aifina_schema_gen::bank_tables::{connection_upgrades, job_upgrades};
    let columns = connection_upgrades()
        .map(|c| ("bnk_connection", c))
        .chain(job_upgrades().map(|c| ("bnk_sync_job", c)));
    for (table, column) in columns {
        if db.table_exists(None, table)? && !db.column_exists(None, table, column.name)? {
            db.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {}",
                aifina_schema_gen::DualDbDdlCompiler::sqlite_strict_column(&column)
            ))?;
            if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='trg_core_organization_cdc_ins')", [], |r| r.get::<_,bool>(0))? {
                for op in ["ins","upd","del"] {
                    db.execute_batch(&format!("DROP TRIGGER IF EXISTS trg_{table}_cdc_{op}"))?;
                }
            }
        }
    }
    Ok(())
}
