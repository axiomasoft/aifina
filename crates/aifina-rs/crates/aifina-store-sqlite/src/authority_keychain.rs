//! Desktop OS Keychain (`aifina.lineage.<lineage_id>`) binding and
//! `ClaimDisasterRecoveryWriterCommand` integration for [`LocalAuthorityAnchor`],
//! enforcing mandatory receipt reconciliation + Ed25519-signed reconciliation clearance (`ADR-015`).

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

/// Executes `ClaimDisasterRecoveryWriterCommand` against a standalone SQLite database +
/// [`LocalAuthorityAnchor`] + OS Keychain:
/// 1. Validates fresh `HumanActorProof` and owner recovery Ed25519 signature (covering `reconciled_effect_seq`).
/// 2. Persists `FENCED_RECONCILIATION_MODE` (`fenced_read_only = 1`).
/// 3. Reconciles every pending `QUEUED`/`DISPATCHING` intent in `sys_external_effect_intent` via
///    `query_external_receipt(idempotency_key)` -> `SENT_EXTERNAL_RECONCILED` or `QUARANTINED_AMBIGUOUS`.
/// 4. Requires a valid owner-signed [`SqliteSignedReconciliationClearance`] covering at least the
///    observed reconciled high-water sequence before promoting the anchor and clearing the fence to `CLEAN`.
#[allow(clippy::too_many_arguments)]
pub fn claim_disaster_recovery_writer_sqlite<F>(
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
    signed_clearance: Option<&SqliteSignedReconciliationClearance>,
    query_external_receipt: F,
    seal_signing_key: &SigningKey,
    now_utc_ms: i64,
) -> Result<SqliteDrPromotionResult, AuthorityAnchorError>
where
    F: Fn(&str) -> Result<Option<String>, String>,
{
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

    // 1. Owner recovery signature MUST cover orgId, originLineageId, proposedActiveLineageId,
    //    reconciledEffectSeq (decimal string), and recoveryNonce.
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct RecoverySignPayload<'a> {
        org_id: &'a str,
        origin_lineage_id: &'a str,
        proposed_active_lineage_id: &'a str,
        reconciled_effect_seq: String,
        recovery_nonce: &'a str,
    }
    let jcs = canonicalize_jcs_bytes(&RecoverySignPayload {
        org_id,
        origin_lineage_id: &origin_lineage_id,
        proposed_active_lineage_id: &new_active_lineage_id,
        reconciled_effect_seq: reconciled_effect_seq.to_string(),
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

    // 2. Enter FENCED_RECONCILIATION_MODE in BOTH anchor and SQLite BEFORE touching receipts.
    if anchor.mode() == InstanceWriteMode::ClonedInstanceReadOnly {
        anchor.enter_fenced_reconciliation()?;
    }
    conn.execute(
        "UPDATE sys_runtime_lineage
         SET fenced_read_only = 1,
             reconciliation_status = 'FENCED_RECONCILIATION_MODE',
             updated_at = ?2
         WHERE org_id = ?1",
        params![org_id, now_utc_ms],
    )
    .map_err(|e| AuthorityAnchorError::Io(format!("fencing sys_runtime_lineage failed: {e}")))?;

    // 3. Reconcile all pending QUEUED/DISPATCHING intents via external receipt lookup (0 resends!).
    let pending: Vec<(String, u64, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT cmd_id, effect_seq, state
                 FROM sys_external_effect_intent
                 WHERE org_id = ?1 AND state IN ('QUEUED', 'DISPATCHING')
                 ORDER BY effect_seq ASC",
            )
            .map_err(|e| AuthorityAnchorError::Io(format!("prepare pending intents: {e}")))?;
        let rows = stmt
            .query_map(params![org_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| AuthorityAnchorError::Io(format!("query pending intents: {e}")))?;
        let mut acc = Vec::new();
        for item in rows {
            acc.push(item.map_err(|e| AuthorityAnchorError::Io(e.to_string()))?);
        }
        acc
    };

    let mut max_reconciled_seq = cur_effect_seq.max(anchor.seal().high_water_effect_seq);
    let mut reconciled_count = 0usize;
    let mut quarantined_count = 0usize;

    for (cmd_id, effect_seq, prev_state) in pending {
        let idemp_key =
            desktop_external_effect_idempotency_key(&origin_lineage_id, org_id, &cmd_id);
        let (new_state, receipt_ref) = match query_external_receipt(&idemp_key) {
            Ok(Some(receipt)) => {
                reconciled_count += 1;
                max_reconciled_seq = max_reconciled_seq.max(effect_seq);
                ("SENT_EXTERNAL_RECONCILED", Some(receipt))
            }
            Ok(None) | Err(_) => {
                if prev_state == "DISPATCHING" {
                    quarantined_count += 1;
                    ("QUARANTINED_AMBIGUOUS", None)
                } else {
                    ("QUEUED", None)
                }
            }
        };

        if new_state != prev_state {
            conn.execute(
                "UPDATE sys_external_effect_intent
                 SET state = ?3,
                     external_receipt_ref = COALESCE(?4, external_receipt_ref),
                     updated_at_ms = ?5
                 WHERE org_id = ?1 AND cmd_id = ?2",
                params![
                    org_id,
                    &cmd_id,
                    new_state,
                    receipt_ref.as_deref(),
                    now_utc_ms
                ],
            )
            .map_err(|e| {
                AuthorityAnchorError::Io(format!("reconcile intent update failed: {e}"))
            })?;
        }
    }

    // 4. Require valid owner-signed SqliteSignedReconciliationClearance covering the reconciled sequence!
    let clearance = signed_clearance.ok_or_else(|| {
        AuthorityAnchorError::InvalidTransition(
            "signed reconciliation clearance required before activating Desktop DR writer"
                .to_owned(),
        )
    })?;
    if clearance.org_id != org_id
        || clearance.promoted_lineage_id != new_active_lineage_id
        || clearance.cleared_by_actor_id != human_proof.actor_user_id.as_str()
    {
        return Err(AuthorityAnchorError::InvalidTransition(
            "signed reconciliation clearance target/actor mismatch".to_owned(),
        ));
    }
    if clearance.reconciled_effect_seq < max_reconciled_seq
        || clearance.reconciled_effect_seq < reconciled_effect_seq
    {
        return Err(AuthorityAnchorError::InvalidTransition(format!(
            "clearance reconciled_effect_seq {} < required high-water {}",
            clearance.reconciled_effect_seq,
            max_reconciled_seq.max(reconciled_effect_seq)
        )));
    }
    let clearance_jcs = clearance.verify(owner_recovery_pubkey)?;

    let effective_seq = max_reconciled_seq
        .max(reconciled_effect_seq)
        .max(clearance.reconciled_effect_seq);

    let mut local_state = LocalDbAuthorityState {
        lineage_id: cur_lineage,
        writer_epoch: cur_epoch,
        effect_seq: effective_seq,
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
             last_clearance_jcs = ?5,
             last_clearance_sig_hex = ?6,
             updated_at = ?7
         WHERE org_id = ?1",
        params![
            org_id,
            new_active_lineage_id,
            i64::try_from(local_state.writer_epoch).unwrap_or(i64::MAX),
            i64::try_from(local_state.effect_seq).unwrap_or(i64::MAX),
            clearance_jcs,
            clearance.signature_ed25519_hex.to_ascii_lowercase(),
            now_utc_ms
        ],
    )
    .map_err(|e| AuthorityAnchorError::Io(format!("sys_runtime_lineage update failed: {e}")))?;

    Ok(SqliteDrPromotionResult {
        origin_lineage_id,
        new_active_lineage_id,
        promoted_writer_epoch: local_state.writer_epoch,
        promoted_effect_seq: local_state.effect_seq,
        reconciled_count,
        quarantined_count,
        next_doc_numbers,
    })
}
