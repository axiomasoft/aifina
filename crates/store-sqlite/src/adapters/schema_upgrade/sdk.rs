//! SQLite AUTOINCREMENT is global. Imported register keys are unique per organization.
use aifina_schema_gen::sdk_domain_tables::{SDK_TENANT_TABLES, tenant_tables};
use rusqlite::Connection;

pub(in crate::adapters) fn install(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(crate::sdk_adapters::SDK_SQLITE_STRICT_SCHEMA_SQL)?;
    for table in tenant_tables().filter(|table| table.has_sequence()) {
        let name = table.name;
        if conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name='local_seq')",
            [name],
            |r| r.get::<_, bool>(0),
        )? {
            continue;
        }
        // RENAME rewrites existing trigger bodies. Reinstall capture against the
        // portable column below, in this same writer transaction.
        conn.execute_batch(&format!(
            "DROP TRIGGER IF EXISTS trg_{name}_cdc_ins;
             DROP TRIGGER IF EXISTS trg_{name}_cdc_upd;
             DROP TRIGGER IF EXISTS trg_{name}_cdc_del;
             DROP TRIGGER IF EXISTS trg_{name}_immutable_key;
             ALTER TABLE {name} RENAME COLUMN seq TO local_seq;
             ALTER TABLE {name} ADD COLUMN imported_seq INTEGER;
             ALTER TABLE {name} ADD COLUMN seq INTEGER GENERATED ALWAYS AS
                 (coalesce(imported_seq,local_seq)) VIRTUAL;
             CREATE UNIQUE INDEX idx_{name}_org_seq ON {name}(org_id,seq);"
        ))?;
    }
    super::install_cdc_if_enabled(conn, SDK_TENANT_TABLES.iter().copied())
}
