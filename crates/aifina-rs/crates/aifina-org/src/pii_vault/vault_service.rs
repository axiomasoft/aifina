//! Domain `PiiVaultService`: subject creation, authorized audited decryption
//! (`pii.subject.read` / `pii.statutory_archive.read`), hold management, and
//! consent-withdrawal vs explicit full-shredding entrypoint (`ADR-013`).

use std::sync::Arc;

use aifina_core::{ActorKind, PrefixedUlid};
use aifina_ports::{
    DocumentRenderPort, ExternalRetentionKeyringPort, FileCustodyPort, SubjectKeySlotRef,
};
use ed25519_dalek::SigningKey;
use zeroize::Zeroizing;

use crate::pii_vault::blind_index::compute_blind_index_hmac;
use crate::pii_vault::envelope_crypto::{AadContextParts, PiiEnvelopeCrypto};
use crate::pii_vault::records::{
    BlindIndexRecord, RetentionHoldRecord, SubjectRecord, VaultCipherRecord, VaultKeyRecord,
};
use crate::pii_vault::retention::{
    compute_release_retain_until, extend_retention_deadline, retention_bucket_for_iso_date,
    utc_date_from_epoch_secs,
};
use crate::pii_vault::rkn179_act_builder::{
    Rkn179EntityDetails, Rkn179Signer, Rkn179SignerEvidenceMode,
};
use crate::pii_vault::store_port::{
    ArchiveReadRequest, CreateSubjectInput, OperationalReadRequest, PiiVaultAuthzContext,
    PiiVaultReadAuditEntry, PiiVaultStore,
};
use crate::pii_vault::types::{
    CipherSlot, DestructionReasonCode, DestructionSlot, KeySlot, PiiVaultError, VaultStatus,
};
use crate::pii_vault::vault_orchestrator::{
    CrashBoundary, DestructionOutcome, DestructionRequest, PiiDestructionOrchestrator,
};

/// High-level 152-FZ PII Vault domain service coordinating crypto, authorization, audit, and custody.
pub struct PiiVaultService<S: PiiVaultStore> {
    store: Arc<S>,
    keyring: Arc<dyn ExternalRetentionKeyringPort>,
    renderer: Arc<dyn DocumentRenderPort>,
    custody: Arc<dyn FileCustodyPort>,
    signing_key: SigningKey,
    operator: Rkn179EntityDetails,
    processor: Option<Rkn179EntityDetails>,
    signer_mode: Rkn179SignerEvidenceMode,
}

