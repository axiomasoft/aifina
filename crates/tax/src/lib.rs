//! Data-driven jurisdiction-neutral tax calculation and pack activation.
#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod domain;
pub mod ports;

/// Re-exported pure country-neutral tax core from `aifina-sdk-tax-core`.
pub use aifina_sdk_tax_core as sdk_tax_core;
