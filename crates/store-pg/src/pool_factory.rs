//! Product pool factory facade over [`erp_sdk_store_pg::pool_factory`], binding AiFina's
//! legacy PostgreSQL role names (`aifina_runtime`, `aifina_worker`, `aifina_cp_runtime`,
//! `aifina_migrator`) while sharing identical [`PgStoreError`], [`PoolProfile`],
//! [`PoolFactoryConfig`], and [`WorkerPool`] types with `axioma-store-pg`.

use sqlx::postgres::{PgConnectOptions, PgPool};

pub use erp_sdk_store_pg::pool_factory::{
    PgRoleBranding, PgStoreError, PoolFactoryConfig, PoolProfile, WorkerPool,
};

/// AiFina PostgreSQL login role mapping.
#[must_use]
pub fn aifina_pg_roles() -> PgRoleBranding {
    PgRoleBranding {
        runtime_role: "aifina_runtime".to_owned(),
        worker_role: "aifina_worker".to_owned(),
        cp_runtime_role: "aifina_cp_runtime".to_owned(),
        migrator_role: "aifina_migrator".to_owned(),
    }
}

/// Fail-closed PostgreSQL 19 connection pool factory using AiFina login roles.
pub struct DataPlanePoolFactory;

impl DataPlanePoolFactory {
    /// Validates pool configuration against AiFina's mandatory per-profile login role.
    pub fn validate_config(cfg: &PoolFactoryConfig) -> Result<PgConnectOptions, PgStoreError> {
        erp_sdk_store_pg::DataPlanePoolFactory::validate_config_with_roles(cfg, &aifina_pg_roles())
    }

    /// Creates a hardened `PgPool` enforcing AiFina's mandatory per-profile login role.
    pub async fn connect(cfg: &PoolFactoryConfig) -> Result<PgPool, PgStoreError> {
        erp_sdk_store_pg::DataPlanePoolFactory::connect_with_roles(cfg, &aifina_pg_roles()).await
    }

    /// Connects an isolated [`WorkerPool`] (`PoolProfile::BackgroundWorker`, `aifina_worker`).
    pub async fn connect_worker(
        worker_dsn: &str,
        max_connections: u32,
        acquire_timeout_ms: u64,
    ) -> Result<WorkerPool, PgStoreError> {
        let pool = Self::connect(&PoolFactoryConfig {
            dsn: worker_dsn.to_owned(),
            profile: PoolProfile::BackgroundWorker,
            max_connections,
            acquire_timeout_ms,
            enable_migrations: false,
        })
        .await?;
        Ok(erp_sdk_store_pg::pool_factory::WorkerPool::from_pool(pool))
    }

    /// Connects a dedicated Control Plane `cp_entitlement_applier` pool (zero migrations).
    pub async fn connect_cp_entitlement_applier(
        dsn: &str,
        max_connections: u32,
        acquire_timeout_ms: u64,
    ) -> Result<PgPool, PgStoreError> {
        let mut r = aifina_pg_roles();
        r.cp_runtime_role = "cp_entitlement_applier".into();
        let cfg = PoolFactoryConfig {
            dsn: dsn.into(),
            profile: PoolProfile::ControlPlaneRuntime,
            max_connections,
            acquire_timeout_ms,
            enable_migrations: false,
        };
        erp_sdk_store_pg::DataPlanePoolFactory::connect_with_roles(&cfg, &r).await
    }
}
