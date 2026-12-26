//! Atomic single-file bundle store with exclusive OS file locking and durable halt fence.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use serde_json::Value;

use super::bundle::{
    RecoveryBundle, RecoveryHistoryEntry, compute_entry_digest, is_valid_outcome_transition,
    parse_and_verify_bundle,
};
use super::model::{
    EmbeddedStateToken, RECOVERY_BUNDLE_FORMAT_V2, RecoveryEnvelope, RecoveryOwnerScope,
    incompatible_format, internal_error, safe_access_denied, write_closed,
};
use super::reconcile::{
    OpenedRecovery, OutcomeReconciler, RecoveryAccessVerifier, caller_authorized,
    reconcile_envelope,
};
use super::rollback::{atomic_write, halted_err};

pub(crate) static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

/// Handle returned by [`FileRecoveryStore::begin_write`] before durable commit.
#[derive(Debug)]
pub struct StagedRecoveryWrite {
    slot_key: String,
    staging_path: PathBuf,
    final_path: PathBuf,
    expected_base_working_revision: Option<u32>,
    envelope: RecoveryEnvelope,
    digest_blake3: String,
    committed: bool,
}

impl Drop for StagedRecoveryWrite {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.staging_path);
        }
    }
}

/// Outcome of committing a staged write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    /// Newly committed inside the atomic bundle.
    Committed {
        /// Monotonic per-slot journal sequence number.
        journal_seq: u64,
    },
    /// Idempotent replay of an already-committed `(attempt_key, digest_blake3)`.
    AlreadyCommitted {
        /// Original journal sequence number.
        journal_seq: u64,
    },
}

/// Filesystem-backed recovery store with OS file locks, durable halt fence, and atomic bundles.
pub struct FileRecoveryStore {
    pub(crate) root: PathBuf,
    fenced_slots: BTreeSet<String>,
}

