//! Apply the journal upgrade atomically under a migration lock.
use crate::PgStoreError;
use aifina_schema_gen::{DualDbDdlCompiler, universal_journal_tables};
use sqlx::{AssertSqlSafe, PgPool};
pub(super) fn backend(e: impl ToString) -> PgStoreError {
    PgStoreError::Backend(e.to_string())
}
/// Upgrade the predecessor and install journal constraints in one transaction.
pub async fn apply_journal_migration(pool: &PgPool) -> Result<(), PgStoreError> {
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320030301)")
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    for table in universal_journal_tables::PREDECESSOR_TABLES {
        for column in universal_journal_tables::columns(table) {
            let sql = format!(
                "ALTER TABLE public.{table} ADD COLUMN IF NOT EXISTS {}",
                DualDbDdlCompiler::pg19_column(&column)
            );
            sqlx::raw_sql(AssertSqlSafe(sql))
                .execute(&mut *tx)
                .await
                .map_err(backend)?;
        }
    }
    sqlx::raw_sql(include_str!(
        "../../../sql/universal_journal/queries/upgrade_indexes.sql"
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;
    for spec in aifina_schema_gen::baseline_table_specs()
        .into_iter()
        .filter(|s| s.name.starts_with("rpt_rollup_"))
    {
        if let Some(stripe) = spec.columns.iter().find(|c| c.name == "stripe") {
            let ddl = format!(
                "ALTER TABLE IF EXISTS public.{} ADD COLUMN IF NOT EXISTS {}",
                spec.name,
                DualDbDdlCompiler::pg19_column(stripe)
            );
            sqlx::raw_sql(AssertSqlSafe(ddl))
                .execute(&mut *tx)
                .await
                .map_err(backend)?;
        }
    }
    for table in universal_journal_tables::new_tables()
        .into_iter()
        .filter(|s| !s.name.starts_with("rpt_rollup_"))
        .chain(
            aifina_schema_gen::baseline_table_specs()
                .into_iter()
                .filter(|s| s.name.starts_with("rpt_")),
        )
    {
        let sql = DualDbDdlCompiler::compile_pg19(&table).map_err(backend)?;
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
    }
    // The deploy role owns these FORCE RLS relations but has no cross-tenant read policy.
    // Exclusive DDL locks keep the temporary owner visibility private until FORCE is restored.
    let mut migration_tables = vec![
        "fin_posting_group",
        "fin_journal_entry",
        "fin_journal_line",
        "fin_entry_seal",
        "fin_tax_period_lock",
        "fin_account_version",
        "fin_dimension_set",
        "ref_article",
        "fin_group_anchor",
        "fin_journal_corr_pair",
        "fin_journal_sequence",
        "rpt_bucket_delta",
        "rpt_rollup_account_day",
        "rpt_rollup_analytic_month",
        "rpt_rollup_corr_month",
    ];
    // Filed-period recovery also reads tax evidence when present. Preserve the
    // original FORCE setting on older catalogs without all three sources.
    for table in ["tax_period_lock", "tax_filing_unit", "tax_regime"] {
        let forced: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM pg_class WHERE oid=to_regclass($1) AND relforcerowsecurity)",
        )
        .bind(format!("public.{table}"))
        .fetch_one(&mut *tx)
        .await
        .map_err(backend)?;
        if forced {
            migration_tables.push(table);
        }
    }
    for table in &migration_tables {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "ALTER TABLE public.{table} NO FORCE ROW LEVEL SECURITY"
        )))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    }
    sqlx::raw_sql(include_str!("../../../sql/periods/01_lock_projection.sql"))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    super::tax_history::restore(&mut tx).await?;
    super::recovery::recover(&mut tx).await?;
    sqlx::raw_sql(include_str!(
        "../../../sql/universal_journal/queries/backfill_deltas.sql"
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;
    for table in aifina_schema_gen::period_tables::new_tables() {
        let ddl = DualDbDdlCompiler::compile_pg19(&table).map_err(backend)?;
        sqlx::raw_sql(AssertSqlSafe(ddl))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
    }

    if let Some(id) = sqlx::query_scalar::<_, String>(include_str!(
        "../../../sql/universal_journal/queries/legacy_group.sql"
    ))
    .fetch_optional(&mut *tx)
    .await
    .map_err(backend)?
    {
        return Err(backend(format!(
            "Cannot establish legacy journal correspondence for {id}"
        )));
    }
    sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    for table in migration_tables {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "ALTER TABLE public.{table} FORCE ROW LEVEL SECURITY"
        )))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    }
    for spec in aifina_schema_gen::baseline_table_specs()
        .iter()
        .filter(|s| matches!(s.name, "fin_posting_group" | "fin_journal_entry"))
    {
        let rls = aifina_schema_gen::rls_compiler::compile_pg19_rls_block(spec);
        sqlx::raw_sql(AssertSqlSafe(rls))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
    }
    sqlx::raw_sql(AssertSqlSafe(
        universal_journal_tables::PG_GUARDS.to_owned(),
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;
    sqlx::raw_sql(include_str!(
        "../../../sql/universal_journal/turnover_contour.sql"
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;
    sqlx::raw_sql(AssertSqlSafe(
        crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL.to_owned(),
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;
    tx.commit().await.map_err(backend)
}
