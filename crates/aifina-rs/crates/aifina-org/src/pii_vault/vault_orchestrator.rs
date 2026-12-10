//! Crash-safe, resumable PII destruction orchestrator using ONE durable `operation_id` per
//! destruction scope across fencing, external key revocation, PDF/A rendering, signing,
//! `FileCustodyPort` archival, and final guarded DB commit.
//!
//! Guarantees:
//! - Affected reads are fenced while `pending_destruction_op_id` is set.
//! - After any irreversible step (external keyring revocation or custody storage), retries resume
//!   from the recorded durable outcome without duplicating acts or journal events.
//! - Success is returned ONLY after durable custody evidence AND the final DB commit succeed.

use std::sync::Arc;

use aifina_core::{PrefixedUlid, canonicalize_jcs_string};
use aifina_ports::{
    DocumentRenderPort, ExternalRetentionKeyringPort, FileCustodyPort, SubjectKeySlotRef,
};
use ed25519_dalek::SigningKey;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::pii_vault::envelope_crypto::PiiEnvelopeCrypto;
use crate::pii_vault::replay_and_bundle::WormDestructionHistorySink;
use crate::pii_vault::retention::utc_date_from_epoch_secs;
use crate::pii_vault::rkn179_act_builder::{
    Rkn179ActInput, Rkn179BuiltEvidence, Rkn179EntityDetails, Rkn179Signer,
    Rkn179SignerEvidenceMode, build_and_custody_rkn179_evidence,
};
use crate::pii_vault::store_port::{
    DestructionAuditAttribution, PiiVaultAuthzContext, PiiVaultStore,
};
use crate::pii_vault::{
    CANONICAL_DESTRUCTION_METHOD, DestructionActRecord, DestructionReasonCode, DestructionSlot,
    ISPDN_IDENTIFIER, KeySlot, PiiVaultError, SubjectRecord, VaultKeyRecord,
};

/// Injectable crash boundaries for deterministic crash-and-retry verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashBoundary {
    /// Crash immediately after DB Phase 1 fencing (before keyring revocation).
    AfterFenceBeforeKeyring,
    /// Crash immediately after external keyring revocation (before PDF/A render/custody).
    AfterKeyringBeforeEvidence,
    /// Crash immediately after durable custody storage (before external WORM write / final DB commit).
    AfterEvidenceBeforeDbCommit,
    /// Crash immediately after write-ahead external WORM history append+fsync (before final DB commit).
    AfterWormBeforeDbCommit,
}

/// Stage of a durable destruction operation persisted in `pii_vault_subject.pending_op_state_json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DestructionOpStage {
    /// Subject locked & fenced; external revocation not yet recorded.
    Fenced,
    /// Irreversible external keyring revocation completed.
    KeyringRevoked,
    /// Typst PDF/A + signature + ISPDn journal extract durably archived in `FileCustodyPort`.
    EvidenceDurable,
}

/// Durable crash-recovery state stored under one `operation_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DestructionOpState {
    /// Durable operation ID (`cmd_...`).
    pub operation_id: String,
    /// Target destruction scope.
    pub target_slot: DestructionSlot,
    /// Current durable stage.
    pub stage: DestructionOpStage,
    /// Deterministic act number derived from `operation_id`.
    pub act_number: String,
    /// Deterministic `sys_audit_record.id` derived once for this `operation_id`.
    pub journal_audit_record_id: String,
    /// Deterministic `pii_vault_destruction_act.id`.
    pub act_id: String,
    /// Combined SHA-256 fingerprint of destroyed key(s).
    pub destroyed_key_sha256: String,
    /// Destruction timestamp (UTC epoch ms) captured when evidence is built so post-midnight
    /// retries commit the exact timestamp matching the signed PDF/A and `retain_act_until`.
    #[serde(default)]
    pub destroyed_at_ms: i64,
    /// UTC destruction calendar date (`YYYY-MM-DD`) paired with `destroyed_at_ms`.
    #[serde(default)]
    pub destroyed_date_utc: String,
    /// Built and custody-verified RKN-179 evidence once `EvidenceDurable` is reached.
    pub evidence: Option<Rkn179BuiltEvidence>,
}

/// Input parameters for a crash-safe destruction run.
#[derive(Debug, Clone)]
pub struct DestructionRequest {
    /// Verified authorization context.
    pub authz: PiiVaultAuthzContext,
    /// Target subject ID.
    pub subject_id: String,
    /// Scope (`OPT_OPERATIONAL_DEK` or `ALL_SUBJECT_KEYS`).
    pub target_slot: DestructionSlot,
    /// Statutory reason code.
    pub reason_code: DestructionReasonCode,
    /// Responsible signers for RKN-179 act.
    pub signers: Vec<Rkn179Signer>,
    /// Request correlation ID.
    pub correlation_id: String,
    /// Explicit audit attribution (`Human` interactive vs `Service` with verified officer mandate).
    pub audit_attribution: DestructionAuditAttribution,
    /// Optional fault-injection crash boundary (`None` in production).
    pub crash_at: Option<CrashBoundary>,
}