impl FileRecoveryStore {
    /// Open (creating if absent) a recovery directory.
    pub fn open_dir(root: impl Into<PathBuf>) -> Result<Self, ProblemDetails> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|e| internal_error(e.to_string()))?;
        Ok(Self {
            root,
            fenced_slots: BTreeSet::new(),
        })
    }

    /// True if the slot was fenced because an incompatible, corrupt, or legacy format was seen.
    #[must_use]
    pub fn is_slot_write_closed(&self, scope: &RecoveryOwnerScope) -> bool {
        scope
            .slot_key()
            .is_ok_and(|k| self.fenced_slots.contains(&k))
    }

    /// Return authorized append-only history entries (safe 403 on foreign scope or revocation).
    pub fn journal_entries(
        &mut self,
        ctx: &TenantCtx,
        db_id: &str,
        scope: &RecoveryOwnerScope,
        verifier: &dyn RecoveryAccessVerifier,
    ) -> Result<Vec<RecoveryHistoryEntry>, ProblemDetails> {
        let slot_key = scope.slot_key()?;
        if !scope.matches_caller(ctx, db_id) {
            return Err(safe_access_denied());
        }
        let Some(bundle) = self.read_bundle(&slot_key, false)? else {
            return Ok(Vec::new());
        };
        if bundle.current.payload.owner_scope != *scope
            || !caller_authorized(verifier, ctx, &bundle.current)
        {
            return Err(safe_access_denied());
        }
        Ok(bundle.history)
    }

    /// List scopes owned by caller that pass live epoch, read permission, and integrity checks.
    pub fn list_scopes_for_caller(
        &self,
        ctx: &TenantCtx,
        db_id: &str,
        verifier: &dyn RecoveryAccessVerifier,
    ) -> Result<Vec<RecoveryOwnerScope>, ProblemDetails> {
        let mut scopes = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(|e| internal_error(e.to_string()))? {
            let path = entry.map_err(|e| internal_error(e.to_string()))?.path();
            if !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".rec.json"))
            {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else { continue };
            let Ok(bundle) = parse_and_verify_bundle(&bytes) else {
                continue;
            };
            let scope = &bundle.current.payload.owner_scope;
            if scope.matches_caller(ctx, db_id) && caller_authorized(verifier, ctx, &bundle.current)
            {
                scopes.push(scope.clone());
            }
        }
        scopes.sort();
        Ok(scopes)
    }

    /// Phase 1: authorize caller, check halt & existing integrity, write synced staging file.
    pub fn begin_write(
        &mut self,
        ctx: &TenantCtx,
        db_id: &str,
        scope: &RecoveryOwnerScope,
        envelope: &RecoveryEnvelope,
        expected_base_working_revision: Option<u32>,
        verifier: &dyn RecoveryAccessVerifier,
    ) -> Result<StagedRecoveryWrite, ProblemDetails> {
        if self.is_writes_halted() {
            return Err(halted_err());
        }
        if !scope.matches_caller(ctx, db_id)
            || envelope.payload.owner_scope != *scope
            || !caller_authorized(verifier, ctx, envelope)
        {
            return Err(safe_access_denied());
        }
        let slot_key = scope.slot_key()?;
        envelope.verify()?;
        if self.fenced_slots.contains(&slot_key) {
            return Err(write_closed());
        }
        let _ = self.read_bundle(&slot_key, true)?;
        let bytes = envelope.to_jcs_bytes()?;
        let digest_blake3 = blake3::hash(&bytes).to_hex().to_string();
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging_path = self.root.join(format!("{slot_key}.staging.{seq}.tmp"));
        fs::write(&staging_path, &bytes).map_err(|e| internal_error(e.to_string()))?;
        File::open(&staging_path)
            .and_then(|f| f.sync_all())
            .map_err(|e| internal_error(e.to_string()))?;
        Ok(StagedRecoveryWrite {
            slot_key: slot_key.clone(),
            staging_path,
            final_path: self.root.join(format!("{slot_key}.rec.json")),
            expected_base_working_revision,
            envelope: envelope.clone(),
            digest_blake3,
            committed: false,
        })
    }

    /// Abort an uncommitted staged write without touching the existing bundle.
    pub fn abort(&self, mut staged: StagedRecoveryWrite) -> Result<(), ProblemDetails> {
        staged.committed = true;
        if staged.staging_path.exists() {
            fs::remove_file(&staged.staging_path).map_err(|e| internal_error(e.to_string()))?;
        }
        Ok(())
    }

    /// Phase 2: lock slot exclusively, enforce CAS revision & idempotency, atomically swap bundle.
    pub fn commit(
        &mut self,
        mut staged: StagedRecoveryWrite,
    ) -> Result<CommitOutcome, ProblemDetails> {
        let _lock = self.lock_slot(&staged.slot_key)?;
        if self.is_writes_halted() {
            return Err(halted_err());
        }
        let existing = self.read_bundle(&staged.slot_key, true)?;
        let attempt_key = staged
            .envelope
            .payload
            .pending_intent
            .as_ref()
            .map(|i| i.attempt_key.clone());
        let mut history = existing
            .as_ref()
            .map(|b| b.history.clone())
            .unwrap_or_default();
        if let Some(key) = &attempt_key
            && let Some(prev) = history
                .iter()
                .rev()
                .find(|e| e.attempt_key.as_ref() == Some(key))
        {
            if prev.envelope_digest == staged.digest_blake3 {
                staged.committed = true;
                let _ = fs::remove_file(&staged.staging_path);
                return Ok(CommitOutcome::AlreadyCommitted {
                    journal_seq: prev.journal_seq,
                });
            }
            if !is_valid_outcome_transition(&prev.snapshot, &staged.envelope) {
                staged.committed = true;
                let _ = fs::remove_file(&staged.staging_path);
                return Err(ProblemDetails::from_code(
                    "aifina.studio.idempotency_conflict",
                    "attempt key already committed with different envelope",
                )
                .with_status(409));
            }
        }
        if let Some(curr) = existing
            .as_ref()
            .map(|b| b.current.payload.base_working_revision)
            && staged.expected_base_working_revision != Some(curr)
        {
            staged.committed = true;
            let _ = fs::remove_file(&staged.staging_path);
            return Err(ProblemDetails::from_code(
                "aifina.studio.revision_conflict",
                "expected base working revision does not match committed state",
            )
            .with_status(409));
        }
        let next_seq = history.last().map_or(1, |e| e.journal_seq + 1);
        let prev_digest = history.last().map(|e| e.entry_digest.clone());
        let entry_digest = compute_entry_digest(
            next_seq,
            prev_digest.as_deref(),
            attempt_key.as_ref(),
            &staged.digest_blake3,
        )?;
        history.push(RecoveryHistoryEntry {
            journal_seq: next_seq,
            prev_digest,
            attempt_key,
            envelope_digest: staged.digest_blake3.clone(),
            snapshot: staged.envelope.clone(),
            entry_digest,
        });
        let bundle = RecoveryBundle {
            format_version: RECOVERY_BUNDLE_FORMAT_V2.to_owned(),
            current: staged.envelope.clone(),
            history,
        };
        let bytes = canonicalize_jcs_bytes(&bundle).map_err(|e| internal_error(e.to_string()))?;
        atomic_write(&self.root, &staged.final_path, &bytes)?;
        staged.committed = true;
        let _ = fs::remove_file(&staged.staging_path);
        Ok(CommitOutcome::Committed {
            journal_seq: next_seq,
        })
    }

    /// Open a slot, enforce access first, verify format/chain integrity, and reconcile pending intent.
    pub fn open_and_verify(
        &mut self,
        ctx: &TenantCtx,
        db_id: &str,
        scope: &RecoveryOwnerScope,
        verifier: &dyn RecoveryAccessVerifier,
        reconciler: &dyn OutcomeReconciler,
    ) -> Result<Option<OpenedRecovery>, ProblemDetails> {
        let slot_key = scope.slot_key()?;
        if !scope.matches_caller(ctx, db_id) {
            return Err(safe_access_denied());
        }
        let path = self.root.join(format!("{slot_key}.rec.json"));
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path).map_err(|e| internal_error(e.to_string()))?;
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Err(self.deny_or_fence(
                ctx,
                "",
                scope,
                &slot_key,
                verifier,
                incompatible_format("unreadable recovery record preserved"),
            ));
        };
        if value.get("formatVersion").is_none() && value.get("digest").is_some() {
            if !verifier.can_read_document(ctx, "", &scope.document_id) {
                return Err(safe_access_denied());
            }
            return self.read_legacy_v1(slot_key, value).map(Some);
        }
        let bundle = match parse_and_verify_bundle(&bytes) {
            Ok(b) => b,
            Err(err) => {
                let schema = value["schemaId"]
                    .as_str()
                    .or_else(|| value["current"]["schemaId"].as_str())
                    .unwrap_or("");
                return Err(self.deny_or_fence(ctx, schema, scope, &slot_key, verifier, err));
            }
        };
        if bundle.current.payload.owner_scope != *scope
            || !caller_authorized(verifier, ctx, &bundle.current)
        {
            return Err(safe_access_denied());
        }
        let (envelope, continuation) = reconcile_envelope(bundle.current, ctx, scope, reconciler)?;
        Ok(Some(OpenedRecovery::V2 {
            envelope: Box::new(envelope),
            continuation,
        }))
    }

    fn deny_or_fence(
        &mut self,
        ctx: &TenantCtx,
        schema: &str,
        scope: &RecoveryOwnerScope,
        slot_key: &str,
        verifier: &dyn RecoveryAccessVerifier,
        err: ProblemDetails,
    ) -> ProblemDetails {
        if !verifier.can_read_document(ctx, schema, &scope.document_id) {
            return safe_access_denied();
        }
        self.fenced_slots.insert(slot_key.to_owned());
        err
    }

    fn read_legacy_v1(
        &mut self,
        slot_key: String,
        value: Value,
    ) -> Result<OpenedRecovery, ProblemDetails> {
        let cp: EmbeddedStateToken = serde_json::from_value(value).map_err(|_| {
            self.fenced_slots.insert(slot_key.clone());
            incompatible_format("invalid legacy checkpoint preserved")
        })?;
        let raw_jcs_bytes = cp.verify_decompress().inspect_err(|_| {
            self.fenced_slots.insert(slot_key.clone());
        })?;
        let parsed: Value = serde_json::from_slice(&raw_jcs_bytes).map_err(|_| {
            self.fenced_slots.insert(slot_key.clone());
            incompatible_format("invalid legacy snapshot json preserved")
        })?;
        self.fenced_slots.insert(slot_key);
        Ok(OpenedRecovery::LegacyV1 {
            digest_hex: cp.digest,
            sequence: u32::try_from(parsed["sequence"].as_u64().unwrap_or(0)).unwrap_or(0),
            cascade_gen: u32::try_from(parsed["cascadeGen"].as_u64().unwrap_or(0)).unwrap_or(0),
            currency: parsed["currency"].as_str().unwrap_or_default().to_owned(),
            row_keys: parsed["rows"]
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default(),
            raw_jcs_bytes,
        })
    }

    fn read_bundle(
        &mut self,
        slot_key: &str,
        close_on_err: bool,
    ) -> Result<Option<RecoveryBundle>, ProblemDetails> {
        let path = self.root.join(format!("{slot_key}.rec.json"));
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(path).map_err(|e| internal_error(e.to_string()))?;
        parse_and_verify_bundle(&bytes).map(Some).map_err(|err| {
            self.fenced_slots.insert(slot_key.to_owned());
            if close_on_err { write_closed() } else { err }
        })
    }

    fn lock_slot(&self, slot_key: &str) -> Result<File, ProblemDetails> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(self.root.join(format!("{slot_key}.lock")))
            .map_err(|e| internal_error(e.to_string()))?;
        file.lock().map_err(|e| internal_error(e.to_string()))?;
        Ok(file)
    }
}
