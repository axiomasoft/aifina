//! Scoped durable recovery for pending form drafts and unfinished edit attempts.
//!
//! Public entry points enforce caller scope isolation, live authorization epochs,
//! read permissions, integrity verification, format write fences, exclusive OS file
//! locking, atomic single-file bundle publication (`current` + hash-chained `history`),
//! durable rollback write halts, and authoritative owner reconciliation.

mod bundle;
mod model;
mod reconcile;
mod rollback;
mod store;

pub use bundle::{RecoveryBundle, RecoveryHistoryEntry, RecoveryJournalEntry};
pub use model::{
    AttemptOutcome, EmbeddedStateToken, PendingAttemptIntent, PendingChange,
    RECOVERY_BUNDLE_FORMAT_V2, RECOVERY_FORMAT_V2, RecoveredRowDraft, RecoveryEnvelope,
    RecoveryOwnerScope, RecoveryPayload, incompatible_format, invalid_payload,
    reconciliation_mismatch, safe_access_denied, write_closed,
};
pub use reconcile::{
    ContinuationStatus, OpenedRecovery, OutcomeReconciler, OwnerOutcome, ReceiptIndexReconciler,
    RecoveryAccessVerifier, TenantPolicyAccessVerifier,
};
pub use rollback::RollbackTransferSummary;
pub use store::{CommitOutcome, FileRecoveryStore, StagedRecoveryWrite};
