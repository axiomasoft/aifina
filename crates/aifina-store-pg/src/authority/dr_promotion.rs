//! Disaster Recovery writer failover (`ClaimDisasterRecoveryWriterCommand`),
//! external receipt reconciliation, and `SignedReconciliationClearance` (`ADR-015`).

use aifina_core::{TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_ports::HumanActorProof;
use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

use crate::authority::effect_dispatch::ExternalEffectGatewayPort;
use crate::authority::runtime_authority_guard::{ExternalAuthorityAnchor, RuntimeAuthorityGuard};
use crate::authority::runtime_lineage::external_effect_idempotency_key;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

/// Signed owner clearance confirming external reconciliation before activating DR writer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedReconciliationClearance {
    /// Organization ID.
    pub org_id: String,
    /// New active lineage UUIDv4 being promoted.
    pub promoted_lineage_id: String,
    /// Reconciled external effect sequence high-water mark.
    pub reconciled_effect_seq: i64,
    /// Human actor ID issuing the clearance (`usr_...`).
    pub cleared_by_actor_id: String,
    /// Clearance issuance timestamp (UTC ms).
    pub issued_at_ms: i64,
    /// Ed25519 signature hex over RFC 8785 JCS of the clearance fields above.
    pub signature_ed25519_hex: String,
}

impl SignedReconciliationClearance {
    /// Signs this clearance payload with `owner_recovery_key`.
    pub fn sign(
        org_id: String,
        promoted_lineage_id: String,
        reconciled_effect_seq: i64,
        cleared_by_actor_id: String,
        issued_at_ms: i64,
        owner_recovery_key: &SigningKey,
    ) -> Result<Self, String> {
        use ed25519_dalek::Signer as _;
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Unsigned<'a> {
            org_id: &'a str,
            promoted_lineage_id: &'a str,
            reconciled_effect_seq: String,
            cleared_by_actor_id: &'a str,
            issued_at_ms: String,
        }
        let u = Unsigned {
            org_id: &org_id,
            promoted_lineage_id: &promoted_lineage_id,
            reconciled_effect_seq: reconciled_effect_seq.to_string(),
            cleared_by_actor_id: &cleared_by_actor_id,
            issued_at_ms: issued_at_ms.to_string(),
        };
        let jcs = canonicalize_jcs_bytes(&u).map_err(|e| e.to_string())?;
        let sig = owner_recovery_key.sign(&jcs);
        Ok(Self {
            org_id,
            promoted_lineage_id,
            reconciled_effect_seq,
            cleared_by_actor_id,
            issued_at_ms,
            signature_ed25519_hex: hex::encode(sig.to_bytes()),
        })
    }

    /// Returns the canonical unsigned RFC 8785 JCS string covered by `signature_ed25519_hex`.
    pub fn canonical_unsigned_jcs(&self) -> Result<String, String> {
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
        .map_err(|e| e.to_string())
    }

    /// Verifies the owner recovery signature over RFC 8785 JCS and returns the verified JCS string.
    pub fn verify(&self, owner_pubkey: &VerifyingKey) -> Result<String, String> {
        let jcs = self.canonical_unsigned_jcs()?;
        let sig_bytes = hex::decode(&self.signature_ed25519_hex)
            .map_err(|_| "invalid clearance signature hex".to_owned())?;
        let sig_arr: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| "clearance signature must be 64 bytes".to_owned())?;
        let sig = Signature::from_bytes(&sig_arr);
        owner_pubkey
            .verify_strict(jcs.as_bytes(), &sig)
            .map_err(|_| "clearance Ed25519 verification failed".to_owned())?;
        Ok(jcs)
    }
}

/// Command admitting emergency DR failover (`CLONED_INSTANCE_READ_ONLY -> FENCED_RECONCILIATION_MODE -> ACTIVE_WRITER`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimDisasterRecoveryWriterCommand {
    /// Organization ID.
    pub org_id: String,
    /// Newly generated active writer lineage UUIDv4 (preserving immutable `origin_lineage_id`).
    pub proposed_active_lineage_id: String,
    /// Interactive human actor proof (`ai_forbidden = true`).
    pub human_proof: HumanActorProof,
    /// Nonce bound into the owner recovery signature.
    pub recovery_nonce: String,
    /// Ed25519 signature hex over `{ orgId, originLineageId, proposedActiveLineageId, recoveryNonce }`.
    pub owner_recovery_signature_hex: String,
    /// Signed reconciliation clearance required before activating `ACTIVE_WRITER`.
    pub signed_clearance: Option<SignedReconciliationClearance>,
}

