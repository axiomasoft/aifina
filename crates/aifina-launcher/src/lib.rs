//! Native Rust TUF `.aup` auto-updater and `Slot A / Slot B` launcher (`ADR-006`).
//!
//! Strictly `#![forbid(unsafe_code)]`, zero Flutter/GTK/DirectX dependencies.

#![forbid(unsafe_code)]

pub mod slot_ab_coordinator;
pub mod sovereign_tls;
pub mod tuf_aup_bundle_verifier;

/// Crate identifier.
pub const CRATE_NAME: &str = "aifina-launcher";
