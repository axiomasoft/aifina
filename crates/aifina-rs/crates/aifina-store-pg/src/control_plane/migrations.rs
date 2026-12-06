//! Control Plane (`aifina_cp`) 11-table + 2-view + CAS function migration runner.

use sqlx::{AssertSqlSafe, PgPool};

use crate::CONTROL_PLANE_DDL_SQL;
use crate::pool_factory::PgStoreError;

/// Applies the normative 11-table `aifina_cp` schema (`DDL 01 §1.1`) via a direct
/// administrative/migrator pool.
pub async fn apply_control_plane_migrations(admin_pool: &PgPool) -> Result<(), PgStoreError> {
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| PgStoreError::Backend(format!("aifina_cp migration failed: {e}")))?;
    Ok(())
}
