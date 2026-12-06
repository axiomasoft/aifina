//! External Ed25519-signed `LocalAuthorityAnchor` (`seal.jcs`, `ADR-015`, `OPUS-Z7-06..09`).
//!
//! Protects standalone encrypted SQLite instances against silent VM/disk cloning, stale restore
//! split-brain, and duplicate statutory document numbering (e.g. УПД №1501–1540):
//! - `seal.jcs` MUST reside physically OUTSIDE the database directory.
//! - Signed with PureEdDSA Ed25519 over canonical RFC 8785 JCS of [`AuthoritySealPayload`].
//! - Detects lineage mismatch or monotonic regressions (`expectedWriterEpoch`,
//!   `highWaterEffectSeq`, `highWaterDocNumbers`) and transitions fail-closed into
//!   [`InstanceWriteMode::ClonedInstanceReadOnly`] (rejecting all writes with HTTP `423`).
//! - Provides [`LocalAuthorityAnchor::enter_fenced_reconciliation`] and
//!   [`LocalAuthorityAnchor::reconcile_doc_sequences_and_promote`] to advance `sys_doc_sequence`
//!   strictly above `maxExternalNumberSeen` before returning to [`InstanceWriteMode::ActiveWriter`].

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEAL_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

pub use crate::authority_keychain::{
    SqliteDrPromotionResult, claim_disaster_recovery_writer_sqlite, compute_lineage_binding_tag,
    lineage_keychain_key,
};

/// Operational write-admission state determined by [`LocalAuthorityAnchor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InstanceWriteMode {
    /// Normal read/write standalone writer.
    ActiveWriter,
    /// Clone or stale rollback detected: writes blocked with HTTP `423`.
    ClonedInstanceReadOnly,
    /// Controlled recovery mode advancing `sys_doc_sequence` past externally issued doc numbers.
    FencedReconciliationMode,
}

/// Canonical unsigned payload serialized via RFC 8785 JCS and signed by Ed25519.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritySealPayload {
    /// Original database lineage identifier created at initialization.
    pub origin_lineage_id: String,
    /// Active writer lineage identifier.
    pub active_lineage_id: String,
    /// Strictly monotonic writer epoch (`>= 1`).
    pub expected_writer_epoch: u64,
    /// Monotonic high-water mark of committed effect/outbox sequences.
    pub high_water_effect_seq: u64,
    /// Monotonic high-water mark of statutory document numbers per sequence key (e.g. `"UPD_2026"`).
    pub high_water_doc_numbers: BTreeMap<String, u64>,
}

/// Persisted external `seal.jcs` artifact combining [`AuthoritySealPayload`] and its Ed25519 signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedAuthoritySeal {
    /// Original database lineage identifier.
    pub origin_lineage_id: String,
    /// Active writer lineage identifier.
    pub active_lineage_id: String,
    /// Strictly monotonic writer epoch.
    pub expected_writer_epoch: u64,
    /// High-water committed effect sequence.
    pub high_water_effect_seq: u64,
    /// High-water document numbers per series.
    pub high_water_doc_numbers: BTreeMap<String, u64>,
    /// Lowercase hex 64-byte PureEdDSA Ed25519 signature over canonical JCS of [`AuthoritySealPayload`].
    pub signature_ed25519: String,
}

impl SignedAuthoritySeal {
    /// Extracts the unsigned [`AuthoritySealPayload`].
    #[must_use]
    pub fn payload(&self) -> AuthoritySealPayload {
        AuthoritySealPayload {
            origin_lineage_id: self.origin_lineage_id.clone(),
            active_lineage_id: self.active_lineage_id.clone(),
            expected_writer_epoch: self.expected_writer_epoch,
            high_water_effect_seq: self.high_water_effect_seq,
            high_water_doc_numbers: self.high_water_doc_numbers.clone(),
        }
    }

    /// Signs `payload` over canonical RFC 8785 JCS with `signing_key`.
    pub fn sign(
        payload: AuthoritySealPayload,
        signing_key: &SigningKey,
    ) -> Result<Self, AuthorityAnchorError> {
        let jcs = canonicalize_jcs_bytes(&payload)
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        let sig = signing_key.sign(&jcs);
        Ok(Self {
            origin_lineage_id: payload.origin_lineage_id,
            active_lineage_id: payload.active_lineage_id,
            expected_writer_epoch: payload.expected_writer_epoch,
            high_water_effect_seq: payload.high_water_effect_seq,
            high_water_doc_numbers: payload.high_water_doc_numbers,
            signature_ed25519: hex::encode(sig.to_bytes()),
        })
    }

