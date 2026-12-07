//! Pre-traffic backup/PITR resurrection guard (`reapply_post_cutoff_destruction_acts`) and
//! `ModeMigration` (`P2.3`) rewrapped `pii_vault_bundle` export/import.
//!
//! Fail-closed invariant:
//! Backup restore, PITR recovery, and `pii_vault_bundle` import MUST verify an independently
//! surviving Ed25519-signed & hash-chained WORM destruction history through a trusted cutoff
//! BEFORE opening the service to traffic. Missing, tampered, or stale history keeps the
//! service closed (`Err(PiiVaultError::WormHistoryUnverifiable)`).

use std::fs;
use std::io::Write;
use std::path::Path;

use aifina_core::canonicalize_jcs_bytes;
use aifina_ports::{ExternalRetentionKeyringPort, SubjectKeySlotRef};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::pii_vault::envelope_crypto::PiiEnvelopeCrypto;
use crate::pii_vault::store_port::PiiVaultStore;
use crate::pii_vault::{
    BlindIndexRecord, DestructionActRecord, DestructionSlot, KeySlot, PiiVaultError,
    RetentionHoldRecord, SubjectRecord, VaultCipherRecord, VaultKeyRecord,
};

/// Durable write-ahead external WORM destruction history sink invoked strictly BEFORE
/// Phase 4 database destruction commit (`Blocker 6` anti-gap / anti-resurrection invariant).
///
/// Implementations MUST serialize writers, verify the existing hash chain, append and re-sign
/// the act idempotently, and durably `fsync` both the file and parent directory before returning
/// `Ok(())`. Returning `Err` aborts Phase 4 DB commit so no committed destruction can ever be
/// absent from external WORM history.
pub trait WormDestructionHistorySink: Send + Sync {
    /// Durably appends and fsyncs `act` + `journal_payload_jcs` to external signed WORM history.
    fn append_and_fsync_act(
        &self,
        act: &DestructionActRecord,
        journal_payload_jcs: &str,
        verified_through_utc_ms: i64,
    ) -> Result<(), PiiVaultError>;
}

/// Single hash-chained entry inside an independently surviving external WORM destruction log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedWormActEntry {
    /// Monotonic sequence number (`>= 1`).
    pub seq: u64,
    /// Previous entry hash (`"GENESIS"` for `seq == 1`).
    pub prev_entry_hash: String,
    /// Canonical WORM destruction act record.
    pub act: DestructionActRecord,
    /// Canonical JCS journal extract string paired with `act`.
    pub journal_payload_jcs: String,
    /// SHA-256 hex of `(seq, prev_entry_hash, act, journal_payload_jcs)`.
    pub entry_hash: String,
}

/// Independently surviving, Ed25519-signed WORM destruction act history stored outside DB backups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedWormActHistory {
    /// Format tag (`"aifina.pii.worm_history.v1"`).
    pub format_version: String,
    /// Trusted cutoff UTC epoch ms through which this WORM history is authoritative.
    pub verified_through_utc_ms: i64,
    /// Ordered hash-chained WORM destruction act entries.
    pub entries: Vec<SignedWormActEntry>,
    /// Final chain head hash (`"GENESIS"` if `entries` is empty).
    pub head_hash: String,
    /// Lowercase hex Ed25519 signature over `(format_version, verified_through_utc_ms, head_hash)`.
    pub signature_hex: String,
}

impl SignedWormActHistory {
    /// Builds and signs a canonical [`SignedWormActHistory`] from ordered destruction acts.
    pub fn build_signed(
        verified_through_utc_ms: i64,
        acts: &[(DestructionActRecord, String)],
        signing_key: &SigningKey,
    ) -> Result<Self, PiiVaultError> {
        let mut entries = Vec::with_capacity(acts.len());
        let mut prev = "GENESIS".to_owned();
        for (idx, (act, journal_jcs)) in acts.iter().enumerate() {
            let seq = u64::try_from(idx + 1)
                .map_err(|_| PiiVaultError::WormHistoryUnverifiable("seq overflow".to_owned()))?;
            let entry_hash = compute_entry_hash(seq, &prev, act, journal_jcs)?;
            entries.push(SignedWormActEntry {
                seq,
                prev_entry_hash: prev,
                act: act.clone(),
                journal_payload_jcs: journal_jcs.clone(),
                entry_hash: entry_hash.clone(),
            });
            prev = entry_hash;
        }
        let head_hash = prev;
        let format_version = "aifina.pii.worm_history.v1".to_owned();
        let digest =
            compute_history_sig_digest(&format_version, verified_through_utc_ms, &head_hash);
        let sig = signing_key.sign(&digest);
        Ok(Self {
            format_version,
            verified_through_utc_ms,
            entries,
            head_hash,
            signature_hex: hex::encode(sig.to_bytes()),
        })
    }

