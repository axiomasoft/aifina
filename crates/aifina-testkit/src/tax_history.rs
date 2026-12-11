//! Previous catalog plus real sealed accounting evidence used by both tax upgrade tests.
use crate::month_close_fixtures::{
    seed_month_close_tax_pack_sql, seed_p36_journal_and_fx_history_sql,
};
use aifina_schema_gen::{DualDbDdlCompiler, rls_manifest::pre_tax_table_specs};
/// Reconstruct the accepted predecessor from its original table declarations.
pub fn schema(pg: bool) -> Result<String, String> {
    let mut ddl = String::new();
    for spec in pre_tax_table_specs() {
        let table = if pg {
            DualDbDdlCompiler::compile_pg19(&spec)
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&spec)
        }
        .map_err(|e| e.to_string())?;
        ddl.push_str(&table);
    }
    Ok(ddl)
}
/// Seed a historical rate, a setting referencing it, and journal and FX seals.
pub fn seed(pg: bool) -> String {
    let mut sql = seed_month_close_tax_pack_sql();
    sql.push_str(&seed_p36_journal_and_fx_history_sql(pg));
    sql.push_str("INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) VALUES('set_01J00000000000000000000001','org_01J00000000000000000000001',1000,'prior_rule','tax_01J00000000000000000000011','text',1,1000);");
    sql
}
/// Returns identities, rate, digest, preserved GL amounts and the seal before and after upgrade.
pub const EVIDENCE: &str = "SELECT s.value || '/' || CAST(r.rate_num AS TEXT) || '/' || CAST(r.rate_den AS TEXT) || '/' || p.manifest_hash || '/' || l.id || '/' || CAST(l.base_amount_minor AS TEXT) || '/' || h.entry_id || '/' || CAST(h.sealed_at AS TEXT) AS evidence FROM org_setting s JOIN tax_rule r ON r.id=s.value JOIN regc_package p ON p.id=r.content_package_id JOIN fin_entry_seal h ON h.org_id=s.org_id JOIN fin_journal_line l ON l.org_id=h.org_id AND l.entry_id=h.entry_id WHERE s.key='prior_rule' ORDER BY l.id";
