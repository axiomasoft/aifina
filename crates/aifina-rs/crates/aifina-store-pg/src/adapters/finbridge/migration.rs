use crate::PgStoreError;
use aifina_schema_gen::{DualDbDdlCompiler, SchemaGenError, finbridge_tables};
use sqlx::{AssertSqlSafe, PgPool};

fn forward_sql() -> Result<String, SchemaGenError> {
    finbridge_tables::tables()
        .iter()
        .map(DualDbDdlCompiler::compile_pg19)
        .collect()
}
pub(crate) async fn install(pool: &PgPool) -> Result<(), PgStoreError> {
    let mut sql = forward_sql().map_err(|e| PgStoreError::Backend(e.to_string()))?;
    sql.push_str(crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL);
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok(())
}
#[test]
fn forward_install_matches_shipped_tables_and_scopes_both_owners() -> Result<(), SchemaGenError> {
    let forward = forward_sql()?;
    for spec in finbridge_tables::tables() {
        let sql = DualDbDdlCompiler::compile_pg19(&spec)?;
        assert!(forward.contains(&sql) && crate::PG19_SDK_BASELINE_TABLES_RLS_SQL.contains(&sql));
        assert!(
            sql.contains("install_paired_force_rls")
                && sql.contains("AS RESTRICTIVE FOR ALL TO axioma_app")
        );
        assert!(sql.contains("FOREIGN KEY") && sql.contains("axioma.tenant_id"));
    }
    Ok(())
}
