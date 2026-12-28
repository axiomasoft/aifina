//! Ledger metadata services.
#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod domain;
pub mod ports;

/// Re-exported pure accounting engine from `aifina-sdk-accounting`.
pub use aifina_sdk_accounting as sdk_accounting;