/// Outcome returned ONLY after durable evidence and final DB commit succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestructionOutcome {
    /// Final committed subject record.
    pub subject: SubjectRecord,
    /// Committed immutable WORM act record.
    pub act: DestructionActRecord,
    /// Built & verified RKN-179 custody evidence (present when built or resumed with evidence).
    pub evidence: Option<Rkn179BuiltEvidence>,
    /// `true` if this call replayed an already-committed destruction idempotently.
    pub idempotent_replay: bool,
}

/// Orchestrator driving the 5-phase durable destruction protocol (fence -> keyring revoke ->
/// custody evidence -> write-ahead external WORM append+fsync -> guarded DB commit).
pub struct PiiDestructionOrchestrator<S: PiiVaultStore> {
    store: Arc<S>,
    keyring: Arc<dyn ExternalRetentionKeyringPort>,
    renderer: Arc<dyn DocumentRenderPort>,
    custody: Arc<dyn FileCustodyPort>,
    signing_key: SigningKey,
    operator: Rkn179EntityDetails,
    processor: Option<Rkn179EntityDetails>,
    signer_mode: Rkn179SignerEvidenceMode,
    worm_sink: Option<Arc<dyn WormDestructionHistorySink>>,
}

impl<S: PiiVaultStore> PiiDestructionOrchestrator<S> {
    /// Constructs a new [`PiiDestructionOrchestrator`].
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        store: Arc<S>,
        keyring: Arc<dyn ExternalRetentionKeyringPort>,
        renderer: Arc<dyn DocumentRenderPort>,
        custody: Arc<dyn FileCustodyPort>,
        signing_key: SigningKey,
        operator: Rkn179EntityDetails,
        processor: Option<Rkn179EntityDetails>,
        signer_mode: Rkn179SignerEvidenceMode,
    ) -> Self {
        Self {
            store,
            keyring,
            renderer,
            custody,
            signing_key,
            operator,
            processor,
            signer_mode,
            worm_sink: None,
        }
    }

    /// Attaches a write-ahead external [`WormDestructionHistorySink`] invoked strictly BEFORE
    /// Phase 4 DB commit (`Blocker 6` anti-gap invariant).
    #[must_use]
    pub fn with_worm_sink(mut self, sink: Arc<dyn WormDestructionHistorySink>) -> Self {
        self.worm_sink = Some(sink);
        self
    }

    /// Executes or resumes a durable destruction operation for `(org_id, subject_id, target_slot)`.
    pub async fn execute(
        &self,
        req: DestructionRequest,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        let org_s = req.authz.org_id.as_str();
        let now_ms = req.authz.now_epoch_secs.saturating_mul(1000);
        let today_utc = utc_date_from_epoch_secs(req.authz.now_epoch_secs);

        // If already committed for this scope, return the single committed act idempotently!
        if let Some(existing_act) = self
            .store
            .load_destruction_act(org_s, &req.subject_id, req.target_slot)
            .await?
        {
            let (subj, _, _, _) = self
                .store
                .load_subject_state(org_s, &req.subject_id)
                .await?;
            return Ok(DestructionOutcome {
                subject: subj,
                act: existing_act,
                evidence: None,
                idempotent_replay: true,
            });
        }

        // Pre-generate candidate durable IDs (used only if no pending op already exists).
        let cand_op_id = PrefixedUlid::generate("cmd")
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?
            .to_string();
        let cand_act_id = PrefixedUlid::generate("pii")
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?
            .to_string();
        let cand_journal_id = PrefixedUlid::generate("aud")
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?
            .to_string();

        let init_state = DestructionOpState {
            operation_id: cand_op_id.clone(),
            target_slot: req.target_slot,
            stage: DestructionOpStage::Fenced,
            act_number: format!("ACT-RKN179-{cand_op_id}"),
            journal_audit_record_id: cand_journal_id,
            act_id: cand_act_id,
            destroyed_key_sha256: String::new(),
            destroyed_at_ms: now_ms,
            destroyed_date_utc: today_utc.clone(),
            evidence: None,
        };
        let init_json = canonicalize_jcs_string(&init_state)
            .map_err(|e| PiiVaultError::Storage(format!("op state JCS error: {e}")))?;

        // Phase 1: Acquire subject lock (`FOR UPDATE` / `BEGIN IMMEDIATE`), check retention
        // eligibility, SOD-10 (BEFORE mutating!), pending-scope match, and persist durable fence.
        let (fenced_subj, keys, _holds) = self
            .store
            .fence_destruction_operation(
                org_s,
                &req.subject_id,
                req.target_slot,
                &req.audit_attribution.initiator_user_id,
                &cand_op_id,
                &init_json,
                &today_utc,
            )
            .await?;

        if fenced_subj.pending_destruction_slot != Some(req.target_slot) {
            return Err(PiiVaultError::EvidenceVerification(format!(
                "pending destruction scope {:?} does not match requested scope {:?}",
                fenced_subj.pending_destruction_slot, req.target_slot
            )));
        }

        let mut op_state: DestructionOpState = fenced_subj
            .pending_op_state_json
            .as_deref()
            .and_then(|j| serde_json::from_str(j).ok())
            .unwrap_or(init_state);

        if op_state.target_slot != req.target_slot {
            return Err(PiiVaultError::EvidenceVerification(format!(
                "pending operation '{}' target_slot {:?} conflicts with requested scope {:?}",
                op_state.operation_id, op_state.target_slot, req.target_slot
            )));
        }

        if op_state.destroyed_key_sha256.is_empty() {
            op_state.destroyed_key_sha256 = compute_scope_key_digest(&keys, op_state.target_slot)?;
        }

        if req.crash_at == Some(CrashBoundary::AfterFenceBeforeKeyring) {
            return Err(PiiVaultError::Storage(
                "injected crash after Phase 1 fencing (before keyring revocation)".to_owned(),
            ));
        }

        // Phase 2: Irreversible external key revocation (idempotent across retries).
        if op_state.stage == DestructionOpStage::Fenced {
            revoke_subject_keys(self.keyring.as_ref(), &keys, op_state.target_slot)?;
            op_state.stage = DestructionOpStage::KeyringRevoked;
            let state_json = canonicalize_jcs_string(&op_state)
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            self.store
                .save_pending_op_state(org_s, &req.subject_id, &op_state.operation_id, &state_json)
                .await?;
        }

        if req.crash_at == Some(CrashBoundary::AfterKeyringBeforeEvidence) {
            return Err(PiiVaultError::Storage(
                "injected crash after Phase 2 keyring revocation (before RKN-179 evidence)"
                    .to_owned(),
            ));
        }

        // Phase 3: Render Typst 0.15.1 PDF/A-2u, sign, build ISPDn journal extract, custody & verify.
        if op_state.stage == DestructionOpStage::KeyringRevoked || op_state.evidence.is_none() {
            op_state.destroyed_at_ms = now_ms;
            op_state.destroyed_date_utc = today_utc.clone();
            let destroyed_at_iso = Timestamp::from_second(req.authz.now_epoch_secs)
                .unwrap_or(Timestamp::UNIX_EPOCH)
                .to_string();
            let act_input = Rkn179ActInput {
                org_id: req.authz.org_id.clone(),
                operation_id: op_state.operation_id.clone(),
                act_number: op_state.act_number.clone(),
                subject_id: req.subject_id.clone(),
                destroyed_slot: op_state.target_slot,
                destroyed_key_sha256: op_state.destroyed_key_sha256.clone(),
                reason_code: req.reason_code,
                destroyed_date_utc: op_state.destroyed_date_utc.clone(),
                destroyed_at_utc_iso: destroyed_at_iso,
                journal_audit_record_id: op_state.journal_audit_record_id.clone(),
                operator: self.operator.clone(),
                processor: self.processor.clone(),
                signers: req.signers.clone(),
                signer_mode: self.signer_mode,
            };
            let built = build_and_custody_rkn179_evidence(
                &act_input,
                self.renderer.as_ref(),
                self.custody.as_ref(),
                &self.signing_key,
            )
            .await?;
            op_state.evidence = Some(built);
            op_state.stage = DestructionOpStage::EvidenceDurable;
            let state_json = canonicalize_jcs_string(&op_state)
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
            self.store
                .save_pending_op_state(org_s, &req.subject_id, &op_state.operation_id, &state_json)
                .await?;
        }

        if req.crash_at == Some(CrashBoundary::AfterEvidenceBeforeDbCommit) {
            return Err(PiiVaultError::Storage(
                "injected crash after Phase 3 durable custody (before final DB commit)".to_owned(),
            ));
        }

        let evidence = op_state.evidence.clone().ok_or_else(|| {
            PiiVaultError::EvidenceVerification("missing durable RKN-179 evidence".to_owned())
        })?;
        let commit_ts_ms = if op_state.destroyed_at_ms > 0 {
            op_state.destroyed_at_ms
        } else {
            now_ms
        };

        // Phase 3.5 (Blocker 6 write-ahead invariant): Durably append & fsync the destruction act
        // to the external signed WORM history STRICTLY BEFORE committing Phase 4 DB state!
        // A crash between Phase 3.5 and Phase 4 leaves the act in external WORM history (replayed
        // idempotently on retry or boot); a crash before Phase 3.5 leaves the DB uncommitted and
        // fenced — so NO committed DB destruction can EVER be missing from external WORM history!
        let act = DestructionActRecord {
            id: op_state.act_id.clone(),
            org_id: org_s.to_owned(),
            operation_id: op_state.operation_id.clone(),
            act_number: op_state.act_number.clone(),
            subject_id: req.subject_id.clone(),
            destroyed_slot: op_state.target_slot,
            destroyed_key_sha256: op_state.destroyed_key_sha256.clone(),
            destruction_reason_code: req.reason_code,
            ispdn_identifier: ISPDN_IDENTIFIER.to_owned(),
            destruction_method: CANONICAL_DESTRUCTION_METHOD.to_owned(),
            executed_by_actor_id: req.audit_attribution.actor_id.clone(),
            ukep_signature_id: Some(evidence.signature_blob_ref.0.clone()),
            vaulter_pdfa_node_ref: Some(evidence.pdfa_blob_ref.0.clone()),
            journal_extract_node_ref: Some(evidence.journal_extract_blob_ref.0.clone()),
            pdfa_sha256_hex: Some(evidence.pdfa_sha256_hex.clone()),
            signature_sha256_hex: Some(evidence.signature_sha256_hex.clone()),
            journal_audit_record_id: op_state.journal_audit_record_id.clone(),
            retain_act_until: evidence.retain_act_until.clone(),
            created_at: commit_ts_ms,
        };

        if let Some(ref sink) = self.worm_sink {
            sink.append_and_fsync_act(&act, &evidence.journal_extract_jcs, commit_ts_ms)?;
        }

        if req.crash_at == Some(CrashBoundary::AfterWormBeforeDbCommit) {
            return Err(PiiVaultError::Storage(
                "injected crash after Phase 3.5 external WORM fsync (before final DB commit)"
                    .to_owned(),
            ));
        }

        // Phase 4: Final guarded DB commit (null DEKs/ciphertexts/nonces, delete scoped blind indexes,
        // insert WORM sys_audit_record + pii_vault_destruction_act, update vault_status).
        let committed_subject = self
            .store
            .commit_destruction_guarded(
                &act,
                commit_ts_ms,
                &evidence.journal_extract_jcs,
                &req.correlation_id,
                &req.audit_attribution,
            )
            .await?;

        Ok(DestructionOutcome {
            subject: committed_subject,
            act,
            evidence: Some(evidence),
            idempotent_replay: false,
        })
    }
}

