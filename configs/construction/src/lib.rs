//! Jurisdiction-neutral construction accounting domain engine (`#![forbid(unsafe_code)]`).
#![forbid(unsafe_code)]

/// Pure construction domain models, invariants, and calculation engines.
pub mod domain;
/// Dated construction policy loader.
pub mod policy;
/// Construction posting plan builders.
pub mod posting;
/// First-party `aifina-sdk` module descriptor for construction.
pub mod sdk_module;

pub use policy::RuConstructionPolicy;
