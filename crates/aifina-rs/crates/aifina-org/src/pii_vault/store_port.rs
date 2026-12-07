//! Backend-agnostic async [`PiiVaultStore`] storage trait and service request/audit DTOs.

use aifina_core::{ActorId, ActorKind, OrgId, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, HumanActorProof};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::pii_vault::blind_index::BlindIndexFieldKind;
use crate::pii_vault::records::{
    BlindIndexRecord, DestructionActRecord, RetentionHoldRecord, SubjectRecord, VaultCipherRecord,
    VaultKeyRecord,
};
use crate::pii_vault::types::{
    CipherSlot, DestructionSlot, PiiVaultError, RetentionBasis, StatutoryArchivePurpose,
    SubjectCategory,
};

/// Plaintext core and operational PII payloads encrypted into separate DEK slots.
/// Automatically zeroized on [`Drop`] (`§3.2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase")]
pub struct SubjectPlaintextPayload {
    /// Core statutory payload encrypted under `CORE_STATUTORY_DEK` (`CORE_PII`).
    pub core_pii_json: Vec<u8>,
    /// Operational payload encrypted under `OPT_OPERATIONAL_DEK` (`OPERATIONAL_PII`).
    pub operational_pii_json: Vec<u8>,
}

/// Input for creating a new PII vault subject with independent CORE & OPT DEKs and blind indexes.
/// All plaintext payloads, raw blind-index inputs, and 256-bit BIK arrays are wrapped in
/// [`Zeroizing`] and wiped automatically on [`Drop`] (`§3.2`).
#[derive(Debug, Clone)]
pub struct CreateSubjectInput {
    /// Organization ID.
    pub org_id: OrgId,
    /// Subject ULID (`pii_...`).
    pub subject_id: String,
    /// Optional linked `party_party.id`.
    pub party_id: Option<String>,
    /// Category (`EMPLOYEE`, `GPH_CONTRACTOR`, `SOLE_PROPRIETOR`, etc.).
    pub subject_category: SubjectCategory,
    /// Highest retention basis.
    pub max_retention_basis: RetentionBasis,
    /// Optional known deadline (`YYYY-MM-DD`; `None` permitted only when hold flag is true).
    pub effective_retain_until: Option<String>,
    /// 402-FZ / NK hold flag.
    pub active_fz402_hold: bool,
    /// Litigation hold flag.
    pub litigation_hold: bool,
    /// Core statutory plaintext JSON bytes (zeroized on drop).
    pub core_pii_json: Zeroizing<Vec<u8>>,
    /// Operational plaintext JSON bytes (zeroized on drop).
    pub operational_pii_json: Zeroizing<Vec<u8>>,
    /// Blind index entries `(field_kind, raw_value)` (raw values zeroized on drop).
    pub blind_index_fields: Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
    /// KEK version (`>= 1`).
    pub kek_version: u32,
    /// Active BIK versions `(bik_version, bik_32_bytes)` (zeroized on drop).
    pub active_biks: Vec<(u32, Zeroizing<[u8; 32]>)>,
    /// Creation UTC epoch ms.
    pub created_at_ms: i64,
    /// ISO date used to pick quarterly bucket when `effective_retain_until` is `None`.
    pub creation_date_utc: String,
}

/// Explicit audit attribution recorded in `sys_audit_record` on PII destruction.
///
/// Separates manual human-initiated destruction (`ActorKind::Human`, MFA-verified) from
/// scheduled automated retention-expiry sweeps (`ActorKind::Service`, backed by an Ed25519-signed
/// [`ScheduledRetentionMandate`] issued by a responsible human officer — NEVER forging `HumanActorProof`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DestructionAuditAttribution {
    /// Executing actor kind (`Human` for interactive revocation, `Service` for scheduled expiry).
    pub actor_kind: ActorKind,
    /// Executing actor identifier (`usr_...` or `svc_retention_scheduler`).
    pub actor_id: String,
    /// Authorizing human officer ID recorded in `sys_audit_record.initiator_user_id`.
    pub initiator_user_id: String,
}

