//! Desktop OS Keychain (`aifina.lineage.<lineage_id>`) binding and
//! `ClaimDisasterRecoveryWriterCommand` integration for [`LocalAuthorityAnchor`].

use std::collections::BTreeMap;
use std::path::PathBuf;

use aifina_core::canonicalize_jcs_bytes;
use aifina_ports::{HumanActorProof, OsSecretStorePort};
use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use rusqlite::{Connection, params};
use serde::Serialize;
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

/// Executes `ClaimDisasterRecoveryWriterCommand` against a standalone SQLite database +
/// [`LocalAuthorityAnchor`] + OS Keychain, preserving `origin_lineage_id`, rotating
/// `lineage_id` & `writer_epoch`, and advancing `sys_runtime_lineage` to `CLEAN`.
#[allow(clippy::too_many_arguments)]
pub fn claim_disaster_recovery_writer_sqlite(
    conn: &Connection,
    anchor: &mut LocalAuthorityAnchor,
    os_vault: &dyn OsSecretStorePort,
    org_id: &str,
    new_active_lineage_id: String,
    max_external_number_seen: &BTreeMap<String, u64>,
    reconciled_effect_seq: u64,
    human_proof: &HumanActorProof,
    recovery_nonce: &str,
    owner_recovery_signature_hex: &str,
    owner_recovery_pubkey: &VerifyingKey,
    seal_signing_key: &SigningKey,
    now_utc_ms: i64,
) -> Result<SqliteDrPromotionResult, AuthorityAnchorError> {
    if !human_proof.is_valid_at(now_utc_ms / 1000) {
        return Err(AuthorityAnchorError::InvalidTransition(
            "expired or invalid HumanActorProof for SQLite DR claim".to_owned(),
        ));
    }

    let (origin_lineage_id, cur_lineage, cur_epoch, cur_effect_seq): (String, String, u64, u64) =
        conn.query_row(
            "SELECT origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq
             FROM sys_runtime_lineage WHERE org_id = ?1",
            params![org_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    u64::try_from(r.get::<_, i64>(2)?).unwrap_or(1),
                    u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                ))
            },
        )
        .map_err(|e| AuthorityAnchorError::Io(format!("sys_runtime_lineage load failed: {e}")))?;

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct RecoverySignPayload<'a> {
        org_id: &'a str,
        origin_lineage_id: &'a str,
        proposed_active_lineage_id: &'a str,
        recovery_nonce: &'a str,
    }
    let jcs = canonicalize_jcs_bytes(&RecoverySignPayload {
        org_id,
        origin_lineage_id: &origin_lineage_id,
        proposed_active_lineage_id: &new_active_lineage_id,
        recovery_nonce,
    })
    .map_err(|e| AuthorityAnchorError::Serialization(e.to_string()))?;
    let sig_bytes = hex::decode(owner_recovery_signature_hex)
        .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| AuthorityAnchorError::InvalidSignature)?;
    let sig = Signature::from_bytes(&sig_arr);
    owner_recovery_pubkey
        .verify_strict(&jcs, &sig)
        .map_err(|_| AuthorityAnchorError::InvalidSignature)?;

    if anchor.mode() == InstanceWriteMode::ClonedInstanceReadOnly {
        anchor.enter_fenced_reconciliation()?;
    }

    let mut local_state = LocalDbAuthorityState {
        lineage_id: cur_lineage,
        writer_epoch: cur_epoch,
        effect_seq: cur_effect_seq.max(reconciled_effect_seq),
        doc_numbers: BTreeMap::new(),
    };

    let next_doc_numbers = anchor.reconcile_doc_sequences_and_promote(
        &mut local_state,
        new_active_lineage_id.clone(),
        max_external_number_seen,
        seal_signing_key,
    )?;

    let promoted_seal: &SignedAuthoritySeal = anchor.seal();
    let tag = compute_lineage_binding_tag(&promoted_seal.payload())?;
    os_vault
        .put_kek(
            &lineage_keychain_key(&new_active_lineage_id),
            &Zeroizing::new(tag),
        )
        .map_err(|e| AuthorityAnchorError::Io(format!("OS keychain rotate failed: {e}")))?;

    conn.execute(
        "UPDATE sys_runtime_lineage
         SET lineage_id = ?2,
             db_writer_epoch = ?3,
             last_external_effect_seq = ?4,
             fenced_read_only = 0,
             reconciliation_status = 'CLEAN',
             updated_at = ?5
         WHERE org_id = ?1",
        params![
            org_id,
            new_active_lineage_id,
            i64::try_from(local_state.writer_epoch).unwrap_or(i64::MAX),
            i64::try_from(local_state.effect_seq).unwrap_or(i64::MAX),
            now_utc_ms
        ],
    )
    .map_err(|e| AuthorityAnchorError::Io(format!("sys_runtime_lineage update failed: {e}")))?;

    Ok(SqliteDrPromotionResult {
        origin_lineage_id,
        new_active_lineage_id,
        promoted_writer_epoch: local_state.writer_epoch,
        promoted_effect_seq: local_state.effect_seq,
        next_doc_numbers,
    })
}
