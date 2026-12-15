//! Transactional upgrade from the physical legacy header to its compatibility view.
use crate::PgStoreError;
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use sqlx::{AssertSqlSafe, PgPool};
/// Apply exactly once under a transaction-scoped migration lock.
pub async fn apply_metadata_migration(pool: &PgPool) -> Result<(), PgStoreError> {
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::raw_sql(include_str!("../../../sql/metadata/lock_migration.sql"))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    let installed: bool =
        sqlx::query_scalar(include_str!("../../../sql/metadata/is_installed.sql"))
            .fetch_one(&mut *tx)
            .await
            .map_err(backend)?;
    for spec in baseline_table_specs()
        .into_iter()
        .filter(|s| matches!(s.name, "imp_row" | "imp_batch"))
    {
        let ddl = DualDbDdlCompiler::compile_pg19(&spec)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        sqlx::raw_sql(AssertSqlSafe(ddl))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
    }
    if installed {
        let ready: bool = sqlx::query_scalar(
            "SELECT to_regclass('public.studio_index_job') IS NOT NULL \
             AND to_regclass('public.studio_promote_run') IS NOT NULL \
             AND to_regclass('public.ext_physical_name_map') IS NOT NULL \
             AND to_regclass('public.axioma_ref_tombstone') IS NOT NULL \
             AND to_regclass('public.ext_quarantine_backlog') IS NOT NULL",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(backend)?;
        if !ready {
            for table in baseline_table_specs().into_iter().filter(|t| {
                t.name.starts_with("studio_")
                    || t.name.starts_with("cst_")
                    || matches!(
                        t.name,
                        "ext_physical_name_map" | "axioma_ref_tombstone" | "ext_quarantine_backlog"
                    )
            }) {
                let ddl = DualDbDdlCompiler::compile_pg19(&table)
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                sqlx::raw_sql(AssertSqlSafe(ddl))
                    .execute(&mut *tx)
                    .await
                    .map_err(backend)?;
            }
        }
        tx.commit().await.map_err(backend)?;
        return Ok(());
    }
    let legacy: bool =
        sqlx::query_scalar(include_str!("../../../sql/metadata/has_legacy_table.sql"))
            .fetch_one(&mut *tx)
            .await
            .map_err(backend)?;
    if legacy {
        sqlx::raw_sql(include_str!("../../../sql/metadata/lock_legacy.sql"))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        if let Some(id) = sqlx::query_scalar::<_, String>(include_str!(
            "../../../sql/metadata/invalid_legacy.sql"
        ))
        .fetch_optional(&mut *tx)
        .await
        .map_err(backend)?
        {
            return Err(PgStoreError::Backend(format!(
                "Cannot recover legacy document or line {id}"
            )));
        }
    }
    sqlx::raw_sql(include_str!("../../../sql/metadata/upgrade_contracts.sql"))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    sqlx::raw_sql(include_str!("../../../sql/metadata/upgrade_identities.sql"))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    for spec in baseline_table_specs().into_iter().filter(|s| {
        aifina_schema_gen::is_metadata_table(s.name)
            || matches!(s.name, "axioma_ref_tombstone" | "ext_quarantine_backlog")
    }) {
        let ddl = DualDbDdlCompiler::compile_pg19(&spec)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        sqlx::raw_sql(AssertSqlSafe(ddl))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
    }
    if legacy {
        sqlx::raw_sql(include_str!("../../../sql/metadata/documents.sql"))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
        let numbers = sqlx::query_as::<_, (String, String, String, String)>(include_str!(
            "../../../sql/metadata/previous_numbers.sql"
        ))
        .fetch_all(&mut *tx)
        .await
        .map_err(backend)?;
        for (id, org, kind, number) in numbers {
            if let Some(series) = aifina_ledger::domain::sequence::recover_series(&number)
                .map_err(|e| PgStoreError::Backend(format!("{id}: {e}")))?
                && sqlx::query(include_str!("../../../sql/metadata/recover_watermarks.sql"))
                    .bind(org)
                    .bind(kind)
                    .bind(i64::from(series.year))
                    .bind(series.node)
                    .bind(series.prefix)
                    .bind(series.width)
                    .bind(series.counter)
                    .execute(&mut *tx)
                    .await
                    .map_err(backend)?
                    .rows_affected()
                    != 1
            {
                return Err(PgStoreError::Backend(format!(
                    "Conflicting number format in document {id}"
                )));
            }
        }
        sqlx::raw_sql(include_str!("../../../sql/metadata/restore_legacy_rls.sql"))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
    }
    sqlx::raw_sql(AssertSqlSafe(
        aifina_schema_gen::METADATA_PG_GUARDS.to_owned(),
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
    tx.commit().await.map_err(backend)?;
    Ok(())
}

fn backend(e: sqlx::Error) -> PgStoreError {
    PgStoreError::Backend(e.to_string())
}
