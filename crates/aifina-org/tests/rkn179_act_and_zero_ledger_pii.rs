//! RKN Order No. 179 (`Typst 0.15.1 PDF/A-2u` + Ed25519 signature + ISPDn journal extract +
//! `FileCustodyPort` >= 3y lock), `INV-PII-ZERO-LEDGER` (`PiiLedgerSanitizerMiddleware`),
//! crash-and-retry at every boundary, and `.aifina-backup` / `pii_vault_bundle` fail-closed
//! `reapply_post_cutoff_destruction_acts` tests (`P2.5`).

#[path = "rkn179_suites/evidence_and_crash_retry.rs"]
mod evidence_and_crash_retry;
mod pii_vault_hold_helpers;
#[path = "rkn179_suites/sanitizer_and_backup_replay.rs"]
mod sanitizer_and_backup_replay;
