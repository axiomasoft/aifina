//! Atomic PostgreSQL 19 Data Plane settlement migration (clean install and P3.3 upgrade).

use aifina_schema_gen::{DualDbDdlCompiler, fx_revaluation_tables, settlement_tables};
use sqlx::{AssertSqlSafe, PgPool};

use crate::PgStoreError;

fn backend(e: impl ToString) -> PgStoreError {
    PgStoreError::Backend(e.to_string())
}

/// Applies settlement & FX revaluation Data Plane tables, paired FORCE RLS, guards, and CDC triggers.
pub async fn apply_settlement_migration(pool: &PgPool) -> Result<(), PgStoreError> {
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320030401)")
        .execute(&mut *tx)
        .await
        .map_err(backend)?;

    for table in settlement_tables::new_tables()
        .into_iter()
        .chain(fx_revaluation_tables::new_tables())
    {
        let sql = DualDbDdlCompiler::compile_pg19(&table).map_err(backend)?;
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .map_err(backend)?;
    }

    sqlx::raw_sql(AssertSqlSafe(settlement_tables::PG_GUARDS.to_owned()))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;

    sqlx::raw_sql(AssertSqlSafe(fx_revaluation_tables::PG_GUARDS.to_owned()))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;

    super::subscription::apply_subscription_migration(&mut tx)
        .await
        .map_err(PgStoreError::Metadata)?;

    sqlx::raw_sql(AssertSqlSafe(
        crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL.to_owned(),
    ))
    .execute(&mut *tx)
    .await
    .map_err(backend)?;

    tx.commit().await.map_err(backend)
}
