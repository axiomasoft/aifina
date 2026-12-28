//! Single-threaded deterministic stateful DST simulator (`aifina-vopr`) for AiFina 2.0.
//!
//! Enforces `#![forbid(unsafe_code)]`, zero floating-point arithmetic, ordered collections only,
//! virtual `SimClock` (`±30_000 ms` + HLC), 3-stream `ChaCha8Rng`, `DST-F01..DST-F15` fault
//! injection, `ShadowOracle` (`INV-01..INV-12` + 4 metamorphic laws), `ddmin` shrinking, and
//! dual-dialect SQLite `3.54+ STRICT` vs PG `T01..T14` parity.

#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod domain;
pub mod ports;

pub use adapters::VoprDualDialectHarness;
pub use application::{
    AccountingCommandStrategy, AccountingOp, CampaignConfig, CampaignReport, ShrunkCounterexample,
    VoprFailure, run_campaign, run_single_trace, shrink_failing_trace,
};
pub use domain::{
    DstFaultCode, FixedPrefixedUlidGenerator, ShadowOracle, SimClock, SimDisk, SwarmWeights,
    VoprSeed,
};
pub use aifina_ports::{DialectJournalLine, DialectSealedEntry, FaultInjectionSeam, SimDialectBackend};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-vopr";
