//! Persistent record DTOs mapping the 6-table 152-FZ PII Vault schema.

use serde::{Deserialize, Serialize};

use crate::pii_vault::blind_index::BlindIndexFieldKind;
use crate::pii_vault::types::{
    CipherSlot, DestructionReasonCode, DestructionSlot, HoldBasis, KeySlot, RetentionBasis,
    SubjectCategory, VaultStatus,
};

/// Stored metadata of a `pii_vault_subject` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectRecord {
    /// Subject ULID (`pii_...`).
    pub id: String,
    /// Organization ULID (`org_...`).
    pub org_id: String,
    /// Optional linked `party_party.id`.
    pub party_id: Option<String>,
    /// Subject category.
    pub subject_category: SubjectCategory,
    /// Current lifecycle state.
    pub vault_status: VaultStatus,
    /// Highest retention basis.
    pub max_retention_basis: RetentionBasis,
    /// Monotonic ISO date (`YYYY-MM-DD`) or `None` while open event hold is active.
    pub effective_retain_until: Option<String>,
    /// 402-FZ / NK statutory hold flag.
    pub active_fz402_hold: bool,
    /// Litigation hold flag.
    pub litigation_hold: bool,
    /// Active durable destruction operation ID (fences affected reads while `Some`).
    pub pending_destruction_op_id: Option<String>,
    /// Active durable destruction scope.
    pub pending_destruction_slot: Option<DestructionSlot>,
    /// Serialized durable operation progress JSON.
    pub pending_op_state_json: Option<String>,
    /// UTC epoch ms when consent was revoked.
    pub consent_revoked_at: Option<i64>,
    /// UTC epoch ms when terminal `CRYPTO_SHREDDED` completed.
    pub shredded_at: Option<i64>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: i64,
}

/// Stored metadata of a `pii_vault_retention_hold` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionHoldRecord {
    /// Hold ULID (`pii_...`).
    pub id: String,
    /// Organization ULID (`org_...`).
    pub org_id: String,
    /// Subject ULID (`pii_...`).
    pub subject_id: String,
    /// Hold statutory basis.
    pub hold_basis: HoldBasis,
    /// Reference object ID (loss period, asset ID, audit decision, case ID).
    pub hold_ref_id: String,
    /// Statutory retention years after release (`0..=75`).
    pub retain_years_after_release: u16,
    /// Opened UTC epoch ms.
    pub opened_at: i64,
    /// Released UTC epoch ms (`None` while open).
    pub released_at: Option<i64>,
    /// Human actor ID who released the hold (checked by `SOD-10`).
    pub released_by_actor_id: Option<String>,
}

/// Stored metadata of a `pii_vault_key` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultKeyRecord {
    /// Key ULID (`pii_...`).
    pub id: String,
    /// Organization ULID (`org_...`).
    pub org_id: String,
    /// Subject ULID (`pii_...`).
    pub subject_id: String,
    /// Slot (`CORE_STATUTORY_DEK` or `OPT_OPERATIONAL_DEK`).
    pub key_slot: KeySlot,
    /// Monotonic KEK version.
    pub kek_version: u32,
    /// External quarterly retention bucket ID (`KEK_org_ret_<YYYYQn>`).
    pub retention_bucket_id: String,
    /// Externally wrapped 32-byte DEK (`None` when `DESTROYED`).
    pub wrapped_dek_blob: Option<Vec<u8>>,
    /// Lowercase SHA-256 hex fingerprint of the raw 32-byte DEK.
    pub dek_sha256_hex: String,
    /// `true` when `ACTIVE`, `false` when terminal `DESTROYED`.
    pub active: bool,
    /// Created UTC epoch ms.
    pub created_at: i64,
    /// Destroyed UTC epoch ms.
    pub destroyed_at: Option<i64>,
}

/// Stored metadata of a `pii_vault_cipher` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultCipherRecord {
    /// Cipher ULID (`pii_...`).
    pub id: String,
    /// Organization ULID (`org_...`).
    pub org_id: String,
    /// Subject ULID (`pii_...`).
    pub subject_id: String,
    /// Bound `pii_vault_key.id`.
    pub key_id: String,
    /// Bound key slot.
    pub key_slot: KeySlot,
    /// Cipher slot (`CORE_PII` or `OPERATIONAL_PII`).
    pub cipher_slot: CipherSlot,
    /// Payload schema version (`>= 1`).
    pub schema_version: u32,
    /// 24-byte non-zero XChaCha20 nonce (`None` when shredded).
    pub nonce_24b: Option<Vec<u8>>,
    /// Bound AAD context `{org_id}:{subject_id}:{key_id}:{schema_version}`.
    pub aad_context: String,
    /// AEAD ciphertext bytes (`None` when shredded).
    pub ciphertext_blob: Option<Vec<u8>>,
    /// Last updated UTC epoch ms.
    pub updated_at: i64,
}

/// Stored `pii_vault_blind_index` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlindIndexRecord {
    /// Index ULID (`pii_...`).
    pub id: String,
    /// Organization ULID (`org_...`).
    pub org_id: String,
    /// Subject ULID (`pii_...`).
    pub subject_id: String,
    /// Indexed field kind.
    pub field_kind: BlindIndexFieldKind,
    /// BIK key version (`>= 1`).
    pub bik_version: u32,
    /// Lowercase 64-hex `HMAC-SHA256`.
    pub hmac_sha256_hex: String,
    /// Created UTC epoch ms.
    pub created_at: i64,
}

/// Immutable WORM `pii_vault_destruction_act` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DestructionActRecord {
    /// Act ULID (`pii_...`).
    pub id: String,
    /// Organization ULID (`org_...`).
    pub org_id: String,
    /// Durable operation ID guaranteeing single act on crash/retry.
    pub operation_id: String,
    /// Human-readable act number (`ACT-RKN179-...`).
    pub act_number: String,
    /// Subject ULID (`pii_...`, never raw subject PII!).
    pub subject_id: String,
    /// Destroyed scope (`OPT_OPERATIONAL_DEK` or `ALL_SUBJECT_KEYS`).
    pub destroyed_slot: DestructionSlot,
    /// SHA-256 hex digest of destroyed DEK(s).
    pub destroyed_key_sha256: String,
    /// Statutory destruction reason.
    pub destruction_reason_code: DestructionReasonCode,
    /// ISPDn identifier (`AiFina-ISPDn-v2`).
    pub ispdn_identifier: String,
    /// Destruction method description.
    pub destruction_method: String,
    /// Executing human actor ULID (no raw FIO in WORM row).
    pub executed_by_actor_id: String,
    /// Electronic signature custody ref / ID.
    pub ukep_signature_id: Option<String>,
    /// Custody ref for Typst PDF/A act.
    pub vaulter_pdfa_node_ref: Option<String>,
    /// Custody ref for ISPDn journal extract.
    pub journal_extract_node_ref: Option<String>,
    /// SHA-256 hex of rendered PDF/A bytes.
    pub pdfa_sha256_hex: Option<String>,
    /// SHA-256 hex of electronic signature bytes.
    pub signature_sha256_hex: Option<String>,
    /// Paired WORM `sys_audit_record.id`.
    pub journal_audit_record_id: String,
    /// Mandatory retention date (`>= destruction_date + 3 years`).
    pub retain_act_until: String,
    /// Created UTC epoch ms.
    pub created_at: i64,
}