    /// Verifies signature, hash chain integrity, and trusted cutoff coverage.
    /// Fails closed on any missing/corrupt/tampered/stale history!
    pub fn verify_through_cutoff(
        &self,
        required_cutoff_utc_ms: i64,
        verifying_key: &VerifyingKey,
    ) -> Result<(), PiiVaultError> {
        if self.format_version != "aifina.pii.worm_history.v1" {
            return Err(PiiVaultError::WormHistoryUnverifiable(
                "unsupported WORM history format_version".to_owned(),
            ));
        }
        if self.verified_through_utc_ms < required_cutoff_utc_ms {
            return Err(PiiVaultError::WormHistoryUnverifiable(format!(
                "WORM history verified_through_utc_ms ({}) < required trusted cutoff ({required_cutoff_utc_ms})",
                self.verified_through_utc_ms
            )));
        }

        let mut expected_prev = "GENESIS".to_owned();
        for (idx, entry) in self.entries.iter().enumerate() {
            let expected_seq = u64::try_from(idx + 1).unwrap_or(0);
            if entry.seq != expected_seq || entry.prev_entry_hash != expected_prev {
                return Err(PiiVaultError::WormHistoryUnverifiable(format!(
                    "broken WORM hash chain at seq {}",
                    entry.seq
                )));
            }
            let recomputed = compute_entry_hash(
                entry.seq,
                &entry.prev_entry_hash,
                &entry.act,
                &entry.journal_payload_jcs,
            )?;
            if recomputed != entry.entry_hash {
                return Err(PiiVaultError::WormHistoryUnverifiable(format!(
                    "tampered WORM entry hash at seq {}",
                    entry.seq
                )));
            }
            expected_prev = recomputed;
        }

        if expected_prev != self.head_hash {
            return Err(PiiVaultError::WormHistoryUnverifiable(
                "WORM history head_hash mismatch".to_owned(),
            ));
        }

        let sig_bytes = hex::decode(&self.signature_hex).map_err(|_| {
            PiiVaultError::WormHistoryUnverifiable("invalid signature hex".to_owned())
        })?;
        let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
            PiiVaultError::WormHistoryUnverifiable("signature must be 64 bytes".to_owned())
        })?;
        let sig = Signature::from_bytes(&sig_arr);
        let digest = compute_history_sig_digest(
            &self.format_version,
            self.verified_through_utc_ms,
            &self.head_hash,
        );
        verifying_key.verify(&digest, &sig).map_err(|_| {
            PiiVaultError::WormHistoryUnverifiable(
                "WORM history Ed25519 signature invalid".to_owned(),
            )
        })
    }

    /// Loads and parses a persisted [`SignedWormActHistory`] from `path`.
    pub fn load_from_file(path: &Path) -> Result<Self, PiiVaultError> {
        let bytes = fs::read(path).map_err(|e| {
            PiiVaultError::WormHistoryUnverifiable(format!(
                "failed to read external WORM history '{}': {e}",
                path.display()
            ))
        })?;
        serde_json::from_slice(&bytes).map_err(|e| {
            PiiVaultError::WormHistoryUnverifiable(format!(
                "corrupted external WORM history '{}': {e}",
                path.display()
            ))
        })
    }

    /// Atomically persists this [`SignedWormActHistory`] as canonical RFC 8785 JCS to `path`.
    pub fn save_atomic_jcs(&self, path: &Path) -> Result<(), PiiVaultError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                PiiVaultError::Storage(format!("create WORM history parent dir: {e}"))
            })?;
        }
        let jcs = canonicalize_jcs_bytes(self)
            .map_err(|e| PiiVaultError::Storage(format!("WORM history JCS encode: {e}")))?;
        let tmp = path.with_extension("worm.tmp");
        {
            let mut f = fs::File::create(&tmp)
                .map_err(|e| PiiVaultError::Storage(format!("create WORM history tmp: {e}")))?;
            f.write_all(&jcs)
                .map_err(|e| PiiVaultError::Storage(format!("write WORM history tmp: {e}")))?;
            f.sync_all()
                .map_err(|e| PiiVaultError::Storage(format!("fsync WORM history tmp: {e}")))?;
        }
        fs::rename(&tmp, path)
            .map_err(|e| PiiVaultError::Storage(format!("rename WORM history tmp: {e}")))?;
        #[cfg(unix)]
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Ok(dir) = fs::File::open(parent)
        {
            dir.sync_all().map_err(|e| {
                PiiVaultError::Storage(format!("fsync WORM history parent dir: {e}"))
            })?;
        }
        Ok(())
    }

    /// Appends one committed destruction act to an existing verified [`SignedWormActHistory`]
    /// (idempotently skipping duplicates by `(org_id, subject_id, destroyed_slot)`) and re-signs
    /// the updated chain head through `verified_through_utc_ms`.
    pub fn append_act_and_sign(
        &self,
        act: DestructionActRecord,
        journal_payload_jcs: String,
        verified_through_utc_ms: i64,
        signing_key: &SigningKey,
    ) -> Result<Self, PiiVaultError> {
        self.verify_through_cutoff(self.verified_through_utc_ms, &signing_key.verifying_key())?;
        let mut acts: Vec<(DestructionActRecord, String)> = self
            .entries
            .iter()
            .map(|e| (e.act.clone(), e.journal_payload_jcs.clone()))
            .collect();
        let already = acts.iter().any(|(existing, _)| {
            existing.org_id == act.org_id
                && existing.subject_id == act.subject_id
                && existing.destroyed_slot == act.destroyed_slot
        });
        if !already {
            acts.push((act, journal_payload_jcs));
        }
        let cutoff = self.verified_through_utc_ms.max(verified_through_utc_ms);
        Self::build_signed(cutoff, &acts, signing_key)
    }
}

