//! Backend-agnostic async [`PiiVaultStore`] storage trait and service request/audit DTOs.

use aifina_core::{ActorKind, OrgId};
use aifina_ports::{BoxFuture, HumanActorProof};
use serde::{Deserialize, Serialize};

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectPlaintextPayload {
    /// Core statutory payload encrypted under `CORE_STATUTORY_DEK` (`CORE_PII`).
    pub core_pii_json: Vec<u8>,
    /// Operational payload encrypted under `OPT_OPERATIONAL_DEK` (`OPERATIONAL_PII`).
    pub operational_pii_json: Vec<u8>,
}

/// Input for creating a new PII vault subject with independent CORE & OPT DEKs and blind indexes.
#[derive(Debug, Clone)]
pub struct CreateSubjectInput {
    /// Organization ID.
    pub org_id: OrgId,
    /// Subject ULID (`pii_...`).
    pub subject_id: String,
    /// Optional linked `party_party.id`.
    pub party_id: Option<String>,
    /// Category (`EMPLOYEE`, `GPH_CONTRACTOR`, `CANDIDATE`, etc.).
    pub subject_category: SubjectCategory,
    /// Highest retention basis.
    pub max_retention_basis: RetentionBasis,
    /// Optional known deadline (`YYYY-MM-DD`; `None` permitted only when hold flag is true).
    pub effective_retain_until: Option<String>,
    /// 402-FZ / NK hold flag.
    pub active_fz402_hold: bool,
    /// Litigation hold flag.
    pub litigation_hold: bool,
    /// Core statutory plaintext JSON bytes.
    pub core_pii_json: Vec<u8>,
    /// Operational plaintext JSON bytes.
    pub operational_pii_json: Vec<u8>,
    /// Blind index entries `(field_kind, raw_value)` to compute under active `bik_version`s.
    pub blind_index_fields: Vec<(BlindIndexFieldKind, String)>,
    /// KEK version (`>= 1`).
    pub kek_version: u32,
    /// Active BIK versions `(bik_version, bik_32_bytes)` to populate.
    pub active_biks: Vec<(u32, [u8; 32])>,
    /// Creation UTC epoch ms.
    pub created_at_ms: i64,
    /// ISO date used to pick quarterly bucket when `effective_retain_until` is `None`.
    pub creation_date_utc: String,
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

    /// Releases an open hold under the subject lock, extending `effective_retain_until` monotonically.
    fn release_retention_hold<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        hold_id: &'a str,
        released_by_actor_id: &'a str,
        released_at_ms: i64,
        computed_min_retain_until: &'a str,
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>>;

    /// Phase 1 of crash-safe destruction: locks subject row (`FOR UPDATE` / `BEGIN IMMEDIATE`),
    /// checks full eligibility when `slot == AllSubjectKeys`, and fences the subject with one
    /// durable `operation_id` (reusing an existing pending `operation_id` on retry).
    fn fence_destruction_operation<'a>(
        &'a self,
        org_id: &'a str,
        subject_id: &'a str,
        slot: DestructionSlot,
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
    ) -> BoxFuture<'a, Result<SubjectRecord, PiiVaultError>>;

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
}
