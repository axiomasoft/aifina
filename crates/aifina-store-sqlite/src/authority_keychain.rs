//! Desktop OS Keychain (`aifina.lineage.<lineage_id>`) binding and
//! `ClaimDisasterRecoveryWriterCommand` integration for [`LocalAuthorityAnchor`],
//! enforcing mandatory receipt reconciliation + Ed25519-signed reconciliation clearance (`ADR-015`).

mod writer_recovery;
pub use writer_recovery::claim_disaster_recovery_writer_sqlite;

use std::collections::BTreeMap;
use std::path::PathBuf;

use aifina_core::{canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_ports::{HumanActorProof, OsSecretStorePort};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

use crate::local_authority_anchor::{
    AuthorityAnchorError, AuthoritySealPayload, InstanceWriteMode, LocalAuthorityAnchor,
    LocalDbAuthorityState, SignedAuthoritySeal,
};

/// Canonical OS keychain entry key for Desktop `LocalAuthorityAnchor` (`P2.3 §2`).
#[must_use]
pub fn lineage_keychain_key(lineage_id: &str) -> String {
    format!("aifina.lineage.{lineage_id}")
}

/// Deterministic external effect idempotency key derived strictly from immutable `origin_lineage_id`:
/// `sha256(origin_lineage_id + ":" + org_id + ":" + cmd_id)`.
#[must_use]
pub fn desktop_external_effect_idempotency_key(
    origin_lineage_id: &str,
    org_id: &str,
    cmd_id: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(origin_lineage_id.as_bytes());
    h.update(b":");
    h.update(org_id.as_bytes());
    h.update(b":");
    h.update(cmd_id.as_bytes());
    hex::encode(h.finalize())
}

/// Computes the 32-byte deterministic BLAKE3 binding tag stored in OS Keychain for `payload`.
pub fn compute_lineage_binding_tag(
    payload: &AuthoritySealPayload,
) -> Result<[u8; 32], AuthorityAnchorError> {
    let jcs = canonicalize_jcs_bytes(payload)
        .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"aifina:desktop-lineage-v1:");
    hasher.update(&jcs);
    Ok(*hasher.finalize().as_bytes())
}

/// Signed owner reconciliation clearance required before Desktop DR activation (`CLEAN`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqliteSignedReconciliationClearance {
    /// Organization ID.
    pub org_id: String,
    /// New active writer lineage UUIDv4 being promoted.
    pub promoted_lineage_id: String,
    /// Reconciled external effect high-water sequence covered by the owner's signature.
    pub reconciled_effect_seq: u64,
    /// Human actor ID issuing the clearance (`usr_...`).
    pub cleared_by_actor_id: String,
    /// Clearance issuance timestamp (UTC ms).
    pub issued_at_ms: i64,
    /// Ed25519 signature hex (128 lowercase hex chars) over canonical RFC 8785 JCS.
    pub signature_ed25519_hex: String,
}

impl SqliteSignedReconciliationClearance {
    /// Canonical unsigned payload JCS string signed by the owner recovery key.
    pub fn canonical_unsigned_jcs(&self) -> Result<String, AuthorityAnchorError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Unsigned<'a> {
            org_id: &'a str,
            promoted_lineage_id: &'a str,
            reconciled_effect_seq: String,
            cleared_by_actor_id: &'a str,
            issued_at_ms: String,
        }
        canonicalize_jcs_string(&Unsigned {
            org_id: &self.org_id,
            promoted_lineage_id: &self.promoted_lineage_id,
            reconciled_effect_seq: self.reconciled_effect_seq.to_string(),
            cleared_by_actor_id: &self.cleared_by_actor_id,
            issued_at_ms: self.issued_at_ms.to_string(),
        })
        .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))
    }

    /// Signs a Desktop reconciliation clearance with `owner_recovery_key`.
    pub fn sign(
        org_id: String,
        promoted_lineage_id: String,
        reconciled_effect_seq: u64,
        cleared_by_actor_id: String,
        issued_at_ms: i64,
        owner_recovery_key: &SigningKey,
    ) -> Result<Self, AuthorityAnchorError> {
        let mut draft = Self {
            org_id,
            promoted_lineage_id,
            reconciled_effect_seq,
            cleared_by_actor_id,
            issued_at_ms,
            signature_ed25519_hex: String::new(),
        };
        let jcs = draft.canonical_unsigned_jcs()?;
        let sig = owner_recovery_key.sign(jcs.as_bytes());
        draft.signature_ed25519_hex = hex::encode(sig.to_bytes());
        Ok(draft)
    }

    /// Verifies the Ed25519 owner signature strictly over canonical RFC 8785 JCS.
    pub fn verify(&self, owner_pubkey: &VerifyingKey) -> Result<String, AuthorityAnchorError> {
        let jcs = self.canonical_unsigned_jcs()?;
        let sig_bytes = hex::decode(&self.signature_ed25519_hex)
            .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
        let sig = Signature::from_bytes(&sig_arr);
        owner_pubkey
            .verify_strict(jcs.as_bytes(), &sig)
            .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
        Ok(jcs)
    }
}

