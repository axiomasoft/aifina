//! Domain `PiiVaultService`: subject creation, authorized audited decryption
//! (`pii.subject.read` / `pii.statutory_archive.read`), hold management, and
//! consent-withdrawal vs explicit full-shredding entrypoint (`ADR-013`).

mod sensitive_value;
use sensitive_value::ZeroizingPiiValue;
use sensitive_value::find_entry_str;
use sensitive_value::serialize_zeroizing_object_jcs;
use sensitive_value::upsert_zeroizing_entry;
mod subject_payload;
pub use subject_payload::partition_person_pii_payload_bytes;
pub use subject_payload::validate_core_pii_has_no_operational_fields;
mod reads;
mod retention;

use std::fmt;
use std::sync::Arc;

use aifina_core::{ActorKind, IJSON_MAX_SAFE_INT, IJSON_MIN_SAFE_INT, PrefixedUlid};
use aifina_ports::{
    DocumentRenderPort, ExternalRetentionKeyringPort, FileCustodyPort, SubjectKeySlotRef,
};
use ed25519_dalek::{SigningKey, VerifyingKey};
use jiff::Timestamp;
use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use zeroize::Zeroizing;

use crate::pii_vault::blind_index::{BlindIndexFieldKind, compute_blind_index_hmac};
use crate::pii_vault::envelope_crypto::{AadContextParts, PiiEnvelopeCrypto};
use crate::pii_vault::records::{
    BlindIndexRecord, RetentionHoldRecord, SubjectRecord, VaultCipherRecord, VaultKeyRecord,
};
use crate::pii_vault::replay_and_bundle::WormDestructionHistorySink;
use crate::pii_vault::retention::{retention_bucket_for_iso_date, utc_date_from_epoch_secs};
use crate::pii_vault::rkn179_act_builder::{
    Rkn179EntityDetails, Rkn179Signer, Rkn179SignerEvidenceMode,
};
use crate::pii_vault::store_port::{
    ArchiveReadRequest, CreateSubjectInput, DestructionAuditAttribution, OperationalReadRequest,
    PiiVaultAuthzContext, PiiVaultReadAuditEntry, PiiVaultStore, ScheduledRetentionMandate,
};
use crate::pii_vault::types::{
    CipherSlot, DestructionReasonCode, DestructionSlot, KeySlot, PiiVaultError, VaultStatus,
};
use crate::pii_vault::vault_orchestrator::{
    CrashBoundary, DestructionOutcome, DestructionRequest, PiiDestructionOrchestrator,
};

/// Strict allowlist of statutory keys permitted inside `CORE_PII` (`CORE_STATUTORY_DEK`).
/// Operational contact fields (`phone`, `mobilePhone`, `email`, `notes`, messengers, marketing
/// preferences, etc.) MUST live exclusively in `OPERATIONAL_PII` (`OPT_OPERATIONAL_DEK`) so
/// consent withdrawal under hold immediately and irreversibly destroys them (`Blocker 3` invariant).
const CORE_STATUTORY_ALLOWED_KEYS: &[&str] = &[
    "fio",
    "fullName",
    "lastName",
    "firstName",
    "middleName",
    "patronymic",
    "birthDate",
    "birthPlace",
    "citizenship",
    "taxResidency",
    "snils",
    "inn",
    "innFl",
    "passport",
    "passportSeries",
    "passportNumber",
    "passportIssuedBy",
    "passportIssuedAt",
    "identityDoc",
    "registrationAddress",
    "legalAddress",
    "statutoryBasis",
    "employmentRecord",
];

/// Operational/contact key tokens forbidden even inside nested objects of statutory `CORE_PII` fields.
const FORBIDDEN_NESTED_OPERATIONAL_TOKENS: &[&str] = &[
    "phone",
    "mobile",
    "telephone",
    "email",
    "mail",
    "telegram",
    "whatsapp",
    "viber",
    "messenger",
    "skype",
    "note",
    "comment",
    "marketing",
    "channel",
    "contact",
    "correspondence",
    "sms",
    "chat",
];

