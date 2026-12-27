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
    // Forward migration kept outside the published bank.sql baseline artifact.
    ddl.push_str(
        "CREATE TABLE IF NOT EXISTS public.bnk_draft_handoff_state (
    org_id TEXT COLLATE \"C\" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    state_jcs TEXT COLLATE \"C\" NOT NULL CHECK ((state_jcs::jsonb IS NOT NULL)),
    PRIMARY KEY (org_id),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'bnk_draft_handoff_state', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_draft_handoff_state_trunc ON public.bnk_draft_handoff_state;
CREATE TRIGGER trg_worm_bnk_draft_handoff_state_trunc BEFORE TRUNCATE ON public.bnk_draft_handoff_state FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
CREATE TABLE IF NOT EXISTS public.bnk_statement_tx_source (
    org_id TEXT COLLATE \"C\" NOT NULL CHECK (org_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    tx_id TEXT COLLATE \"C\" NOT NULL CHECK (tx_id ~ '^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$'),
    revision BIGINT NOT NULL CHECK (revision >= 1),
    sources_jcs TEXT COLLATE \"C\" NOT NULL CHECK ((sources_jcs::jsonb IS NOT NULL)),
    PRIMARY KEY (org_id, tx_id),
    FOREIGN KEY (org_id, tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT
);
CALL axioma.install_paired_force_rls('public', 'bnk_statement_tx_source', 'org_id', NULL, NULL, false, false, false);
DROP TRIGGER IF EXISTS trg_worm_bnk_statement_tx_source_trunc ON public.bnk_statement_tx_source;
CREATE TRIGGER trg_worm_bnk_statement_tx_source_trunc BEFORE TRUNCATE ON public.bnk_statement_tx_source FOR EACH STATEMENT EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n",
    );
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