/// Result of SQLite `ClaimDisasterRecoveryWriterCommand` promotion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteDrPromotionResult {
    /// Preserved immutable origin lineage UUIDv4.
    pub origin_lineage_id: String,
    /// Rotated active writer lineage UUIDv4.
    pub new_active_lineage_id: String,
    /// Promoted monotonic writer epoch.
    pub promoted_writer_epoch: u64,
    /// Reconciled external effect high-water sequence.
    pub promoted_effect_seq: u64,
    /// Count of previously `QUEUED`/`DISPATCHING` intents reconciled to `SENT_EXTERNAL_RECONCILED`.
    pub reconciled_count: usize,
    /// Count of unresolved `DISPATCHING` intents quarantined as `QUARANTINED_AMBIGUOUS`.
    pub quarantined_count: usize,
    /// Next allocatable statutory document numbers per series.
    pub next_doc_numbers: BTreeMap<String, u64>,
}

impl LocalAuthorityAnchor {
    /// Initializes a new external `seal.jcs` AND binds `aifina.lineage.<lineage_id>` in `os_vault`.
    pub fn initialize_new_with_keychain(
        seal_path: PathBuf,
        db_dir: &std::path::Path,
        payload: AuthoritySealPayload,
        signing_key: &SigningKey,
        os_vault: &dyn OsSecretStorePort,
    ) -> Result<Self, AuthorityAnchorError> {
        let tag = compute_lineage_binding_tag(&payload)?;
        let key_id = lineage_keychain_key(&payload.active_lineage_id);
        let anchor = Self::initialize_new(seal_path, db_dir, payload, signing_key)?;
        os_vault
            .put_kek(&key_id, &Zeroizing::new(tag))
            .map_err(|e| AuthorityAnchorError::Io(format!("OS keychain put failed: {e}")))?;
        Ok(anchor)
    }

    /// Loads `seal.jcs`, verifies its Ed25519 signature, compares with `local_state`, AND verifies
    /// the OS Keychain entry `aifina.lineage.<lineage_id>`. Missing or contradictory keychain state
    /// transitions strictly to [`InstanceWriteMode::ClonedInstanceReadOnly`].
    pub fn load_and_verify_with_keychain(
        seal_path: PathBuf,
        db_dir: &std::path::Path,
        verifying_key: VerifyingKey,
        local_state: &LocalDbAuthorityState,
        os_vault: &dyn OsSecretStorePort,
    ) -> Result<Self, AuthorityAnchorError> {
        let mut anchor = Self::load_and_verify(seal_path, db_dir, verifying_key, local_state)?;
        let expected_tag = compute_lineage_binding_tag(&anchor.seal().payload())?;
        let key_id = lineage_keychain_key(&local_state.lineage_id);
        match os_vault.get_kek(&key_id) {
            Ok(actual_tag) if actual_tag.as_slice() == expected_tag.as_slice() => Ok(anchor),
            Ok(_) => {
                anchor.fence_after_commit_failure(format!(
                    "contradictory OS keychain binding for `{key_id}`"
                ));
                Ok(anchor)
            }
            Err(e) => {
                anchor.fence_after_commit_failure(format!(
                    "missing OS keychain binding for `{key_id}` (cloned host): {e}"
                ));
                Ok(anchor)
            }
        }
    }

    /// Advances high-water marks in BOTH `seal.jcs` and OS Keychain (`aifina.lineage.<lineage_id>`).
    pub fn record_commit_high_water_with_keychain(
        &mut self,
        new_effect_seq: u64,
        doc_numbers: &BTreeMap<String, u64>,
        signing_key: &SigningKey,
        os_vault: &dyn OsSecretStorePort,
    ) -> Result<(), AuthorityAnchorError> {
        self.record_commit_high_water(new_effect_seq, doc_numbers, signing_key)?;
        let tag = compute_lineage_binding_tag(&self.seal().payload())?;
        let key_id = lineage_keychain_key(&self.seal().active_lineage_id);
        os_vault
            .put_kek(&key_id, &Zeroizing::new(tag))
            .map_err(|e| AuthorityAnchorError::Io(format!("OS keychain update failed: {e}")))?;
        Ok(())
    }
}
