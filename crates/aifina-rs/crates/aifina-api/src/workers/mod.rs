//! Background regulatory & lifecycle workers hosted by `aifina-api`.

pub(crate) mod archive;
pub mod credit_lease_recovery;
pub mod crypto_shredding_scheduler;
pub mod finbridge;
/// Incremental journal turnover projection.
pub mod rollup_worker;
