//! Product chaos resilience harness (`aifina-chaos`) executing scenarios `F01..F15`
//! against live AiFina workspace primitives with RFC 8785 JCS integer-SLO reporting.

#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod domain;
pub mod ports;

pub use adapters::LiveChaosSuiteAdapter;
pub use application::{
    ChaosSuiteRunner, MAX_CUTOVER_MS, MAX_KILLSWITCH_MS, MAX_STAFF_REVOKE_MS, MAX_WASM_TRAP_MS,
    check_slo, run_suite,
};
pub use domain::{
    ChaosError, ChaosRunMode, ChaosScenarioId, ChaosScenarioReport, ChaosSloMetrics,
    ChaosSuiteReport,
};
pub use ports::ChaosScenarioPort;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-chaos";
