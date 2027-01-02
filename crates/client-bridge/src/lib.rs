//! Native Rust ↔ Flutter bridge (`flutter_rust_bridge = "=2.13.0"`, Desktop & Mobile ONLY).
//!
//! Sole owner of `frb_generated` (`#![deny(unsafe_code)]`, with `#[allow(unsafe_code)]` scoped
//! strictly to `mod frb_generated;`). Zero `chrono`, zero Flutter Web WASM.

#![deny(unsafe_code)]

pub mod api;
pub(crate) mod core;
#[allow(
    unsafe_code,
    clippy::all,
    clippy::undocumented_unsafe_blocks,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    missing_docs,
    unreachable_pub
)]
mod frb_generated;
mod grid_session;
#[cfg(test)]
mod offline_license_integrity_tests;
pub mod registries;
pub mod runtime;

pub use erp_sdk_client_bridge::{
    GridSessionError, GridSessionSnapshot, SyncEventBus, SyncEventSink, drive_non_blocking_sink,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-client-bridge";

mod adapters;
pub use adapters::with_local_egress_port;

/// Binds a client contract version around a bridge command or recovery query.
pub fn with_client_version<F: std::future::Future>(
    version: impl Into<String>,
    fut: F,
) -> impl std::future::Future<Output = F::Output> {
    core::action_recovery::SCOPED_CLIENT_VERSION.scope(version.into(), fut)
}

/// Binds the month-close rollback write gate around a native bridge command.
pub fn with_month_close_write_enabled<F: std::future::Future>(
    enabled: bool,
    fut: F,
) -> impl std::future::Future<Output = F::Output> {
    core::action_recovery::SCOPED_MONTH_CLOSE_WRITE_ENABLED.scope(enabled, fut)
}

#[cfg(test)]
extern crate self as aifina_client_bridge;

tokio::task_local! {
    /// A native host binds its configured Proxyma gateway around an online bank command.
    pub static BANK_CONNECTOR: std::sync::Arc<aifina_store_sqlite::engines::bank::proxyma::Proxyma>;
}

tokio::task_local! {
    /// Optional rollback/announcement policy overriding the default interactive v2 bank import contract.
    pub static BANK_IMPORT_POLICY: aifina_treasury::statement_import::ImportContractPolicy;
}

tokio::task_local! {
    /// Native EDO operator configuration for the current host dispatch.
    pub static EDO_CONNECTOR: std::sync::Arc<aifina_store_sqlite::engines::edo_sync_worker::EdoRuntime>;
}

tokio::task_local! {
    /// Native host's configured SKZI, signing enrollment and registry gateway.
    pub static UKEP_CONNECTOR: std::sync::Arc<aifina_store_sqlite::engines::ukep::Runtime>;
}

tokio::task_local! {
    /// Offline subscription installed by the native composition root for a qualified import.
    pub static FINBRIDGE_ARCHIVE: std::sync::Arc<aifina_store_sqlite::adapters::finbridge::service::Service>;
}
