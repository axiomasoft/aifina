//! Durable halt sentinel, rollback transfer, and atomic file write helpers.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;
use std::sync::atomic::Ordering;

use aifina_core::{ProblemDetails, TenantCtx};

use super::model::{RecoveryOwnerScope, internal_error};
use super::reconcile::RecoveryAccessVerifier;
use super::store::{FileRecoveryStore, STAGING_SEQ};

const HALT_SENTINEL: &str = "writes.halted";

/// Verified rollback transfer summary emitted after draining a halted store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackTransferSummary {
    /// Number of accepted history entries inspected and transferred.
    pub entries_transferred: usize,
    /// Latest accepted working revision/sequence.
    pub latest_working_revision: u32,
    /// Latest accepted envelope digest.
    pub latest_digest: String,
    /// Responsible rollback role.
    pub rollback_owner: &'static str,
}

impl FileRecoveryStore {
    /// Persist a durable halt sentinel blocking all store instances from writing until resumed.
    pub fn halt_writes(&self) -> Result<(), ProblemDetails> {
        atomic_write(&self.root, &self.root.join(HALT_SENTINEL), b"halted\n")
    }

    /// Check whether writes are durably halted on disk.
    #[must_use]
    pub fn is_writes_halted(&self) -> bool {
        self.root.join(HALT_SENTINEL).exists()
    }

    /// Remove the halt sentinel after rollback reconciliation completes.
    pub fn resume_writes(&self) -> Result<(), ProblemDetails> {
        let p = self.root.join(HALT_SENTINEL);
        if p.exists() {
            fs::remove_file(p).map_err(|e| internal_error(e.to_string()))?;
            sync_dir(&self.root);
        }
        Ok(())
    }

    /// Copy accepted history entries from a halted store into a target store with zero data loss.
    pub fn transfer_accepted_to(
        &mut self,
        target: &mut Self,
        ctx: &TenantCtx,
        db_id: &str,
        scope: &RecoveryOwnerScope,
        verifier: &dyn RecoveryAccessVerifier,
    ) -> Result<RollbackTransferSummary, ProblemDetails> {
        if !self.is_writes_halted() {
            return Err(ProblemDetails::from_code(
                "aifina.studio.rollback_requires_halt",
                "halt writes across all writers before rollback transfer",
            )
            .with_status(409));
        }
        let history = self.journal_entries(ctx, db_id, scope, verifier)?;
        let target_history = target.journal_entries(ctx, db_id, scope, verifier)?;
        let existing_digests: BTreeSet<String> = target_history
            .iter()
            .map(|e| e.envelope_digest.clone())
            .collect();
        let (mut expected_rev, mut latest_rev, mut latest_digest) = (
            target_history
                .last()
                .map(|e| e.snapshot.payload.base_working_revision),
            0,
            String::new(),
        );
        let mut transferred = 0usize;
        for entry in &history {
            latest_rev = entry.snapshot.payload.base_working_revision;
            latest_digest.clone_from(&entry.envelope_digest);
            if existing_digests.contains(&entry.envelope_digest) {
                continue;
            }
            let staged =
                target.begin_write(ctx, db_id, scope, &entry.snapshot, expected_rev, verifier)?;
            target.commit(staged)?;
            expected_rev = Some(entry.snapshot.payload.base_working_revision);
            transferred += 1;
        }
        Ok(RollbackTransferSummary {
            entries_transferred: transferred,
            latest_working_revision: latest_rev,
            latest_digest,
            rollback_owner: "release_operator/support",
        })
    }
}

pub(crate) fn atomic_write(dir: &Path, target: &Path, bytes: &[u8]) -> Result<(), ProblemDetails> {
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".atomic.{}.{seq}.tmp", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| internal_error(e.to_string()))?;
    File::open(&tmp)
        .and_then(|f| f.sync_all())
        .map_err(|e| internal_error(e.to_string()))?;
    fs::rename(&tmp, target).map_err(|e| internal_error(e.to_string()))?;
    sync_dir(dir);
    Ok(())
}

pub(crate) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

pub(crate) fn halted_err() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.studio.recovery_writes_halted",
        "recovery writes are halted for reconciliation or rollback",
    )
    .with_status(503)
}
