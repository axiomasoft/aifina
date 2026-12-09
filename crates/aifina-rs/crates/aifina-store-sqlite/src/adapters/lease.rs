//! Upgrade a pre-lease asset master before installing its dependent contract tables.
use crate::standalone_db_opener::SqliteOpenError;
use aifina_schema_gen::{DualDbDdlCompiler, asset_tables, lease_tables};
use rusqlite::{Connection, Transaction, TransactionBehavior};

pub(super) fn migrate(conn: &Connection) -> Result<(), SqliteOpenError> {
    let backend = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    if conn.is_autocommit() {
        let tx =
            Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(backend)?;
        install(&tx)?;
        tx.commit().map_err(backend)
    } else {
        install(conn)
    }
}

fn install(conn: &Connection) -> Result<(), SqliteOpenError> {
    let backend = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    let legacy: bool = conn
        .query_row(
            "SELECT instr(sql,'LEASE_PPA_01_03')=0 FROM sqlite_schema WHERE name='fa_asset'",
            [],
            |r| r.get(0),
        )
        .map_err(backend)?;
    if legacy {
        let objects = super::schema_upgrade::table_indexes_and_triggers(conn, "fa_asset")?;
        let spec = asset_tables::tables()
            .into_iter()
            .find(|t| t.name == "fa_asset")
            .ok_or_else(|| SqliteOpenError::Backend("missing asset schema".into()))?;
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&spec)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
        conn.execute_batch("PRAGMA defer_foreign_keys=ON;
          CREATE TABLE lease_asset_upgrade AS SELECT id,org_id,asset_class,currency_code,disposed_on FROM fa_asset;
          DROP TABLE fa_asset;").map_err(backend)?;
        conn.execute_batch(&ddl).map_err(backend)?;
        conn.execute_batch(
            "INSERT INTO fa_asset(id,org_id,asset_class,currency_code,disposed_on)
          SELECT id,org_id,asset_class,currency_code,disposed_on FROM lease_asset_upgrade;
          DROP TABLE lease_asset_upgrade;",
        )
        .map_err(backend)?;
        for sql in objects {
            conn.execute_batch(&sql).map_err(backend)?;
        }
        crate::standalone_db_opener::verify_foreign_keys_barrier(conn)?;
    }
    for table in lease_tables::tables() {
        let ddl = DualDbDdlCompiler::compile_sqlite_strict(&table)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
        conn.execute_batch(&ddl).map_err(backend)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lease_tables_install_on_existing_asset_register() -> Result<(), Box<dyn std::error::Error>> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE;
          CREATE TABLE core_organization(id TEXT PRIMARY KEY);
          CREATE TABLE fa_asset(id TEXT, org_id TEXT, asset_class TEXT CHECK(asset_class IN ('FIXED','INTANGIBLE')), currency_code TEXT, disposed_on TEXT, PRIMARY KEY(org_id,id));
          CREATE TABLE asset_source(org_id TEXT,id TEXT,FOREIGN KEY(org_id,id) REFERENCES fa_asset(org_id,id));
          INSERT INTO core_organization VALUES('org_01J00000000000000000000000');
          INSERT INTO fa_asset VALUES('ast_01J00000000000000000000000','org_01J00000000000000000000000','FIXED','RUB',NULL);
          INSERT INTO asset_source SELECT org_id,id FROM fa_asset;")?;
        migrate(&db)?;
        db.execute_batch("COMMIT;")?;
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM asset_source JOIN fa_asset USING(org_id,id)",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
        assert!(db.prepare("SELECT version FROM fa_lease_state").is_ok());
        Ok(())
    }
}
