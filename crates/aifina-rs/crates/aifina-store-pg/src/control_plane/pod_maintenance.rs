//! Direct `:5432` PostgreSQL 19 pod maintenance (`REPACK (CONCURRENTLY)`) under
//! `aifina_migrator` against verified child partitions only (`ADR-009`, `v2/05 §5.1`).

use sqlx::{AssertSqlSafe, PgPool, Row};

use crate::pool_factory::{DataPlanePoolFactory, PgStoreError, PoolFactoryConfig, PoolProfile};

/// Result of a verified child-partition `REPACK (CONCURRENTLY)` maintenance run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepackOutcome {
    /// Target schema.
    pub schema_name: String,
    /// Verified child partition name.
    pub partition_name: String,
    /// Parent partitioned table name.
    pub parent_table_name: String,
    /// Session role that executed `REPACK (CONCURRENTLY)`.
    pub executed_as_role: String,
}

/// Direct TCP `:5432` maintenance coordinator (`aifina_migrator`).
pub struct Pg19PodMaintenanceCoordinator;

impl Pg19PodMaintenanceCoordinator {
    /// Connects strictly via `PoolProfile::DirectMigrator` and rejects pooled `:6432` endpoints.
    pub async fn connect_direct_migrator(
        direct_dsn: &str,
        max_connections: u32,
    ) -> Result<PgPool, PgStoreError> {
        if direct_dsn.contains(":6432") {
            return Err(PgStoreError::MaintenanceRejected(
                "REPACK (CONCURRENTLY) and DDL maintenance must bypass Odyssey :6432 and connect directly to PG :5432"
                    .to_owned(),
            ));
        }
        let cfg = PoolFactoryConfig {
            dsn: direct_dsn.to_owned(),
            profile: PoolProfile::DirectMigrator,
            max_connections,
            acquire_timeout_ms: 5_000,
            enable_migrations: true,
        };
        DataPlanePoolFactory::connect(&cfg).await
    }

    /// Executes `REPACK (CONCURRENTLY)` on a **verified child partition** (`relkind = 'r'` with
    /// a partitioned parent in `pg_inherits`) over a direct `aifina_migrator` connection.
    ///
    /// Rejects partitioned parent tables (`relkind = 'p'`), standalone non-partition tables,
    /// non-migrator roles, and pooled `:6432` connections fail-closed.
    pub async fn repack_child_partition_concurrently(
        migrator_pool: &PgPool,
        schema_name: &str,
        partition_name: &str,
    ) -> Result<RepackOutcome, PgStoreError> {
        validate_pg_ident(schema_name)?;
        validate_pg_ident(partition_name)?;

        let mut conn = migrator_pool
            .acquire()
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        // Verify caller role is aifina_migrator (or member of aifina_owner for direct bootstrap)
        let current_user: String = sqlx::query_scalar("SELECT current_user::text")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        if current_user != "aifina_migrator" {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "REPACK (CONCURRENTLY) requires role `aifina_migrator`, got `{current_user}`"
            )));
        }

        // Verify relation exists, is NOT a partitioned parent ('p'), and IS a child partition in pg_inherits
        let row = sqlx::query(
            "SELECT c.relkind::text AS relkind,
                    parent.relname::text AS parent_name
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             LEFT JOIN pg_catalog.pg_inherits i ON i.inhrelid = c.oid
             LEFT JOIN pg_catalog.pg_class parent ON parent.oid = i.inhparent
             WHERE n.nspname = $1 AND c.relname = $2",
        )
        .bind(schema_name)
        .bind(partition_name)
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        let Some(r) = row else {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "target relation `{schema_name}.{partition_name}` not found"
            )));
        };
        let relkind: String = r.get("relkind");
        if relkind == "p" {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "REPACK (CONCURRENTLY) is forbidden on partitioned parent `{schema_name}.{partition_name}`"
            )));
        }
        if relkind != "r" {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "relation `{schema_name}.{partition_name}` has unsupported relkind `{relkind}`"
            )));
        }
        let parent_opt: Option<String> = r.get("parent_name");
        let Some(parent_table_name) = parent_opt else {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "relation `{schema_name}.{partition_name}` is not a verified child partition"
            )));
        };

        // REPACK (CONCURRENTLY) cannot run inside a transaction block: execute directly on the connection.
        let sql = format!("REPACK (CONCURRENTLY) \"{schema_name}\".\"{partition_name}\"");
        sqlx::query(AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await
            .map_err(|e| PgStoreError::Backend(format!("REPACK (CONCURRENTLY) failed: {e}")))?;

        Ok(RepackOutcome {
            schema_name: schema_name.to_owned(),
            partition_name: partition_name.to_owned(),
            parent_table_name,
            executed_as_role: current_user,
        })
    }
}

fn validate_pg_ident(ident: &str) -> Result<(), PgStoreError> {
    let valid = !ident.is_empty()
        && ident.len() <= 63
        && ident
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_lowercase() || b == b'_' || (i > 0 && b.is_ascii_digit()));
    if !valid {
        return Err(PgStoreError::MaintenanceRejected(format!(
            "invalid SQL identifier `{ident}`"
        )));
    }
    Ok(())
}
