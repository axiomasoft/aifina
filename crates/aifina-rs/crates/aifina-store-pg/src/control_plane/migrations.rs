//! Control Plane (`aifina_cp`) 11-table + 2-view + CAS function migration runner.

use sqlx::{AssertSqlSafe, PgPool};

use crate::pool_factory::PgStoreError;
use crate::{
    CONTROL_PLANE_DDL_SQL, CONTROL_PLANE_P23_DDL_SQL, CONTROL_PLANE_P26_CREDITS_DDL_SQL,
    CONTROL_PLANE_P26_LICENSING_DDL_SQL, CONTROL_PLANE_P27_PARTNERS_DDL_SQL,
    DATA_PLANE_P26_CREDITS_DDL_SQL, DATA_PLANE_P26_LICENSING_DDL_SQL,
    DATA_PLANE_P27_PARTNER_TX2_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
};

/// Applies the normative 11-table `aifina_cp` schema (`DDL 01 §1.1`) and P2.3/P2.6
/// extensions via a direct administrative/migrator pool.
pub async fn apply_control_plane_migrations(admin_pool: &PgPool) -> Result<(), PgStoreError> {
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| PgStoreError::Backend(format!("aifina_cp migration failed: {e}")))?;
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_P23_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| PgStoreError::Backend(format!("aifina_cp p2.3 migration failed: {e}")))?;
    sqlx::raw_sql(AssertSqlSafe(
        CONTROL_PLANE_P26_LICENSING_DDL_SQL.to_owned(),
    ))
    .execute(admin_pool)
    .await
    .map_err(|e| PgStoreError::Backend(format!("aifina_cp p2.6 migration failed: {e}")))?;
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_P26_CREDITS_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| {
            PgStoreError::Backend(format!("aifina_cp p2.6 credits migration failed: {e}"))
        })?;
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| {
            PgStoreError::Backend(format!("aifina_cp p2.7 partners migration failed: {e}"))
        })?;
    Ok(())
}

/// Applies all 3 P2.3 Data-Plane DDL migrations and P2.6 Data-Plane licensing migrations idempotently.
pub async fn apply_data_plane_p23_migrations(admin_pool: &PgPool) -> Result<(), PgStoreError> {
    for (label, sql) in [
        ("p23_tables", ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL),
        ("p23_triggers", ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL),
        ("p23_helpers", ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL),
        ("p26_licensing", DATA_PLANE_P26_LICENSING_DDL_SQL),
        ("p26_credits", DATA_PLANE_P26_CREDITS_DDL_SQL),
        ("p27_partner_tx2", DATA_PLANE_P27_PARTNER_TX2_DDL_SQL),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(admin_pool)
            .await
            .map_err(|e| {
                PgStoreError::Backend(format!("data-plane {label} migration failed: {e}"))
            })?;
    }
    crate::adapters::metadata::apply_metadata_migration(admin_pool).await?;
    crate::adapters::coa::apply_coa_dimensions_migration(admin_pool).await?;
    crate::apply_journal_migration(admin_pool).await?;
    crate::apply_settlement_migration(admin_pool).await?;
    crate::apply_month_close_migration(admin_pool).await?;
    crate::adapters::tax::migrate(admin_pool).await?;
    crate::adapters::ru_vat::migrate(admin_pool).await?;
    crate::adapters::ru_regimes::migrate(admin_pool).await?;
    let mut tx = admin_pool
        .begin()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    for table in aifina_schema_gen::migration_tables::tables()
        .into_iter()
        .chain(aifina_schema_gen::agent_tables::tables())
    {
        let sql = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&table)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    }
    tx.commit()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok(())
}

/// Applies P2.6 Data-Plane licensing & ControLLM credit migrations idempotently.
pub async fn apply_data_plane_p26_licensing_migrations(
    admin_pool: &PgPool,
) -> Result<(), PgStoreError> {
    for (label, sql) in [
        ("p26_licensing", DATA_PLANE_P26_LICENSING_DDL_SQL),
        ("p26_credits", DATA_PLANE_P26_CREDITS_DDL_SQL),
        ("p27_partner_tx2", DATA_PLANE_P27_PARTNER_TX2_DDL_SQL),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(admin_pool)
            .await
            .map_err(|e| {
                PgStoreError::Backend(format!("data-plane {label} migration failed: {e}"))
            })?;
    }
    Ok(())
}
