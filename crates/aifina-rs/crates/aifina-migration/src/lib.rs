//! 1C Migration & 3-Gate exact-kopeck reconciler (`aifina-migration`, 0 DuckDB).
//!
//! Hosts `mig_3gate_recon` moved from `aifina-olap` per `00-ARCHITECTURE-OVERRIDE.md §5`.

#![forbid(unsafe_code)]

pub mod ingest;
pub mod mig_3gate_recon;

pub use aifina_olap::OlapError;
pub use mig_3gate_recon::{
    AccountSubcontoKey, Gate1Result, Gate2Result, Gate3Result, OpenItemRow, OsvBalanceRow,
    ReconDiscrepancy, ThreeGateReconReport, encode_3gate_report_arrow_ipc,
    run_3gate_reconciliation, verify_gate1_arrow_batches, verify_gate2_osv_parity,
    verify_gate3_open_items_60_62,
};

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-migration";

#[cfg(test)]
#[path = "../tests/bsl_safe_mode_static_audit_test.rs"]
mod bsl_safe_mode_static_audit_test;
