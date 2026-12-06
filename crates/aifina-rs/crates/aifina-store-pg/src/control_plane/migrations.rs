//! Control Plane (`aifina_cp`) 11-table + 2-view + CAS function migration runner.

use sqlx::{AssertSqlSafe, PgPool};

use crate::pool_factory::PgStoreError;
use crate::{CONTROL_PLANE_DDL_SQL, CONTROL_PLANE_P23_DDL_SQL};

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
