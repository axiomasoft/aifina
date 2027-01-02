//! Thin DI wiring module connecting `aifina-sdk-domain` ports to persistent Dual-DB adapters
//! (`aifina-store-sqlite::sdk_adapters` and `aifina-store-pg::sdk_adapters`).
//!
//! Zero in-memory business-state stubs live here.

#![forbid(unsafe_code)]

use aifina_core::ProblemDetails;
use aifina_store_pg::sdk_adapters::PgSdkAdapterBundle;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use erp_sdk_runtime::ServiceContainer;

/// Registers all persistent SQLite 3.54 `STRICT` domain ports from `bundle` into `di`.
pub fn register_sqlite_domain_ports(
    di: &ServiceContainer,
    bundle: &SqliteSdkAdapterBundle,
) -> Result<(), ProblemDetails> {
    bundle.register_into(di)
}

/// Registers all persistent PostgreSQL 19 `FORCE RLS` domain ports from `bundle` into `di`.
pub fn register_pg_domain_ports(
    di: &ServiceContainer,
    bundle: &PgSdkAdapterBundle,
) -> Result<(), ProblemDetails> {
    bundle.register_into(di)
}

/// Opens a disk-backed encrypted SQLite 3.54 `STRICT` database in a temporary directory owned by
/// the returned [`SqliteSdkAdapterBundle`] and registers all domain ports into `di`.
///
/// The caller MUST retain the returned bundle for the lifetime of the host so the underlying
/// database directory and lifecycle handle stay alive.
#[cfg(any(test, feature = "test-support"))]
pub fn register_default_domain_ports(
    di: &ServiceContainer,
) -> Result<SqliteSdkAdapterBundle, ProblemDetails> {
    let bundle = SqliteSdkAdapterBundle::open_temp()?;
    register_sqlite_domain_ports(di, &bundle)?;
    Ok(bundle)
}