    /// Verifies `signature_ed25519` over canonical RFC 8785 JCS of [`AuthoritySealPayload`].
    pub fn verify(&self, verifying_key: &VerifyingKey) -> Result<(), AuthorityAnchorError> {
        let sig_bytes = hex::decode(&self.signature_ed25519)
            .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
        let sig = Signature::from_bytes(&sig_arr);
        let jcs = canonicalize_jcs_bytes(&self.payload())
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        verifying_key
            .verify(&jcs, &sig)
            .map_err(|_| AuthorityAnchorError::InvalidSignature)
    }
}

/// Snapshot of the local SQLite database's authority metadata compared against external `seal.jcs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDbAuthorityState {
    /// Lineage identifier stored inside the local DB.
    pub lineage_id: String,
    /// Writer epoch stored inside the local DB.
    pub writer_epoch: u64,
    /// Last committed effect sequence inside the local DB.
    pub effect_seq: u64,
    /// Last issued document number per sequence key (`sys_doc_sequence`).
    pub doc_numbers: BTreeMap<String, u64>,
}

/// Errors returned by [`LocalAuthorityAnchor`].
#[derive(Debug, thiserror::Error)]
pub enum AuthorityAnchorError {
    /// External `seal.jcs` path illegally resides inside the database directory.
    #[error("authority seal.jcs must reside strictly outside DB directory")]
    SealInsideDbDirectory,
    /// External `seal.jcs` already exists at target path; refusing to overwrite an existing anchor.
    #[error("authority seal.jcs already exists at target path")]
    SealAlreadyExists,
    /// Ed25519 signature verification failed (tampered or forged `seal.jcs`).
    #[error("authority seal.jcs Ed25519 signature invalid")]
    InvalidSignature,
    /// Invalid state transition (e.g. reconciling from `ActiveWriter` instead of `ClonedInstanceReadOnly`).
    #[error("invalid authority anchor transition: {0}")]
    InvalidTransition(String),
    /// Monotonic invariant regression on seal advancement.
    #[error("monotonic regression rejected: {0}")]
    MonotonicRegression(String),
    /// Serialization / JCS error.
    #[error("seal serialization error: {0}")]
    Serialization(String),
    /// Filesystem I/O error.
    #[error("seal I/O error: {0}")]
    Io(String),
}

/// External local authority anchor (`seal.jcs`) enforcing anti-clone & DR reconciliation invariants.
pub struct LocalAuthorityAnchor {
    seal_path: PathBuf,
    verifying_key: VerifyingKey,
    mode: InstanceWriteMode,
    last_verified_seal: SignedAuthoritySeal,
    mismatch_reason: Option<String>,
}

impl LocalAuthorityAnchor {
    /// Validates that `seal_path` resides strictly outside `db_dir` without creating any
    /// directories or files on disk.
    pub fn validate_seal_outside_db_dir(
        seal_path: &Path,
        db_dir: &Path,
    ) -> Result<(), AuthorityAnchorError> {
        let canon_db = Self::resolve_path_lexically(db_dir)?;
        let parent = seal_path
            .parent()
            .ok_or_else(|| AuthorityAnchorError::Io("seal path has no parent directory".into()))?;
        let canon_parent = Self::resolve_path_lexically(parent)?;
        if canon_parent.starts_with(&canon_db) {
            return Err(AuthorityAnchorError::SealInsideDbDirectory);
        }
        Ok(())
    }