impl DestructionAuditAttribution {
    /// Human-initiated interactive destruction attribution.
    #[must_use]
    pub fn human(actor_id: impl Into<String>) -> Self {
        let id = actor_id.into();
        Self {
            actor_kind: ActorKind::Human,
            actor_id: id.clone(),
            initiator_user_id: id,
        }
    }

    /// Scheduled automated retention-expiry service attribution backed by a verified officer mandate.
    #[must_use]
    pub fn scheduled_service(
        service_actor_id: impl Into<String>,
        authorizing_officer_id: impl Into<String>,
    ) -> Self {
        Self {
            actor_kind: ActorKind::Service,
            actor_id: service_actor_id.into(),
            initiator_user_id: authorizing_officer_id.into(),
        }
    }

    /// Lowercase SQL `sys_audit_record.actor_kind` string.
    #[must_use]
    pub fn actor_kind_sql(&self) -> &'static str {
        match self.actor_kind {
            ActorKind::Human => "human",
            ActorKind::Service => "service",
            ActorKind::Ai => "ai",
        }
    }
}

/// Standing Ed25519-signed authorization issued by a human Data Protection Officer permitting the
/// scheduled retention-expiry worker (`ActorKind::Service`) to shred `RETENTION_EXPIRED` subjects
/// for `org_id` within `[valid_from_secs, valid_until_secs]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledRetentionMandate {
    /// Unique mandate identifier (`mnd_...` or `cmd_...`).
    pub mandate_id: String,
    /// Target organization ID.
    pub org_id: OrgId,
    /// Human Data Protection Officer who signed this standing schedule mandate.
    pub authorized_by_officer_id: ActorId,
    /// Inclusive start timestamp (UTC epoch seconds).
    pub valid_from_secs: i64,
    /// Inclusive expiry timestamp (UTC epoch seconds).
    pub valid_until_secs: i64,
    /// Lowercase hex Ed25519 signature by the authorizing human officer's signing key.
    pub signature_hex: String,
}

impl ScheduledRetentionMandate {
    fn signing_digest(
        mandate_id: &str,
        org_id: &OrgId,
        authorized_by_officer_id: &ActorId,
        valid_from_secs: i64,
        valid_until_secs: i64,
    ) -> Result<[u8; 32], PiiVaultError> {
        let payload = serde_json::json!({
            "schema": "aifina.pii.scheduled_retention_mandate.v1",
            "mandateId": mandate_id,
            "orgId": org_id.as_str(),
            "authorizedByOfficerId": authorized_by_officer_id.as_str(),
            "validFromSecs": valid_from_secs,
            "validUntilSecs": valid_until_secs,
        });
        let jcs = canonicalize_jcs_bytes(&payload)
            .map_err(|e| PiiVaultError::EvidenceVerification(format!("mandate JCS error: {e}")))?;
        Ok(Sha256::digest(&jcs).into())
    }

    /// Signs a new standing [`ScheduledRetentionMandate`] using the responsible officer's Ed25519 key.
    pub fn issue_signed(
        mandate_id: impl Into<String>,
        org_id: OrgId,
        authorized_by_officer_id: ActorId,
        valid_from_secs: i64,
        valid_until_secs: i64,
        officer_signing_key: &SigningKey,
    ) -> Result<Self, PiiVaultError> {
        let mandate_id = mandate_id.into();
        if mandate_id.trim().is_empty() || valid_until_secs < valid_from_secs {
            return Err(PiiVaultError::Forbidden(
                "invalid scheduled retention mandate parameters".to_owned(),
            ));
        }
        let digest = Self::signing_digest(
            &mandate_id,
            &org_id,
            &authorized_by_officer_id,
            valid_from_secs,
            valid_until_secs,
        )?;
        let sig = officer_signing_key.sign(&digest);
        Ok(Self {
            mandate_id,
            org_id,
            authorized_by_officer_id,
            valid_from_secs,
            valid_until_secs,
            signature_hex: hex::encode(sig.to_bytes()),
        })
    }