fn compute_entry_hash(
    seq: u64,
    prev_hash: &str,
    act: &DestructionActRecord,
    journal_jcs: &str,
) -> Result<String, PiiVaultError> {
    let payload = serde_json::json!({
        "seq": seq,
        "prevEntryHash": prev_hash,
        "act": act,
        "journalPayloadJcs": journal_jcs,
    });
    let jcs = canonicalize_jcs_bytes(&payload)
        .map_err(|e| PiiVaultError::WormHistoryUnverifiable(format!("JCS error: {e}")))?;
    Ok(hex::encode(Sha256::digest(&jcs)))
}

fn compute_history_sig_digest(
    format_version: &str,
    verified_through_utc_ms: i64,
    head_hash: &str,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(format_version.as_bytes());
    h.update(b"\n");
    h.update(verified_through_utc_ms.to_le_bytes());
    h.update(b"\n");
    h.update(head_hash.as_bytes());
    h.finalize().into()
}

/// Summary of a pre-traffic post-cutoff destruction act replay pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayReport {
    /// Total verified acts inspected for `org_id`.
    pub verified_acts_scanned: usize,
    /// Acts that actively remediated resurrected keys/ciphertexts/indexes.
    pub reapplied_count: usize,
    /// Acts that were already satisfied (idempotent no-op).
    pub already_applied_count: usize,
}