    fn resolve_path_lexically(path: &Path) -> Result<PathBuf, AuthorityAnchorError> {
        if let Ok(canon) = fs::canonicalize(path) {
            return Ok(canon);
        }
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?
                .join(path)
        };
        let mut existing = abs.as_path();
        let mut suffix: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            let Some(name) = existing.file_name() else {
                break;
            };
            suffix.push(name.to_os_string());
            let Some(parent) = existing.parent() else {
                break;
            };
            existing = parent;
        }
        let mut resolved = fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
        for seg in suffix.into_iter().rev() {
            match Path::new(&seg).components().next() {
                Some(Component::ParentDir) => {
                    resolved.pop();
                }
                Some(Component::CurDir) => {}
                _ => resolved.push(seg),
            }
        }
        Ok(resolved)
    }

    fn assert_seal_outside_db_dir(
        seal_path: &Path,
        db_dir: &Path,
    ) -> Result<(), AuthorityAnchorError> {
        Self::validate_seal_outside_db_dir(seal_path, db_dir)?;
        let canon_db = fs::canonicalize(db_dir).unwrap_or_else(|_| db_dir.to_path_buf());
        let parent = seal_path
            .parent()
            .ok_or_else(|| AuthorityAnchorError::Io("seal path has no parent directory".into()))?;
        if !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        }
        let canon_parent =
            fs::canonicalize(parent).map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        if canon_parent.starts_with(&canon_db) {
            return Err(AuthorityAnchorError::SealInsideDbDirectory);
        }
        Ok(())
    }

    fn unique_tmp_path(path: &Path) -> PathBuf {
        let n = SEAL_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("seal.jcs");
        path.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()))
    }

    fn write_new_file_with_perms(tmp: &Path, bytes: &[u8]) -> Result<(), AuthorityAnchorError> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp)
            .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        }
        f.write_all(bytes)
            .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        f.sync_all()
            .map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        Ok(())
    }

    fn write_seal_new_exclusive(
        path: &Path,
        seal: &SignedAuthoritySeal,
    ) -> Result<(), AuthorityAnchorError> {
        if path.symlink_metadata().is_ok() {
            return Err(AuthorityAnchorError::SealAlreadyExists);
        }
        let bytes = canonicalize_jcs_bytes(seal)
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        let tmp = Self::unique_tmp_path(path);
        if let Err(e) = Self::write_new_file_with_perms(&tmp, &bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        match fs::hard_link(&tmp, path) {
            Ok(()) => {
                let _ = fs::remove_file(&tmp);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&tmp);
                return Err(AuthorityAnchorError::SealAlreadyExists);
            }
            Err(e) if e.kind() == ErrorKind::Unsupported => {
                let _ = fs::remove_file(&tmp);
                let mut f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .map_err(|err| {
                        if err.kind() == ErrorKind::AlreadyExists {
                            AuthorityAnchorError::SealAlreadyExists
                        } else {
                            AuthorityAnchorError::Io(err.to_string())
                        }
                    })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    f.set_permissions(fs::Permissions::from_mode(0o600))
                        .map_err(|err| AuthorityAnchorError::Io(err.to_string()))?;
                }
                f.write_all(&bytes)
                    .map_err(|err| AuthorityAnchorError::Io(err.to_string()))?;
                f.sync_all()
                    .map_err(|err| AuthorityAnchorError::Io(err.to_string()))?;
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(AuthorityAnchorError::Io(e.to_string()));
            }
        }
        #[cfg(unix)]
        if let Some(parent) = path.parent()
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    fn write_seal_atomic(
        path: &Path,
        seal: &SignedAuthoritySeal,
    ) -> Result<(), AuthorityAnchorError> {
        let bytes = canonicalize_jcs_bytes(seal)
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        let tmp = Self::unique_tmp_path(path);
        if let Err(e) = Self::write_new_file_with_perms(&tmp, &bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            AuthorityAnchorError::Io(e.to_string())
        })?;
        #[cfg(unix)]
        if let Some(parent) = path.parent()
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    /// Initializes and persists a fresh signed external `seal.jcs` strictly outside `db_dir`,
    /// failing closed with [`AuthorityAnchorError::SealAlreadyExists`] if a seal file already exists.
    pub fn initialize_new(
        seal_path: PathBuf,
        db_dir: &Path,
        payload: AuthoritySealPayload,
        signing_key: &SigningKey,
    ) -> Result<Self, AuthorityAnchorError> {
        Self::assert_seal_outside_db_dir(&seal_path, db_dir)?;
        let signed = SignedAuthoritySeal::sign(payload, signing_key)?;
        Self::write_seal_new_exclusive(&seal_path, &signed)?;
        Ok(Self {
            seal_path,
            verifying_key: signing_key.verifying_key(),
            mode: InstanceWriteMode::ActiveWriter,
            last_verified_seal: signed,
            mismatch_reason: None,
        })
    }

    /// Loads external `seal.jcs`, verifies its Ed25519 signature over JCS, and compares it against
    /// `local_state`. Any lineage mismatch or monotonic rollback enters
    /// [`InstanceWriteMode::ClonedInstanceReadOnly`].
    pub fn load_and_verify(
        seal_path: PathBuf,
        db_dir: &Path,
        verifying_key: VerifyingKey,
        local_state: &LocalDbAuthorityState,
    ) -> Result<Self, AuthorityAnchorError> {
        Self::assert_seal_outside_db_dir(&seal_path, db_dir)?;
        let bytes = fs::read(&seal_path).map_err(|e| AuthorityAnchorError::Io(e.to_string()))?;
        let seal: SignedAuthoritySeal = serde_json::from_slice(&bytes)
            .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
        seal.verify(&verifying_key)?;

        let mut mismatch: Option<String> = None;
        if local_state.lineage_id != seal.active_lineage_id {
            mismatch = Some(format!(
                "lineage mismatch: local='{}' != seal='{}'",
                local_state.lineage_id, seal.active_lineage_id
            ));
        } else if local_state.writer_epoch < seal.expected_writer_epoch {
            mismatch = Some(format!(
                "stale writer epoch: local={} < expected={}",
                local_state.writer_epoch, seal.expected_writer_epoch
            ));
        } else if local_state.effect_seq < seal.high_water_effect_seq {
            mismatch = Some(format!(
                "stale effect_seq: local={} < high_water={}",
                local_state.effect_seq, seal.high_water_effect_seq
            ));
        } else {
            for (series, &high_doc) in &seal.high_water_doc_numbers {
                let local_doc = local_state.doc_numbers.get(series).copied().unwrap_or(0);
                if local_doc < high_doc {
                    mismatch = Some(format!(
                        "stale doc sequence '{series}': local={local_doc} < high_water={high_doc}"
                    ));
                    break;
                }
            }
        }

        let mode = if mismatch.is_some() {
            InstanceWriteMode::ClonedInstanceReadOnly
        } else {
            InstanceWriteMode::ActiveWriter
        };

        Ok(Self {
            seal_path,
            verifying_key,
            mode,
            last_verified_seal: seal,
            mismatch_reason: mismatch,
        })
    }

    /// Returns the current [`InstanceWriteMode`].
    #[must_use]
    pub const fn mode(&self) -> InstanceWriteMode {
        self.mode
    }

    /// Returns the diagnostic mismatch reason when cloned/stale state was detected.
    #[must_use]
    pub fn mismatch_reason(&self) -> Option<&str> {
        self.mismatch_reason.as_deref()
    }

    /// Returns the latest verified [`SignedAuthoritySeal`].
    #[must_use]
    pub const fn seal(&self) -> &SignedAuthoritySeal {
        &self.last_verified_seal
    }

    /// Enforces write admission: returns HTTP `423 Locked` [`ProblemDetails`] whenever the
    /// instance is in `CLONED_INSTANCE_READ_ONLY` or `FENCED_RECONCILIATION_MODE`.
    pub fn assert_write_allowed(&self) -> Result<(), ProblemDetails> {
        match self.mode {
            InstanceWriteMode::ActiveWriter => Ok(()),
            InstanceWriteMode::ClonedInstanceReadOnly => {
                let detail = self.mismatch_reason.clone().unwrap_or_else(|| {
                    "Database clone or stale restore detected against external seal.jcs".to_owned()
                });
                Err(ProblemDetails::from_code(
                    "aifina.storage.cloned_instance_read_only",
                    detail,
                )
                .with_status(423)
                .with_hint(
                    "Enter FENCED_RECONCILIATION_MODE, import max external doc numbers, and promote epoch before writing.",
                ))
            }
            InstanceWriteMode::FencedReconciliationMode => Err(ProblemDetails::from_code(
                "aifina.storage.fenced_reconciliation_active",
                "Instance is in FENCED_RECONCILIATION_MODE; normal writes remain locked until promotion",
            )
            .with_status(423)
            .with_hint(
                "Complete sys_doc_sequence reconciliation via reconcile_doc_sequences_and_promote().",
            )),
        }
    }

    /// Advances high-water marks monotonically in `ActiveWriter` mode and persists a newly signed `seal.jcs`.
    pub fn record_commit_high_water(
        &mut self,
        new_effect_seq: u64,
        doc_numbers: &BTreeMap<String, u64>,
        signing_key: &SigningKey,
    ) -> Result<(), AuthorityAnchorError> {
        if self.mode != InstanceWriteMode::ActiveWriter {
            return Err(AuthorityAnchorError::InvalidTransition(
                "cannot record commit high-water outside ACTIVE_WRITER mode".to_owned(),
            ));
        }
        if new_effect_seq < self.last_verified_seal.high_water_effect_seq {
            return Err(AuthorityAnchorError::MonotonicRegression(format!(
                "effect_seq {new_effect_seq} < {}",
                self.last_verified_seal.high_water_effect_seq
            )));
        }
        let mut merged_docs = self.last_verified_seal.high_water_doc_numbers.clone();
        for (series, &num) in doc_numbers {
            let prev = merged_docs.get(series).copied().unwrap_or(0);
            if num < prev {
                return Err(AuthorityAnchorError::MonotonicRegression(format!(
                    "doc series '{series}' regressed: {num} < {prev}"
                )));
            }
            merged_docs.insert(series.clone(), num);
        }
        let payload = AuthoritySealPayload {
            origin_lineage_id: self.last_verified_seal.origin_lineage_id.clone(),
            active_lineage_id: self.last_verified_seal.active_lineage_id.clone(),
            expected_writer_epoch: self.last_verified_seal.expected_writer_epoch,
            high_water_effect_seq: new_effect_seq,
            high_water_doc_numbers: merged_docs,
        };
        let signed = SignedAuthoritySeal::sign(payload, signing_key)?;
        signed.verify(&self.verifying_key)?;
        Self::write_seal_atomic(&self.seal_path, &signed)?;
        self.last_verified_seal = signed;
        Ok(())
    }

    /// Immediately fences this live anchor into [`InstanceWriteMode::ClonedInstanceReadOnly`]
    /// when a write-ahead `seal.jcs` advance succeeded but the subsequent SQLite `COMMIT;` failed,
    /// ensuring subsequent in-process writes fail closed with HTTP `423` just like a post-crash reopen.
    pub fn fence_after_commit_failure(&mut self, reason: impl Into<String>) {
        self.mode = InstanceWriteMode::ClonedInstanceReadOnly;
        self.mismatch_reason = Some(reason.into());
    }

    /// Transitions from `CLONED_INSTANCE_READ_ONLY` into `FENCED_RECONCILIATION_MODE` for DR recovery.
    pub fn enter_fenced_reconciliation(&mut self) -> Result<(), AuthorityAnchorError> {
        if self.mode != InstanceWriteMode::ClonedInstanceReadOnly {
            return Err(AuthorityAnchorError::InvalidTransition(format!(
                "expected CLONED_INSTANCE_READ_ONLY, currently {:?}",
                self.mode
            )));
        }
        self.mode = InstanceWriteMode::FencedReconciliationMode;
        Ok(())
    }

    /// Reconciles `sys_doc_sequence` strictly above `max_external_number_seen` (and above both the
    /// local DB and external seal high-water marks), promotes `expectedWriterEpoch` + `activeLineageId`,
    /// persists a newly signed `seal.jcs`, and returns the map of next allocatable document numbers
    /// (`next_number = max(...) + 1`) while restoring [`InstanceWriteMode::ActiveWriter`].
    pub fn reconcile_doc_sequences_and_promote(
        &mut self,
        local_state: &mut LocalDbAuthorityState,
        new_active_lineage_id: String,
        max_external_number_seen: &BTreeMap<String, u64>,
        signing_key: &SigningKey,
    ) -> Result<BTreeMap<String, u64>, AuthorityAnchorError> {
        if self.mode != InstanceWriteMode::FencedReconciliationMode {
            return Err(AuthorityAnchorError::InvalidTransition(
                "must be in FENCED_RECONCILIATION_MODE before promotion".to_owned(),
            ));
        }

        let promoted_epoch = self
            .last_verified_seal
            .expected_writer_epoch
            .max(local_state.writer_epoch)
            .saturating_add(1);
        let promoted_effect_seq = self
            .last_verified_seal
            .high_water_effect_seq
            .max(local_state.effect_seq);

        let mut reconciled_high_water = self.last_verified_seal.high_water_doc_numbers.clone();
        for (series, &num) in &local_state.doc_numbers {
            let entry = reconciled_high_water.entry(series.clone()).or_insert(0);
            if num > *entry {
                *entry = num;
            }
        }
        for (series, &ext_max) in max_external_number_seen {
            let entry = reconciled_high_water.entry(series.clone()).or_insert(0);
            if ext_max > *entry {
                *entry = ext_max;
            }
        }

        let mut next_allocatable = BTreeMap::new();
        for (series, &high_water) in &reconciled_high_water {
            next_allocatable.insert(series.clone(), high_water.saturating_add(1));
        }

        let payload = AuthoritySealPayload {
            origin_lineage_id: self.last_verified_seal.origin_lineage_id.clone(),
            active_lineage_id: new_active_lineage_id.clone(),
            expected_writer_epoch: promoted_epoch,
            high_water_effect_seq: promoted_effect_seq,
            high_water_doc_numbers: reconciled_high_water.clone(),
        };
        let signed = SignedAuthoritySeal::sign(payload, signing_key)?;
        signed.verify(&self.verifying_key)?;
        Self::write_seal_atomic(&self.seal_path, &signed)?;

        local_state.lineage_id = new_active_lineage_id;
        local_state.writer_epoch = promoted_epoch;
        local_state.effect_seq = promoted_effect_seq;
        local_state.doc_numbers = reconciled_high_water;

        self.last_verified_seal = signed;
        self.mode = InstanceWriteMode::ActiveWriter;
        self.mismatch_reason = None;
        Ok(next_allocatable)
    }
}
