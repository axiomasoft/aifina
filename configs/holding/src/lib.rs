//! Jurisdiction-neutral holding consolidation, intercompany mirroring, ICMR matching,
//! shadow FIFO/asset URP tracking, and five-class elimination domain.
#![forbid(unsafe_code)]

/// Pure holding consolidation domain logic (zero I/O, zero SQL, zero country tokens).
pub mod domain;
/// Holding policy loader.
pub mod policy;
/// Holding VGO posting coordinator.
pub mod posting;
/// First-party `aifina-sdk` module descriptor and consolidation hook.
pub mod sdk_module;

pub use policy::RuHoldingPolicy;
