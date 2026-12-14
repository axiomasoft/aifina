//! Transactional upgrade from the previous shared rule catalog.
use crate::PgStoreError;
use sqlx::{AssertSqlSafe, PgPool};

/// Upgrade existing catalog rows and install the tax tables under the migration role.
pub async fn migrate(pool: &PgPool) -> Result<(), PgStoreError> {
    let backend = |e: sqlx::Error| PgStoreError::Backend(e.to_string());
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320040101)")
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    let legacy:bool=sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name='tax_rule' AND column_name='rule_key') AND NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name='tax_rule' AND column_name='org_id')").fetch_one(&mut *tx).await.map_err(backend)?;
    let mut ddl = aifina_schema_gen::tax_tables::catalog_upgrade_sql(true, legacy)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    ddl.push_str(
        &aifina_schema_gen::primary_doc_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str(
        &aifina_schema_gen::edo_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str("ALTER TABLE doc_edo_envelope ALTER COLUMN document_id DROP NOT NULL;");
    ddl.push_str(
        &crate::adapters::ru_tks::migration().map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str("ALTER TABLE ru_tks_demand ADD COLUMN IF NOT EXISTS fns_authority_code TEXT COLLATE \"C\" CHECK (length(fns_authority_code)=4);");
    ddl.push_str(
        &aifina_schema_gen::archive_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    // Pre-VAT installations need the parent of the acquiring fee invoice FK
    // before treasury runs. The full VAT migration follows this transaction.
    if sqlx::query_scalar::<_, bool>("SELECT to_regclass('public.ru_vat_invoice') IS NULL")
        .fetch_one(&mut *tx)
        .await
        .map_err(backend)?
    {
        let invoice = aifina_schema_gen::ru_vat_tables::new_tables()
            .into_iter()
            .find(|t| t.name == "ru_vat_invoice")
            .ok_or_else(|| PgStoreError::Backend("missing VAT invoice spec".into()))?;
        ddl.push_str(
            &aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&invoice)
                .map_err(|e| PgStoreError::Backend(e.to_string()))?,
        );
    }
    // Register-only deployments predate receipts. The slip upgrade references
    // receipts before the general bank installer runs, so install that parent first.
    let needs_receipts: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.bnk_acquiring_batch') IS NOT NULL
            AND to_regclass('public.bnk_acquiring_receipt') IS NULL",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(backend)?;
    if needs_receipts {
        let receipt = aifina_schema_gen::bank_tables::tables()
            .into_iter()
            .find(|t| t.name == "bnk_acquiring_receipt")
            .ok_or_else(|| PgStoreError::Backend("missing acquiring receipt spec".into()))?;
        ddl.push_str(
            &aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&receipt)
                .map_err(|e| PgStoreError::Backend(e.to_string()))?,
        );
    }
    ddl.push_str(&aifina_schema_gen::bank_tables::acquiring_pg_upgrade());
    ddl.push_str(&aifina_schema_gen::bank_tables::payment_pg_upgrade());
    for column in aifina_schema_gen::bank_tables::connection_upgrades() {
        ddl.push_str(&format!(
            "ALTER TABLE IF EXISTS public.bnk_connection ADD COLUMN IF NOT EXISTS {};",
            aifina_schema_gen::DualDbDdlCompiler::pg19_column(&column)
        ));
    }
    for column in aifina_schema_gen::bank_tables::job_upgrades() {
        ddl.push_str(&format!(
            "ALTER TABLE IF EXISTS public.bnk_sync_job ADD COLUMN IF NOT EXISTS {};",
            aifina_schema_gen::DualDbDdlCompiler::pg19_column(&column)
        ));
    }
    ddl.push_str(crate::treasury::MIGRATION);
    sqlx::raw_sql(AssertSqlSafe(ddl))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    sqlx::raw_sql(crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL)
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    tx.commit().await.map_err(backend)
}