/// Fail-closed pre-traffic guard replaying all verified WORM destruction acts for `org_id`
/// against a restored backup, PITR snapshot, or imported bundle.
///
/// - If `worm_history` is `None` or fails signature/chain/cutoff verification -> returns
///   `Err(PiiVaultError::WormHistoryUnverifiable)` so the service stays CLOSED!
/// - Replays both `OPT_OPERATIONAL_DEK` (partial) and `ALL_SUBJECT_KEYS` (full) acts
///   idempotently by `(org_id, subject_id, destroyed_slot)` and revokes external keyring slots,
///   without touching unaffected control subjects.
pub async fn reapply_post_cutoff_destruction_acts<S: PiiVaultStore>(
    store: &S,
    keyring: &dyn ExternalRetentionKeyringPort,
    org_id: &str,
    required_cutoff_utc_ms: i64,
    worm_history: Option<&SignedWormActHistory>,
    verifying_key: &VerifyingKey,
) -> Result<ReplayReport, PiiVaultError> {
    let history = worm_history.ok_or_else(|| {
        PiiVaultError::WormHistoryUnverifiable(
            "missing independently surviving WORM destruction act history; refusing to open traffic"
                .to_owned(),
        )
    })?;
    let committed_acts = store.list_committed_destruction_acts(org_id).await?;
    let db_last_destruction_ms = committed_acts
        .iter()
        .map(|a| a.created_at)
        .max()
        .unwrap_or(0);
    let effective_cutoff_ms = required_cutoff_utc_ms.max(db_last_destruction_ms);
    history.verify_through_cutoff(effective_cutoff_ms, verifying_key)?;

    for db_act in &committed_acts {
        let present = history.entries.iter().any(|e| {
            e.act.org_id == db_act.org_id
                && e.act.subject_id == db_act.subject_id
                && e.act.destroyed_slot == db_act.destroyed_slot
                && e.act.act_number == db_act.act_number
                && e.act.destroyed_key_sha256 == db_act.destroyed_key_sha256
        });
        if !present {
            return Err(PiiVaultError::WormHistoryUnverifiable(format!(
                "committed DB destruction act '{}' ({}, {:?}) is missing from external WORM history",
                db_act.act_number, db_act.subject_id, db_act.destroyed_slot
            )));
        }
    }

    let mut report = ReplayReport {
        verified_acts_scanned: 0,
        reapplied_count: 0,
        already_applied_count: 0,
    };

    for entry in &history.entries {
        if entry.act.org_id != org_id {
            continue;
        }
        report.verified_acts_scanned += 1;

        // Also ensure external keyring slot(s) are permanently revoked!
        if let Ok((_subj, keys, _ciphers, _holds)) = store
            .load_subject_state(org_id, &entry.act.subject_id)
            .await
        {
            for k in &keys {
                let should_revoke = match entry.act.destroyed_slot {
                    DestructionSlot::OptOperationalDek => k.key_slot == KeySlot::OptOperationalDek,
                    DestructionSlot::AllSubjectKeys => true,
                };
                if should_revoke {
                    let slot_ref = SubjectKeySlotRef::new(
                        &k.org_id,
                        &k.retention_bucket_id,
                        &k.subject_id,
                        k.key_slot.as_sql(),
                    );
                    keyring.revoke_subject_slot(&slot_ref)?;
                }
            }
        }

        let mutated = store
            .replay_verified_destruction_act(&entry.act, &entry.journal_payload_jcs)
            .await?;
        if mutated {
            report.reapplied_count += 1;
        } else {
            report.already_applied_count += 1;
        }
    }

    Ok(report)
}

/// Portable `pii_vault_bundle` section for `Online ModeMigration` (`P2.3`, `ADR-013`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiiVaultBundle {
    /// Organization ID.
    pub org_id: String,
    /// Snapshot cutoff timestamp (UTC epoch ms).
    pub snapshot_cutoff_utc_ms: i64,
    /// Exported subject records.
    pub subjects: Vec<SubjectRecord>,
    /// Exported retention holds.
    pub holds: Vec<RetentionHoldRecord>,
    /// Exported keys rewrapped under the target contour's external keyring!
    pub rewrapped_keys: Vec<VaultKeyRecord>,
    /// Exported AEAD ciphertexts (payload bytes preserved identically!).
    pub ciphers: Vec<VaultCipherRecord>,
    /// Exported blind indexes.
    pub blind_indexes: Vec<BlindIndexRecord>,
}