/// Prepared, encrypted PII Vault subject bundle ready to be persisted atomically inside one DB
/// transaction (`PiiVaultStore::insert_subject_bundle` or a co-committed PG `HttpTx2Bridge` hook).
#[derive(Debug, Clone)]
pub struct PreparedSubjectBundle {
    /// Subject metadata row.
    pub subject: SubjectRecord,
    /// Wrapped DEK rows (`CORE_STATUTORY_DEK` + `OPT_OPERATIONAL_DEK`).
    pub keys: Vec<VaultKeyRecord>,
    /// XChaCha20-Poly1305 AEAD cipher rows (`CORE_PII` + `OPERATIONAL_PII`).
    pub ciphers: Vec<VaultCipherRecord>,
    /// HMAC-SHA256 blind index rows across all active BIK versions.
    pub blind_indexes: Vec<BlindIndexRecord>,
}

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
    worm_sink: Option<Arc<dyn WormDestructionHistorySink>>,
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
            worm_sink: None,
        }
    }

    /// Attaches a write-ahead external [`WormDestructionHistorySink`] invoked strictly BEFORE
    /// Phase 4 database destruction commits (`Blocker 6`).
    #[must_use]
    pub fn with_worm_sink(mut self, sink: Arc<dyn WormDestructionHistorySink>) -> Self {
        self.worm_sink = Some(sink);
        self
    }

    /// Validates, encrypts, wraps DEKs, and builds blind indexes for a new subject without yet
    /// committing to storage — enabling atomic co-commit with `party_party`, `sys_outbox`, and
    /// `cmd_receipt` inside a single PostgreSQL `TenantTx` (`Blocker 2` atomicity invariant).
    pub fn prepare_subject_bundle(
        &self,
        input: CreateSubjectInput,
    ) -> Result<PreparedSubjectBundle, PiiVaultError> {
        validate_core_pii_has_no_operational_fields(input.core_pii_json.as_slice())?;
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
            input.core_pii_json.as_slice(),
            input.created_at_ms,
        )?;
        let (opt_key, opt_cipher) = self.build_slot_key_and_cipher(
            &org_s,
            &input.subject_id,
            &bucket_id,
            input.kek_version,
            KeySlot::OptOperationalDek,
            &deks.opt_zeroizing(),
            input.operational_pii_json.as_slice(),
            input.created_at_ms,
        )?;

        let subject = SubjectRecord {
            id: input.subject_id.clone(),
            org_id: org_s.clone(),
            party_id: input.party_id.clone(),
            subject_category: input.subject_category,
            vault_status: VaultStatus::Active,
            max_retention_basis: input.max_retention_basis,
            effective_retain_until: input.effective_retain_until.clone(),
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
                let hmac_hex = compute_blind_index_hmac(bik_bytes, *field_kind, raw_val.as_str())?;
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

        Ok(PreparedSubjectBundle {
            subject,
            keys,
            ciphers,
            blind_indexes,
        })
    }

    /// Creates a new subject with two independent 32-byte DEKs (`CORE_STATUTORY_DEK` and
    /// `OPT_OPERATIONAL_DEK`), externally wrapped through [`ExternalRetentionKeyringPort`],
    /// separate AEAD ciphertexts, and versioned blind indexes.
    pub async fn create_subject(
        &self,
        input: CreateSubjectInput,
    ) -> Result<SubjectRecord, PiiVaultError> {
        let bundle = self.prepare_subject_bundle(input)?;
        self.store
            .insert_subject_bundle(
                &bundle.subject,
                &bundle.keys,
                &bundle.ciphers,
                &bundle.blind_indexes,
            )
            .await?;
        Ok(bundle.subject)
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
        let orch = PiiDestructionOrchestrator::new(
            Arc::clone(&self.store),
            Arc::clone(&self.keyring),
            Arc::clone(&self.renderer),
            Arc::clone(&self.custody),
            self.signing_key.clone(),
            self.operator.clone(),
            self.processor.clone(),
            self.signer_mode,
        );
        match self.worm_sink {
            Some(ref sink) => orch.with_worm_sink(Arc::clone(sink)),
            None => orch,
        }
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
