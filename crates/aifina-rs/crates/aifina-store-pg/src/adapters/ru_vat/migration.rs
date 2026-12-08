//! Idempotent PostgreSQL 19 migration for the `ru_vat_*` operational tables and guards.

use aifina_schema_gen::ru_vat_tables::{UpgradeTarget, upgrade_sql};
use sqlx::{AssertSqlSafe, PgPool};

use crate::PgStoreError;

/// Applies the `ru_vat_*` tables, Paired FORCE RLS policies `TO axioma_app`, and guards idempotently.
pub async fn migrate(pool: &PgPool) -> Result<(), PgStoreError> {
    let backend = |e: sqlx::Error| PgStoreError::Backend(e.to_string());
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320040201)")
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    let ddl =
        upgrade_sql(UpgradeTarget::Postgres).map_err(|e| PgStoreError::Backend(e.to_string()))?;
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