/// Idempotently revokes the external keyring slots covered by a destruction request or signed act.
pub fn revoke_subject_keys(
    keyring: &dyn ExternalRetentionKeyringPort,
    keys: &[VaultKeyRecord],
    scope: DestructionSlot,
) -> Result<(), PiiVaultError> {
    for key in target_keys(keys, scope) {
        keyring.revoke_subject_slot(&SubjectKeySlotRef::new(
            &key.org_id,
            &key.retention_bucket_id,
            &key.subject_id,
            key.key_slot.as_sql(),
        ))?;
    }
    Ok(())
}

fn target_keys(
    keys: &[VaultKeyRecord],
    slot: DestructionSlot,
) -> impl Iterator<Item = &VaultKeyRecord> {
    keys.iter().filter(move |key| match slot {
        DestructionSlot::OptOperationalDek => key.key_slot == KeySlot::OptOperationalDek,
        DestructionSlot::AllSubjectKeys => true,
    })
}

fn compute_scope_key_digest(
    keys: &[VaultKeyRecord],
    slot: DestructionSlot,
) -> Result<String, PiiVaultError> {
    let targeted: Vec<_> = target_keys(keys, slot).collect();
    if targeted.is_empty() {
        return Err(PiiVaultError::Storage(
            "subject has no DEK rows for destruction scope".to_owned(),
        ));
    }
    if targeted.len() == 1 {
        return Ok(targeted[0].dek_sha256_hex.clone());
    }
    let digests: Vec<&str> = targeted.iter().map(|k| k.dek_sha256_hex.as_str()).collect();
    Ok(PiiEnvelopeCrypto::combine_destroyed_key_digests(&digests))
}