impl<S: PiiVaultStore> PiiVaultService<S> {
    /// Constructs a [`PiiVaultService`].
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
        }
    }

    /// Creates a new subject with two independent 32-byte DEKs (`CORE_STATUTORY_DEK` and
    /// `OPT_OPERATIONAL_DEK`), externally wrapped through [`ExternalRetentionKeyringPort`],
    /// separate AEAD ciphertexts, and versioned blind indexes.
    pub async fn create_subject(
        &self,
        input: CreateSubjectInput,
    ) -> Result<SubjectRecord, PiiVaultError> {
        let deks = PiiEnvelopeCrypto::generate_subject_deks()?;
        let bucket_date = input
            .effective_retain_until
            .as_deref()
            .unwrap_or(&input.creation_date_utc);
        let bucket_id = retention_bucket_for_iso_date(bucket_date)?;

        let org_s = input.org_id.as_str().to_owned();
        let (core_key, core_cipher) = self.build_slot_key_and_cipher(
            &org_s,
            &input.subject_id,
            &bucket_id,
            input.kek_version,
            KeySlot::CoreStatutoryDek,
            &deks.core_zeroizing(),
            &input.core_pii_json,
            input.created_at_ms,
        )?;
        let (opt_key, opt_cipher) = self.build_slot_key_and_cipher(
            &org_s,
            &input.subject_id,
            &bucket_id,
            input.kek_version,
            KeySlot::OptOperationalDek,
            &deks.opt_zeroizing(),
            &input.operational_pii_json,
            input.created_at_ms,
        )?;

        let subject = SubjectRecord {
            id: input.subject_id.clone(),
            org_id: org_s.clone(),
            party_id: input.party_id,
            subject_category: input.subject_category,
            vault_status: VaultStatus::Active,
            max_retention_basis: input.max_retention_basis,
            effective_retain_until: input.effective_retain_until,
            active_fz402_hold: input.active_fz402_hold,
            litigation_hold: input.litigation_hold,
            pending_destruction_op_id: None,
            pending_destruction_slot: None,
            pending_op_state_json: None,
            consent_revoked_at: None,
            shredded_at: None,
            created_at: input.created_at_ms,
        };
        let keys = vec![core_key, opt_key];
        let ciphers = vec![core_cipher, opt_cipher];

        let mut blind_indexes = Vec::new();
        for (bik_version, bik_bytes) in &input.active_biks {
            for (field_kind, raw_val) in &input.blind_index_fields {
                let hmac_hex = compute_blind_index_hmac(bik_bytes, *field_kind, raw_val)?;
                blind_indexes.push(BlindIndexRecord {
                    id: gen_pii_ulid()?,
                    org_id: org_s.clone(),
                    subject_id: input.subject_id.clone(),
                    field_kind: *field_kind,
                    bik_version: *bik_version,
                    hmac_sha256_hex: hmac_hex,
                    created_at: input.created_at_ms,
                });
            }
        }

        self.store
            .insert_subject_bundle(&subject, &keys, &ciphers, &blind_indexes)
            .await?;
        Ok(subject)
    }

    /// Reads ordinary subject PII (`pii.subject.read`).
    /// Denied for `RESTRICTED_LEGAL_HOLD`, `CRYPTO_SHREDDED`, fenced pending operations, or
    /// unauthorized callers. Persists durable `authz_read_audit` strictly BEFORE plaintext leaves!
    pub async fn read_subject_pii(
        &self,
        authz: &PiiVaultAuthzContext,
        req: &OperationalReadRequest,
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        if !authz.can_read_subject {
            return Err(PiiVaultError::Forbidden(
                "missing pii.subject.read ability".to_owned(),
            ));
        }
        let (subject, keys, ciphers, _holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), &req.subject_id)
            .await?;
        if subject.vault_status == VaultStatus::RestrictedLegalHold {
            return Err(PiiVaultError::Forbidden(
                "subject is under RESTRICTED_LEGAL_HOLD; ordinary pii.subject.read and AI access are denied"
                    .to_owned(),
            ));
        }
        if subject.vault_status == VaultStatus::CryptoShredded {
            return Err(PiiVaultError::AlreadyShredded(format!(
                "subject {} is CRYPTO_SHREDDED",
                subject.id
            )));
        }
        check_pending_read_fence(&subject, req.cipher_slot)?;

        self.store
            .record_read_audit_durable(&PiiVaultReadAuditEntry {
                org_id: authz.org_id.as_str().to_owned(),
                actor_id: authz.actor_id.clone(),
                subject_id: subject.id.clone(),
                cipher_slot: req.cipher_slot,
                ability_key: "pii.subject.read".to_owned(),
                statutory_purpose: None,
                correlation_id: req.correlation_id.clone(),
                recorded_at_ms: authz.now_epoch_secs.saturating_mul(1000),
            })
            .await?;

        self.decrypt_slot_bytes(&subject, &keys, &ciphers, req.cipher_slot)
    }

    /// Reads statutory archive `CORE_PII` of a `RESTRICTED_LEGAL_HOLD` subject.
    /// Requires `pii.statutory_archive.read`, human actor (0 AI), verified fresh `HumanActorProof`
    /// MFA, an explicit allowed statutory purpose, and durable `authz_read_audit` BEFORE plaintext leaves.
    pub async fn read_statutory_archive_pii(
        &self,
        authz: &PiiVaultAuthzContext,
        req: &ArchiveReadRequest,
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        if authz.actor_kind == ActorKind::Ai {
            return Err(PiiVaultError::AiExecutionForbidden(
                "AI actors are strictly denied access to RESTRICTED_LEGAL_HOLD statutory archives"
                    .to_owned(),
            ));
        }
        if !authz.can_read_statutory_archive {
            return Err(PiiVaultError::Forbidden(
                "missing pii.statutory_archive.read ability".to_owned(),
            ));
        }
        authz.verify_human_mfa("pii.statutory_archive.read")?;

        let (subject, keys, ciphers, _holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), &req.subject_id)
            .await?;
        if subject.vault_status == VaultStatus::CryptoShredded {
            return Err(PiiVaultError::AlreadyShredded(format!(
                "subject {} is CRYPTO_SHREDDED",
                subject.id
            )));
        }
        check_pending_read_fence(&subject, CipherSlot::CorePii)?;

        self.store
            .record_read_audit_durable(&PiiVaultReadAuditEntry {
                org_id: authz.org_id.as_str().to_owned(),
                actor_id: authz.actor_id.clone(),
                subject_id: subject.id.clone(),
                cipher_slot: CipherSlot::CorePii,
                ability_key: "pii.statutory_archive.read".to_owned(),
                statutory_purpose: Some(format!("{:?}", req.statutory_purpose)),
                correlation_id: req.correlation_id.clone(),
                recorded_at_ms: authz.now_epoch_secs.saturating_mul(1000),
            })
            .await?;

        self.decrypt_slot_bytes(&subject, &keys, &ciphers, CipherSlot::CorePii)
    }

    /// Registers an event-driven hold under the subject lock (`FOR UPDATE` / `BEGIN IMMEDIATE`).
    pub async fn register_hold(
        &self,
        hold: &RetentionHoldRecord,
    ) -> Result<SubjectRecord, PiiVaultError> {
        self.store.register_retention_hold(hold).await
    }

    /// Releases an open hold under the subject lock, computing `Jan 1 of release_year + 1 + years`
    /// and preserving `max(current, computed)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn release_hold(
        &self,
        org_id: &str,
        subject_id: &str,
        hold_id: &str,
        released_by_actor_id: &str,
        release_year: i16,
        retain_years_after_release: u16,
        released_at_ms: i64,
    ) -> Result<SubjectRecord, PiiVaultError> {
        let computed = compute_release_retain_until(release_year, retain_years_after_release)?;
        let (subj, _, _, _) = self.store.load_subject_state(org_id, subject_id).await?;
        let extended =
            extend_retention_deadline(subj.effective_retain_until.as_deref(), &computed)?;
        self.store
            .release_retention_hold(
                org_id,
                subject_id,
                hold_id,
                released_by_actor_id,
                released_at_ms,
                &extended,
            )
            .await
    }

    /// Consent withdrawal (152-FZ Art. 9(2), Art. 21(5)):
    /// - Under active retention/hold: destroys `OPT_OPERATIONAL_DEK` only, clears operational
    ///   ciphertext/nonce and `PHONE_E164`/`EMAIL_NORM`, records an `OPT_OPERATIONAL_DEK` act,
    ///   and enters `RESTRICTED_LEGAL_HOLD`.
    /// - When retention expired and 0 holds: performs full `ALL_SUBJECT_KEYS` shredding.
    pub async fn withdraw_consent(
        &self,
        authz: &PiiVaultAuthzContext,
        subject_id: &str,
        signers: Vec<Rkn179Signer>,
        correlation_id: &str,
        crash_at: Option<CrashBoundary>,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        authz.verify_shred_actor_and_mfa()?;
        let today_utc = utc_date_from_epoch_secs(authz.now_epoch_secs);
        let (subj, _, _, holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), subject_id)
            .await?;
        let open_holds = holds.iter().filter(|h| h.released_at.is_none()).count();
        let target_slot = match crate::pii_vault::retention::check_full_shred_eligibility(
            &subj, open_holds, &today_utc,
        ) {
            Ok(()) => DestructionSlot::AllSubjectKeys,
            Err(PiiVaultError::LegalHoldLocked(_)) => DestructionSlot::OptOperationalDek,
            Err(other) => return Err(other),
        };
        self.orchestrator()
            .execute(DestructionRequest {
                authz: authz.clone(),
                subject_id: subject_id.to_owned(),
                target_slot,
                reason_code: DestructionReasonCode::ConsentRevoked215,
                signers,
                correlation_id: correlation_id.to_owned(),
                crash_at,
            })
            .await
    }

    /// Explicit full crypto-shredding (`ALL_SUBJECT_KEYS`).
    /// Under any active hold or retention, returns RFC 9457 `423 aifina.archive.legal_hold_locked`
    /// with ZERO mutations.
    pub async fn shred_subject_all_keys(
        &self,
        authz: &PiiVaultAuthzContext,
        subject_id: &str,
        reason_code: DestructionReasonCode,
        signers: Vec<Rkn179Signer>,
        correlation_id: &str,
        crash_at: Option<CrashBoundary>,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        authz.verify_shred_actor_and_mfa()?;
        self.orchestrator()
            .execute(DestructionRequest {
                authz: authz.clone(),
                subject_id: subject_id.to_owned(),
                target_slot: DestructionSlot::AllSubjectKeys,
                reason_code,
                signers,
                correlation_id: correlation_id.to_owned(),
                crash_at,
            })
            .await
    }

    #[allow(clippy::too_many_arguments)]
    fn build_slot_key_and_cipher(
        &self,
        org_id: &str,
        subject_id: &str,
        bucket_id: &str,
        kek_version: u32,
        key_slot: KeySlot,
        dek: &[u8; 32],
        plaintext: &[u8],
        now_ms: i64,
    ) -> Result<(VaultKeyRecord, VaultCipherRecord), PiiVaultError> {
        let key_id = gen_pii_ulid()?;
        let slot_ref = SubjectKeySlotRef::new(org_id, bucket_id, subject_id, key_slot.as_sql());
        let wrapped = PiiEnvelopeCrypto::wrap_dek_external(self.keyring.as_ref(), &slot_ref, dek)?;
        let (nonce, aad, ct) = PiiEnvelopeCrypto::encrypt_payload(
            dek,
            &AadContextParts {
                org_id,
                subject_id,
                key_id: &key_id,
                schema_version: 1,
            },
            plaintext,
        )?;
        let key = VaultKeyRecord {
            id: key_id.clone(),
            org_id: org_id.to_owned(),
            subject_id: subject_id.to_owned(),
            key_slot,
            kek_version,
            retention_bucket_id: bucket_id.to_owned(),
            wrapped_dek_blob: Some(wrapped),
            dek_sha256_hex: PiiEnvelopeCrypto::dek_sha256_hex(dek),
            active: true,
            created_at: now_ms,
            destroyed_at: None,
        };
        let cipher = VaultCipherRecord {
            id: gen_pii_ulid()?,
            org_id: org_id.to_owned(),
            subject_id: subject_id.to_owned(),
            key_id,
            key_slot,
            cipher_slot: key_slot.cipher_slot(),
            schema_version: 1,
            nonce_24b: Some(nonce.to_vec()),
            aad_context: aad,
            ciphertext_blob: Some(ct),
            updated_at: now_ms,
        };
        Ok((key, cipher))
    }

    fn orchestrator(&self) -> PiiDestructionOrchestrator<S> {
        PiiDestructionOrchestrator::new(
            Arc::clone(&self.store),
            Arc::clone(&self.keyring),
            Arc::clone(&self.renderer),
            Arc::clone(&self.custody),
            self.signing_key.clone(),
            self.operator.clone(),
            self.processor.clone(),
            self.signer_mode,
        )
    }

    fn decrypt_slot_bytes(
        &self,
        subject: &SubjectRecord,
        keys: &[VaultKeyRecord],
        ciphers: &[VaultCipherRecord],
        cipher_slot: CipherSlot,
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        let req_key_slot = cipher_slot.required_key_slot();
        let key = keys
            .iter()
            .find(|k| k.key_slot == req_key_slot)
            .ok_or_else(|| PiiVaultError::AlreadyShredded("subject key slot missing".to_owned()))?;
        if !key.active {
            return Err(PiiVaultError::AlreadyShredded(format!(
                "key slot {} is DESTROYED",
                req_key_slot.as_sql()
            )));
        }
        let wrapped = key
            .wrapped_dek_blob
            .as_deref()
            .ok_or_else(|| PiiVaultError::AlreadyShredded("wrapped_dek_blob is NULL".to_owned()))?;
        let cipher = ciphers
            .iter()
            .find(|c| c.cipher_slot == cipher_slot)
            .ok_or_else(|| PiiVaultError::AlreadyShredded("cipher slot missing".to_owned()))?;
        let (Some(nonce), Some(ct)) = (
            cipher.nonce_24b.as_deref(),
            cipher.ciphertext_blob.as_deref(),
        ) else {
            return Err(PiiVaultError::AlreadyShredded(
                "ciphertext_blob / nonce_24b is NULL".to_owned(),
            ));
        };

        let slot_ref = SubjectKeySlotRef::new(
            &subject.org_id,
            &key.retention_bucket_id,
            &subject.id,
            key.key_slot.as_sql(),
        );
        let dek =
            PiiEnvelopeCrypto::unwrap_dek_external(self.keyring.as_ref(), &slot_ref, wrapped)?;
        let aad = AadContextParts {
            org_id: &subject.org_id,
            subject_id: &subject.id,
            key_id: &key.id,
            schema_version: cipher.schema_version,
        };
        PiiEnvelopeCrypto::decrypt_payload(&dek, &aad, nonce, ct)
    }
}

fn gen_pii_ulid() -> Result<String, PiiVaultError> {
    PrefixedUlid::generate("pii")
        .map(|u| u.to_string())
        .map_err(|e| PiiVaultError::Storage(e.to_string()))
}

fn check_pending_read_fence(
    subject: &SubjectRecord,
    cipher_slot: CipherSlot,
) -> Result<(), PiiVaultError> {
    if let (Some(op_id), Some(pending_slot)) = (
        subject.pending_destruction_op_id.as_deref(),
        subject.pending_destruction_slot,
    ) {
        let fenced = match pending_slot {
            DestructionSlot::AllSubjectKeys => true,
            DestructionSlot::OptOperationalDek => cipher_slot == CipherSlot::OperationalPii,
        };
        if fenced {
            return Err(PiiVaultError::DestructionPendingFence(op_id.to_owned()));
        }
    }
    Ok(())
}