/// Exports a subject's PII vault state into a [`PiiVaultBundle`], rewrapping active DEKs from
/// `source_keyring` onto `target_keyring` while preserving all `pii_vault_cipher` bytes verbatim!
pub async fn export_pii_vault_bundle<S: PiiVaultStore>(
    store: &S,
    source_keyring: &dyn ExternalRetentionKeyringPort,
    target_keyring: &dyn ExternalRetentionKeyringPort,
    org_id: &str,
    subject_ids: &[String],
    snapshot_cutoff_utc_ms: i64,
) -> Result<PiiVaultBundle, PiiVaultError> {
    let mut bundle = PiiVaultBundle {
        org_id: org_id.to_owned(),
        snapshot_cutoff_utc_ms,
        subjects: Vec::new(),
        holds: Vec::new(),
        rewrapped_keys: Vec::new(),
        ciphers: Vec::new(),
        blind_indexes: Vec::new(),
    };

    for sid in subject_ids {
        let (subj, keys, ciphers, holds) = store.load_subject_state(org_id, sid).await?;
        let blind_indexes = store.load_subject_blind_indexes(org_id, sid).await?;
        bundle.subjects.push(subj);
        bundle.holds.extend(holds);
        bundle.ciphers.extend(ciphers);
        bundle.blind_indexes.extend(blind_indexes);
        for mut k in keys {
            if k.active
                && let Some(ref wrapped) = k.wrapped_dek_blob
            {
                let slot_ref = SubjectKeySlotRef::new(
                    &k.org_id,
                    &k.retention_bucket_id,
                    &k.subject_id,
                    k.key_slot.as_sql(),
                );
                let dek =
                    PiiEnvelopeCrypto::unwrap_dek_external(source_keyring, &slot_ref, wrapped)?;
                let rewrapped =
                    PiiEnvelopeCrypto::wrap_dek_external(target_keyring, &slot_ref, &dek)?;
                k.wrapped_dek_blob = Some(rewrapped);
            }
            bundle.rewrapped_keys.push(k);
        }
    }

    Ok(bundle)
}

/// Imports a [`PiiVaultBundle`] into `target_store` and immediately executes fail-closed
/// [`reapply_post_cutoff_destruction_acts`] against the independently surviving WORM history
/// BEFORE opening the target service to traffic.
pub async fn import_pii_vault_bundle_and_reapply<S: PiiVaultStore>(
    target_store: &S,
    target_keyring: &dyn ExternalRetentionKeyringPort,
    bundle: &PiiVaultBundle,
    required_cutoff_utc_ms: i64,
    worm_history: Option<&SignedWormActHistory>,
    verifying_key: &VerifyingKey,
) -> Result<ReplayReport, PiiVaultError> {
    // Fail-closed BEFORE importing a single byte if WORM history is missing or unverifiable!
    let history = worm_history.ok_or_else(|| {
        PiiVaultError::WormHistoryUnverifiable(
            "bundle import requires verified WORM destruction history".to_owned(),
        )
    })?;
    history.verify_through_cutoff(required_cutoff_utc_ms, verifying_key)?;

    for subj in &bundle.subjects {
        let keys: Vec<VaultKeyRecord> = bundle
            .rewrapped_keys
            .iter()
            .filter(|k| k.subject_id == subj.id)
            .cloned()
            .collect();
        let ciphers: Vec<VaultCipherRecord> = bundle
            .ciphers
            .iter()
            .filter(|c| c.subject_id == subj.id)
            .cloned()
            .collect();
        let indexes: Vec<BlindIndexRecord> = bundle
            .blind_indexes
            .iter()
            .filter(|b| b.subject_id == subj.id)
            .cloned()
            .collect();
        target_store
            .insert_subject_bundle(subj, &keys, &ciphers, &indexes)
            .await?;
    }
    for h in &bundle.holds {
        let _ = target_store.register_retention_hold(h).await?;
    }

    reapply_post_cutoff_destruction_acts(
        target_store,
        target_keyring,
        &bundle.org_id,
        required_cutoff_utc_ms,
        Some(history),
        verifying_key,
    )
    .await
}
