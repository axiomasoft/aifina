//! Direct `:5432` PostgreSQL 19 pod maintenance (`REPACK (CONCURRENTLY)`) under
//! `aifina_migrator` against verified declarative child partitions only (`ADR-009`, `v2/05 §5.1`).

use std::str::FromStr;

use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, PgPool, Row};

use crate::pool_factory::{DataPlanePoolFactory, PgStoreError, PoolFactoryConfig, PoolProfile};

/// Standard direct PostgreSQL port required for production `REPACK (CONCURRENTLY)` & DDL.
pub const DIRECT_PG_MAINTENANCE_PORT: u16 = 5432;
/// Standard Odyssey transaction-pooler port that maintenance MUST bypass.
pub const ODYSSEY_POOLER_PORT: u16 = 6432;

/// Result of a verified child-partition `REPACK (CONCURRENTLY)` maintenance run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepackOutcome {
    /// Target schema.
    pub schema_name: String,
    /// Verified declarative child partition name.
    pub partition_name: String,
    /// Parent partitioned table name (`relkind = 'p'`).
    pub parent_table_name: String,
    /// Session role that executed `REPACK (CONCURRENTLY)`.
    pub executed_as_role: String,
}

/// Direct TCP `:5432` maintenance coordinator (`aifina_migrator`).
pub struct Pg19PodMaintenanceCoordinator;

impl Pg19PodMaintenanceCoordinator {
    /// Connects strictly via `PoolProfile::DirectMigrator` (`aifina_migrator`) over direct
    /// TCP `:5432`, rejecting Odyssey `:6432` and ANY non-`5432` endpoint fail-closed.
    pub async fn connect_direct_migrator(
        direct_dsn: &str,
        max_connections: u32,
    ) -> Result<PgPool, PgStoreError> {
        Self::connect_direct_migrator_on_port(
            direct_dsn,
            DIRECT_PG_MAINTENANCE_PORT,
            max_connections,
        )
        .await
    }

    /// Connects via `PoolProfile::DirectMigrator` to an explicitly verified direct PG port
    /// (used in ephemeral Docker test suites where container `:5432` is mapped to a localhost
    /// ephemeral port). Rejects `:6432`, enforces exact `expected_port`, enforces login role
    /// `aifina_migrator`, and verifies `SHOW port = '5432'` on the live PostgreSQL backend.
    pub async fn connect_direct_migrator_on_port(
        direct_dsn: &str,
        expected_port: u16,
        max_connections: u32,
    ) -> Result<PgPool, PgStoreError> {
        let opts = PgConnectOptions::from_str(direct_dsn)
            .map_err(|e| PgStoreError::MaintenanceRejected(format!("invalid migrator DSN: {e}")))?;
        let dsn_port = opts.get_port();
        if dsn_port == ODYSSEY_POOLER_PORT || expected_port == ODYSSEY_POOLER_PORT {
            return Err(PgStoreError::MaintenanceRejected(
                "REPACK (CONCURRENTLY) and DDL maintenance must bypass Odyssey :6432 and connect directly to PG :5432"
                    .to_owned(),
            ));
        }
        if dsn_port != expected_port {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "REPACK (CONCURRENTLY) requires direct PG port :{expected_port}, got :{dsn_port}"
            )));
        }
        if opts.get_username() != crate::pool_factory::aifina_pg_roles().migrator_role {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "REPACK (CONCURRENTLY) requires login role `aifina_migrator`, got `{}`",
                opts.get_username()
            )));
        }

        let cfg = PoolFactoryConfig {
            dsn: direct_dsn.to_owned(),
            profile: PoolProfile::DirectMigrator,
            max_connections,
            acquire_timeout_ms: 5_000,
            enable_migrations: true,
        };
        let pool = DataPlanePoolFactory::connect(&cfg).await?;

        // Verify the backend PostgreSQL server itself is listening on direct port 5432
        // (and not proxied through an Odyssey transaction pooler on a non-5432 server port).
        let server_port: String = sqlx::query_scalar("SHOW port")
            .fetch_one(&pool)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        if server_port != DIRECT_PG_MAINTENANCE_PORT.to_string() {
            pool.close().await;
            return Err(PgStoreError::MaintenanceRejected(format!(
                "direct PostgreSQL backend reported port `{server_port}`, expected `5432`"
            )));
        }

        Ok(pool)
    }

    /// Executes `REPACK (CONCURRENTLY)` on a **verified declarative child partition**
    /// (`c.relkind = 'r'`, `c.relispartition = true`, and parent `relkind = 'p'` in `pg_inherits`)
    /// over a direct `aifina_migrator` connection.
    ///
    /// Rejects partitioned parent tables (`relkind = 'p'`), standalone non-partition tables,
    /// legacy `INHERITS (...)` children (`relispartition = false`), and non-migrator roles
    /// fail-closed.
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

        let current_user: String = sqlx::query_scalar("SELECT current_user::text")
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        if current_user != "aifina_migrator" {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "REPACK (CONCURRENTLY) requires role `aifina_migrator`, got `{current_user}`"
            )));
        }

        // Verify relation exists, is an ordinary leaf table (`relkind = 'r'`), IS a declarative
        // partition (`relispartition = true`), and its parent in `pg_inherits` is a declarative
        // partitioned table (`parent.relkind = 'p'`). Rejects legacy `INHERITS` children!
        let row = sqlx::query(
            "SELECT c.relkind::text AS relkind,
                    c.relispartition AS is_partition,
                    parent.relname::text AS parent_name,
                    parent.relkind::text AS parent_relkind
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
        let is_partition: bool = r.get("is_partition");
        let parent_opt: Option<String> = r.get("parent_name");
        let parent_relkind: Option<String> = r.get("parent_relkind");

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
        if !is_partition || parent_relkind.as_deref() != Some("p") {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "relation `{schema_name}.{partition_name}` is not a verified declarative child partition (is_partition={is_partition}, parent_relkind={parent_relkind:?})"
            )));
        }
        let Some(parent_table_name) = parent_opt else {
            return Err(PgStoreError::MaintenanceRejected(format!(
                "relation `{schema_name}.{partition_name}` has no declarative partitioned parent"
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

/// Require a lowercase, unquoted PostgreSQL identifier within the server length limit.
pub fn validate_pg_ident(ident: &str) -> Result<(), PgStoreError> {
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