/// Outcome of [`execute_claim_dr_writer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrPromotionReport {
    /// Preserved immutable origin lineage ID.
    pub origin_lineage_id: String,
    /// Rotated active lineage ID.
    pub active_lineage_id: String,
    /// Promoted monotonic writer epoch.
    pub promoted_writer_epoch: i64,
    /// Count of previously `QUEUED`/`DISPATCHING` intents reconciled to `SENT_EXTERNAL_RECONCILED`.
    pub reconciled_count: usize,
    /// Count of unresolved items kept in `QUARANTINED_AMBIGUOUS`.
    pub quarantined_count: usize,
}

/// Executes `ClaimDisasterRecoveryWriterCommand` fail-closed.
#[allow(clippy::too_many_arguments)]
pub async fn execute_claim_dr_writer(
    db_pool: &PgPool,
    authority_pool: &PgPool,
    ctx: &TenantCtx,
    placement_epoch: i64,
    anchor: &dyn ExternalAuthorityAnchor,
    gateway: &dyn ExternalEffectGatewayPort,
    owner_recovery_pubkey: &VerifyingKey,
    cmd: &ClaimDisasterRecoveryWriterCommand,
    now_utc_ms: i64,
) -> Result<DrPromotionReport, PgStoreError> {
    if cmd.org_id != ctx.org_id.as_str() {
        return Err(PgStoreError::AuthorityFenced(
            "ClaimDisasterRecoveryWriterCommand org mismatch".to_owned(),
        ));
    }
    let now_secs = now_utc_ms / 1000;
    if cmd.human_proof.actor_user_id != ctx.actor_id
        || cmd.human_proof.session_id != ctx.session_id
        || !cmd.human_proof.is_valid_at(now_secs)
    {
        return Err(PgStoreError::AuthorityFenced(
            "ClaimDisasterRecoveryWriterCommand requires valid session-bound HumanActorProof"
                .to_owned(),
        ));
    }

    let db_row = RuntimeAuthorityGuard::load_db_lineage(db_pool, ctx, placement_epoch)
        .await?
        .ok_or_else(|| {
            PgStoreError::AuthorityFenced("missing sys_runtime_lineage for DR".to_owned())
        })?;

    verify_owner_recovery_signature(
        &cmd.org_id,
        &db_row.origin_lineage_id,
        &cmd.proposed_active_lineage_id,
        &cmd.recovery_nonce,
        &cmd.owner_recovery_signature_hex,
        owner_recovery_pubkey,
    )
    .map_err(PgStoreError::AuthorityFenced)?;

    let prologue = TenantPrologueCtx::from_verified_tenant_ctx(ctx, placement_epoch, false)?;
    let mut admission = TenantTx::begin(db_pool, TenantTxPrologue::write(prologue.clone())).await?;
    crate::licensing::seat_lease_repo::verify_write_admission(&mut admission, ctx).await?;
    RuntimeAuthorityGuard::quarantine_lineage_state(
        db_pool,
        ctx,
        placement_epoch,
        "FENCED_RECONCILIATION_MODE",
        now_utc_ms,
    )
    .await?;

    let mut r_tx = TenantTx::begin(db_pool, TenantTxPrologue::read(prologue.clone())).await?;
    let pending_rows = sqlx::query(
        "SELECT cmd_id, effect_seq, state
         FROM public.sys_external_effect_intent
         WHERE org_id = $1 AND state IN ('QUEUED', 'DISPATCHING')
         ORDER BY effect_seq ASC",
    )
    .bind(&cmd.org_id)
    .fetch_all(r_tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, &cmd.org_id))?;
    r_tx.commit().await?;

    let mut max_reconciled_seq = db_row.last_external_effect_seq;
    let mut reconciled_count = 0usize;
    let mut quarantined_count = 0usize;

    for row in pending_rows {
        let cmd_id: String = row.get("cmd_id");
        let effect_seq: i64 = row.get("effect_seq");
        let prev_state: String = row.get("state");
        let idemp_key =
            external_effect_idempotency_key(&db_row.origin_lineage_id, &cmd.org_id, &cmd_id);

        let (new_state, receipt_ref) = match gateway.query_receipt(&idemp_key).await {
            Ok(Some(r)) => {
                reconciled_count += 1;
                max_reconciled_seq = max_reconciled_seq.max(effect_seq);
                ("SENT_EXTERNAL_RECONCILED", Some(r))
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
            let mut w_tx =
                TenantTx::begin(db_pool, TenantTxPrologue::write(prologue.clone())).await?;
            crate::licensing::seat_lease_repo::verify_write_admission(&mut w_tx, ctx).await?;
            sqlx::query(
                "UPDATE public.sys_external_effect_intent
                 SET state = $3,
                     external_receipt_ref = COALESCE($4, external_receipt_ref),
                     updated_at_ms = $5
                 WHERE org_id = $1 AND cmd_id = $2",
            )
            .bind(&cmd.org_id)
            .bind(&cmd_id)
            .bind(new_state)
            .bind(&receipt_ref)
            .bind(now_utc_ms)
            .execute(w_tx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, &cmd.org_id))?;
            w_tx.commit().await?;
        }
    }

    let clearance = cmd.signed_clearance.as_ref().ok_or_else(|| {
        PgStoreError::AuthorityFenced(
            "signed reconciliation clearance required before activating DR writer".to_owned(),
        )
    })?;
    if clearance.org_id != cmd.org_id
        || clearance.promoted_lineage_id != cmd.proposed_active_lineage_id
    {
        return Err(PgStoreError::AuthorityFenced(
            "signed reconciliation clearance does not match DR promotion target".to_owned(),
        ));
    }
    if clearance.reconciled_effect_seq < max_reconciled_seq {
        return Err(PgStoreError::AuthorityFenced(format!(
            "signed reconciliation clearance seq {} < reconciled external seq {max_reconciled_seq}",
            clearance.reconciled_effect_seq
        )));
    }
    let clearance_jcs = clearance
        .verify(owner_recovery_pubkey)
        .map_err(PgStoreError::AuthorityFenced)?;

    let (promoted_epoch, promoted_hw, origin) = anchor
        .promote_dr_writer(
            &cmd.org_id,
            db_row.db_writer_epoch,
            &cmd.proposed_active_lineage_id,
            max_reconciled_seq.max(clearance.reconciled_effect_seq),
            &now_utc_ms.to_string(),
        )
        .await?;

    RuntimeAuthorityGuard::promote_lineage_state_dr(
        authority_pool,
        ctx,
        placement_epoch,
        &cmd.proposed_active_lineage_id,
        promoted_epoch,
        promoted_hw,
        &clearance_jcs,
        &clearance.signature_ed25519_hex.to_ascii_lowercase(),
        now_utc_ms,
    )
    .await?;

    admission.commit().await?;
    Ok(DrPromotionReport {
        origin_lineage_id: origin,
        active_lineage_id: cmd.proposed_active_lineage_id.clone(),
        promoted_writer_epoch: promoted_epoch,
        reconciled_count,
        quarantined_count,
    })
}

fn verify_owner_recovery_signature(
    org_id: &str,
    origin_lineage_id: &str,
    proposed_active_lineage_id: &str,
    recovery_nonce: &str,
    signature_hex: &str,
    owner_pubkey: &VerifyingKey,
) -> Result<(), String> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct RecoveryClaimPayload<'a> {
        org_id: &'a str,
        origin_lineage_id: &'a str,
        proposed_active_lineage_id: &'a str,
        recovery_nonce: &'a str,
    }
    let payload = RecoveryClaimPayload {
        org_id,
        origin_lineage_id,
        proposed_active_lineage_id,
        recovery_nonce,
    };
    let jcs = canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
    let sig_bytes = hex::decode(signature_hex)
        .map_err(|_| "invalid owner recovery signature hex".to_owned())?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| "owner recovery Ed25519 signature must be 64 bytes".to_owned())?;
    let sig = Signature::from_bytes(&sig_arr);
    owner_pubkey
        .verify_strict(&jcs, &sig)
        .map_err(|_| "owner recovery Ed25519 verification failed".to_owned())
}