    /// Cryptographically verifies the officer's Ed25519 signature, org scope, and basic bounds
    /// (independent of current wall-clock time, used on boot when loading persisted mandates so
    /// tampered/forged mandates fail closed immediately while naturally expired mandates don't
    /// wedge startup of other organizations).
    pub fn verify_signature(
        &self,
        expected_org_id: &OrgId,
        officer_verifying_key: &VerifyingKey,
    ) -> Result<(), PiiVaultError> {
        if self.mandate_id.trim().is_empty() || self.valid_until_secs < self.valid_from_secs {
            return Err(PiiVaultError::Forbidden(
                "invalid scheduled retention mandate parameters".to_owned(),
            ));
        }
        if &self.org_id != expected_org_id {
            return Err(PiiVaultError::Forbidden(
                "scheduled retention mandate org_id mismatch".to_owned(),
            ));
        }
        let sig_bytes = hex::decode(&self.signature_hex).map_err(|_| {
            PiiVaultError::Forbidden("invalid scheduled retention mandate signature hex".to_owned())
        })?;
        let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
            PiiVaultError::Forbidden(
                "scheduled retention mandate signature must be 64 bytes".to_owned(),
            )
        })?;
        let sig = Signature::from_bytes(&sig_arr);
        let digest = Self::signing_digest(
            &self.mandate_id,
            &self.org_id,
            &self.authorized_by_officer_id,
            self.valid_from_secs,
            self.valid_until_secs,
        )?;
        officer_verifying_key.verify(&digest, &sig).map_err(|_| {
            PiiVaultError::Forbidden(
                "scheduled retention mandate Ed25519 signature verification failed".to_owned(),
            )
        })
    }

    /// Cryptographically verifies the officer's signature, org scope, and time validity window.
    pub fn verify(
        &self,
        expected_org_id: &OrgId,
        officer_verifying_key: &VerifyingKey,
        now_epoch_secs: i64,
    ) -> Result<(), PiiVaultError> {
        self.verify_signature(expected_org_id, officer_verifying_key)?;
        if now_epoch_secs < self.valid_from_secs || now_epoch_secs > self.valid_until_secs {
            return Err(PiiVaultError::Forbidden(
                "scheduled retention mandate is expired or not yet active".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Server-verified caller authorization context for PII vault operations.
#[derive(Debug, Clone)]
pub struct PiiVaultAuthzContext {
    /// Tenant organization ID.
    pub org_id: OrgId,
    /// Authenticated actor ID (`usr_...` / `ai_...`).
    pub actor_id: String,
    /// Actor kind (`Human`, `Ai`, `Service`).
    pub actor_kind: ActorKind,
    /// Whether caller holds `pii.subject.read`.
    pub can_read_subject: bool,
    /// Whether caller holds `pii.statutory_archive.read`.
    pub can_read_statutory_archive: bool,
    /// Whether caller holds `pii.subject.shred`.
    pub can_shred_subject: bool,
    /// Verified `HumanActorProof` when step-up MFA succeeded.
    pub human_proof: Option<HumanActorProof>,
    /// Current server UTC epoch seconds.
    pub now_epoch_secs: i64,
}

impl PiiVaultAuthzContext {
    /// Checks `HumanActorProof` presence, actor match, and freshness (`<= 300s`).
    pub fn verify_human_mfa(&self, ability_key: &str) -> Result<(), PiiVaultError> {
        let Some(ref proof) = self.human_proof else {
            return Err(PiiVaultError::Forbidden(format!(
                "{ability_key} requires verified HumanActorProof (step-up MFA)"
            )));
        };
        if proof.actor_user_id.as_str() != self.actor_id {
            return Err(PiiVaultError::Forbidden(
                "HumanActorProof actor_user_id does not match authenticated caller".to_owned(),
            ));
        }
        if !proof.is_valid_at(self.now_epoch_secs) {
            return Err(PiiVaultError::Forbidden(
                "HumanActorProof is expired or invalid".to_owned(),
            ));
        }
        Ok(())
    }

    /// Checks `pii.subject.shred` authorization (`ai_forbidden = true` + `HumanActorProof`).
    pub fn verify_shred_actor_and_mfa(&self) -> Result<(), PiiVaultError> {
        if self.actor_kind == ActorKind::Ai {
            return Err(PiiVaultError::AiExecutionForbidden(
                "pii.subject.shred is ai_forbidden = true (human execution only)".to_owned(),
            ));
        }
        if !self.can_shred_subject {
            return Err(PiiVaultError::Forbidden(
                "missing pii.subject.shred ability".to_owned(),
            ));
        }
        self.verify_human_mfa("pii.subject.shred")
    }
}

/// Request to read operational/active subject PII.
#[derive(Debug, Clone)]
pub struct OperationalReadRequest {
    /// Target subject ID.
    pub subject_id: String,
    /// Target cipher slot (`CORE_PII` or `OPERATIONAL_PII`).
    pub cipher_slot: CipherSlot,
    /// Correlation ID for `authz_read_audit`.
    pub correlation_id: String,
}

/// Request to read statutory archive `CORE_PII` of a `RESTRICTED_LEGAL_HOLD` subject.
#[derive(Debug, Clone)]
pub struct ArchiveReadRequest {
    /// Target subject ID.
    pub subject_id: String,
    /// Allowed statutory purpose (mandatory!).
    pub statutory_purpose: StatutoryArchivePurpose,
    /// Correlation ID for `authz_read_audit`.
    pub correlation_id: String,
}

/// Durable `authz_read_audit` entry recorded BEFORE plaintext leaves the vault (`Δ1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiiVaultReadAuditEntry {
    /// Organization ID.
    pub org_id: String,
    /// Actor ID.
    pub actor_id: String,
    /// Subject ID (`pii_...`, 0 raw PII!).
    pub subject_id: String,
    /// Cipher slot accessed.
    pub cipher_slot: CipherSlot,
    /// Ability used (`pii.subject.read` or `pii.statutory_archive.read`).
    pub ability_key: String,
    /// Optional statutory archive purpose label.
    pub statutory_purpose: Option<String>,
    /// Correlation ID.
    pub correlation_id: String,
    /// UTC epoch ms.
    pub recorded_at_ms: i64,
}

/// Loaded tuple for a subject's full vault state.
pub type LoadedSubjectState = (
    SubjectRecord,
    Vec<VaultKeyRecord>,
    Vec<VaultCipherRecord>,
    Vec<RetentionHoldRecord>,
);

/// Loaded tuple returned after fencing a destruction operation under subject lock.
pub type FencedDestructionState = (SubjectRecord, Vec<VaultKeyRecord>, Vec<RetentionHoldRecord>);

/// Backend-agnostic async storage port implemented by real PostgreSQL 19 and SQLite 3 STRICT stores.
///
/// Every subject mutation acquires a per-(tenant, subject) lock (`SELECT ... FOR UPDATE` on PG 19,
/// `BEGIN IMMEDIATE` on SQLite) before reading or checking retention eligibility!
pub trait PiiVaultStore: Send + Sync {
    /// Inserts subject, both DEK rows, both AEAD cipher rows, and blind indexes atomically.
    fn insert_subject_bundle<'a>(
        &'a self,
        subject: &'a SubjectRecord,
        keys: &'a [VaultKeyRecord],
        ciphers: &'a [VaultCipherRecord],
        blind_indexes: &'a [BlindIndexRecord],
    ) -> BoxFuture<'a, Result<(), PiiVaultError>>;

    /// Loads subject, keys, ciphers, and holds for `(org_id, subject_id)`.
    fn load_subject_state<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
    ) -> BoxFuture<'a, Result<LoadedSubjectState, PiiVaultError>>;

    /// Loads an existing WORM destruction act by `(org_id, subject_id, destroyed_slot)`.
    fn load_destruction_act<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        slot: DestructionSlot,
    ) -> BoxFuture<'a, Result<Option<DestructionActRecord>, PiiVaultError>>;

    /// Persists a durable `authz_read_audit` entry atomically; failure MUST deny disclosure!
    fn record_read_audit_durable<'a>(
        &'a self,
        entry: &'a PiiVaultReadAuditEntry,
    ) -> BoxFuture<'a, Result<(), PiiVaultError>>;

    /// Registers an event-driven retention hold under the subject lock (`FOR UPDATE` / `BEGIN IMMEDIATE`).
    fn register_retention_hold<'a>(
        &'a self,
        hold: &'a RetentionHoldRecord,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>>;

    /// Releases an open hold under the subject lock, deriving `retain_years_after_release` from
    /// the stored hold row and extending `effective_retain_until` monotonically.
    fn release_retention_hold<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        hold_id: &'a str,
        released_by_actor_id: &'a str,
        release_year: i16,
        released_at_ms: i64,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>>;

    /// Phase 1 of crash-safe destruction: locks subject row (`FOR UPDATE` / `BEGIN IMMEDIATE`),
    /// checks full eligibility and `SOD-10` BEFORE any mutation when `slot == AllSubjectKeys`,
    /// rejects cross-scope reuse of a pending operation, and fences the subject with one durable
    /// `operation_id` (reusing an existing pending `operation_id` ONLY for the same scope).
    #[allow(clippy::too_many_arguments)]
    fn fence_destruction_operation<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        slot: DestructionSlot,
        shred_actor_id: &'a str,
        candidate_op_id: &'a str,
        initial_state_json: &'a str,
        today_utc_iso: &'a str,
    ) -> BoxFuture<'a, Result<FencedDestructionState, PiiVaultError>>;

    /// Updates durable `pending_op_state_json` after an irreversible external step.
    fn save_pending_op_state<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        operation_id: &'a str,
        state_json: &'a str,
    ) -> BoxFuture<'a, Result<(), PiiVaultError>>;

    /// Phase 4 final guarded transaction: nulls affected wrapped DEKs/ciphertexts/nonces, deletes
    /// scoped blind indexes across ALL `bik_version`s, inserts WORM `sys_audit_record` +
    /// `pii_vault_destruction_act`, clears pending fence, and sets terminal status.
    fn commit_destruction_guarded<'a>(
        &'a self,
        act: &'a DestructionActRecord,
        destroyed_at_ms: i64,
        journal_payload_jcs: &'a str,
        correlation_id: &'a str,
        audit_attribution: &'a DestructionAuditAttribution,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>>;

    /// Loads all blind index rows for `(org_id, subject_id)` (used by `ModeMigration` bundle export).
    fn load_subject_blind_indexes<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<BlindIndexRecord>, PiiVaultError>>;

    /// Searches blind indexes for `(org_id, field_kind, hmac_sha256_hex)` across active BIK versions.
    fn lookup_subjects_by_blind_index<'a>(
        &'a self,
        org_id: &'a str,
        field_kind: BlindIndexFieldKind,
        hmac_sha256_hex: &'a str,
    ) -> BoxFuture<'a, Result<Vec<String>, PiiVaultError>>;

    /// Replays a verified post-cutoff WORM destruction act idempotently on a restored/imported DB.
    fn replay_verified_destruction_act<'a>(
        &'a self,
        act: &'a DestructionActRecord,
        journal_payload_jcs: &'a str,
    ) -> BoxFuture<'a, Result<bool, PiiVaultError>>;

    /// Lists subjects eligible for scheduled expiry (`CANDIDATE_30D` or `today_utc > effective_retain_until`).
    fn list_expired_subject_ids<'a>(
        &'a self,
        org_id: &'a str,
        today_utc_iso: &'a str,
    ) -> BoxFuture<'a, Result<Vec<String>, PiiVaultError>>;

    /// Lists all committed destruction acts for `org_id` (used at boot admission to derive the
    /// DB's last committed destruction timestamp and verify external WORM history completeness).
    fn list_committed_destruction_acts<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<DestructionActRecord>, PiiVaultError>>;
}
