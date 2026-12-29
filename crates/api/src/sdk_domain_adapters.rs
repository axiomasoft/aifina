//! Host-backed SQLite 3.54 `STRICT` registration for all `aifina-sdk-domain` ports.
//!
//! Replaces the previous ephemeral in-memory `RwLock<BTreeMap>` stubs with the real persistent
//! [`aifina_store_sqlite::sdk_adapters::SqliteSdkStore`] backend.

#![forbid(unsafe_code)]

use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_ports::FileCustodyPort;
pub use aifina_store_sqlite::sdk_adapters::SqliteSdkStore;
use erp_sdk_runtime::ServiceContainer;

/// Registers persistent SQLite-backed implementations of all 20 `aifina-sdk-domain` ports
/// (plus `OpeningBalanceLoaderPort` and `HitlApprovalPort`) into `di`.
pub fn register_sqlite_domain_ports(
    di: &ServiceContainer,
    store: &Arc<SqliteSdkStore>,
) -> Result<(), ProblemDetails> {
    store.register_all_ports(di)
}

/// Opens a fresh in-memory [`SqliteSdkStore`] and registers all domain ports into `di`.
pub fn register_default_domain_ports(
    di: &ServiceContainer,
    custody: Arc<dyn FileCustodyPort>,
) -> Result<Arc<SqliteSdkStore>, ProblemDetails> {
    let store = Arc::new(SqliteSdkStore::open_in_memory(custody)?);
    store.register_all_ports(di)?;
    Ok(store)
}
