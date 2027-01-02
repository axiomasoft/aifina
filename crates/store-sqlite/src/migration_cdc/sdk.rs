//! Validate both ends of a transfer, including tables absent from the source catalog.
use aifina_schema_gen::sdk_domain_tables::SDK_TENANT_TABLES;
use rusqlite::Connection;

/// Refuse an incomplete capture set or an unregistered organization-scoped SDK table.
pub fn verify_sdk_migration_scope(db: &Connection) -> Result<(), String> {
    let mut stmt = db
        .prepare(
            "SELECT t.name, (SELECT count(*) FROM sqlite_schema g
            WHERE g.type='trigger' AND g.tbl_name=t.name AND g.name IN (
              'trg_'||t.name||'_immutable_key','trg_'||t.name||'_cdc_ins','trg_'||t.name||'_cdc_upd','trg_'||t.name||'_cdc_del',
              'trg_'||t.name||'_write_admission_ins','trg_'||t.name||'_write_admission_upd',
              'trg_'||t.name||'_write_admission_del'))
         FROM sqlite_schema t WHERE t.type='table' AND t.name GLOB 'sdk_*'
         AND EXISTS (SELECT 1 FROM pragma_table_info(t.name) WHERE name='org_id')",
        )
        .map_err(|e| e.to_string())?;
    let mut missing = std::collections::BTreeSet::from_iter(SDK_TENANT_TABLES.iter().copied());
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let name: String = row.get(0).map_err(|e| e.to_string())?;
        if !missing.remove(name.as_str()) || row.get::<_, i64>(1).map_err(|e| e.to_string())? != 7 {
            return Err(format!(
                "invalid SDK migration catalog or triggers for {name}"
            ));
        }
    }
    if let Some(name) = missing.first() {
        return Err(format!("missing SDK migration table {name}"));
    }
    Ok(())
}
