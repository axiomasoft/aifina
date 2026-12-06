//! Control Plane (`aifina_cp`) 11-table + 2-view + CAS function migration runner.

use sqlx::{AssertSqlSafe, PgPool};

use crate::pool_factory::PgStoreError;
use crate::{
    CONTROL_PLANE_DDL_SQL, CONTROL_PLANE_P23_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
};

/// Applies the normative 11-table `aifina_cp` schema (`DDL 01 §1.1`) and P2.3 CAS/authority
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
    Ok(())
}

/// Applies all 3 P2.3 Data-Plane DDL migrations (each `<= 500` LOC) idempotently:
/// 1. `0002_org_local_epoch_cdc_and_runtime_lineage.sql` (tables, FORCE RLS, effect admission, grants)
/// 2. `0002b_write_admission_and_cdc_triggers.sql` (write admission + full-schema CDC triggers)
/// 3. `0002c_coordinator_and_authority_helpers.sql` (least-privilege SECURITY DEFINER helpers)
pub async fn apply_data_plane_p23_migrations(admin_pool: &PgPool) -> Result<(), PgStoreError> {
    for (label, sql) in [
        ("p23_tables", ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL),
        ("p23_triggers", ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL),
        ("p23_helpers", ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL),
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
