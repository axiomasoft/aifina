//! External 152-FZ PII retention keyring port (`ExternalRetentionKeyringPort`, `ADR-005`, `ADR-013`).
//!
//! Strictly dependency-free Layer 0 port (`0` DB/HTTP/async runtime deps).
//! Concrete adapters live in storage/KMS crates (e.g., `FileExternalRetentionKeyring` in
//! `aifina-store-sqlite`, KMS adapters for Cloud/On-Prem) and store key material physically
//! outside the database directory and outside `.aifina-backup` / PITR archives.
//!
//! Supports BOTH:
//! - Quarterly retention bucket keys (`KEK_org_ret_<YYYYQn>`), and
//! - Per-subject-slot custody secrets bound to `(org_id, bucket_id, subject_id, key_slot)`
//!   so revoking ONE subject's slot makes that subject's historical `wrapped_dek_blob`
//!   cryptographically unrecoverable across old backups while other subjects in the exact
//!   same quarterly bucket continue to decrypt normally.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroizing;

/// Errors returned by [`ExternalRetentionKeyringPort`] implementations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RetentionKeyringError {
    /// Target quarterly retention bucket key was shredded or never existed.
    #[error("retention bucket '{0}' is shredded or missing")]
    BucketShredded(String),

    /// Target individual subject key slot was permanently revoked.
    #[error("subject key slot '{0}' is permanently revoked")]
    SubjectSlotRevoked(String),

    /// Target subject key slot does not exist in the external keyring.
    #[error("subject key slot '{0}' is missing")]
    SubjectSlotMissing(String),

    /// AEAD authentication or AAD binding failed.
    #[error("keyring AEAD authentication or AAD binding failed")]
    AadOrAuthFailed,

    /// Corrupted or invalid keyring payload.
    #[error("corrupted retention keyring payload")]
    CorruptedPayload,

    /// Retention keyring path violates isolation (resides inside DB directory).
    #[error("external retention keyring MUST reside outside the database directory")]
    KeyringInsideDbDir,

    /// OS CSPRNG failure.
    #[error("CSPRNG failure: {0}")]
    RngFailure(String),

    /// Underlying storage or KMS I/O error.
    #[error("retention keyring I/O error: {0}")]
    Io(String),
}

/// Canonical external-custody coordinate for a single subject DEK slot inside a quarterly bucket.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectKeySlotRef {
    /// Owning organization ULID (`org_...`).
    pub org_id: String,
    /// Quarterly retention bucket identifier (`KEK_org_ret_<YYYYQn>`).
    pub bucket_id: String,
    /// PII vault subject ULID (`pii_...`).
    pub subject_id: String,
    /// Key slot (`CORE_STATUTORY_DEK` or `OPT_OPERATIONAL_DEK`).
    pub key_slot: String,
}

impl SubjectKeySlotRef {
    /// Creates a new [`SubjectKeySlotRef`].
    #[must_use]
    pub fn new(
        org_id: impl Into<String>,
        bucket_id: impl Into<String>,
        subject_id: impl Into<String>,
        key_slot: impl Into<String>,
    ) -> Self {
        Self {
            org_id: org_id.into(),
            bucket_id: bucket_id.into(),
            subject_id: subject_id.into(),
            key_slot: key_slot.into(),
        }
    }

    /// Canonical key string binding org, bucket, subject, and slot.
    #[must_use]
    pub fn canonical_id(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.org_id, self.bucket_id, self.subject_id, self.key_slot
        )
    }

    /// Bucket-independent subject key-slot identity (`{org_id}:{subject_id}:{key_slot}`).
    ///
    /// Terminal revocation of a subject slot applies to EVERY historical and rotated retention
    /// bucket for this `(org_id, subject_id, key_slot)` so pre-rotation backups can NEVER be
    /// decrypted after production shredding, without disturbing any other subject in those buckets.
    #[must_use]
    pub fn subject_slot_identity(&self) -> String {
        format!("{}:{}:{}", self.org_id, self.subject_id, self.key_slot)
    }

    /// Canonical quarterly bucket scope key for the organization.
    #[must_use]
    pub fn org_bucket_key(&self) -> String {
        format!("{}:{}", self.org_id, self.bucket_id)
    }
}

/// External key custody port for 152-FZ PII envelope wrapping & irreversible crypto-shredding.
///
/// Key material MUST reside outside the primary database and MUST be excluded from database
/// backups (`.aifina-backup` / PITR snapshots).
pub trait ExternalRetentionKeyringPort: Send + Sync {
    /// Creates or retrieves the 256-bit quarterly retention bucket key for `bucket_id`.
    fn get_or_create_bucket_key(
        &self,
        bucket_id: &str,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError>;

    /// Retrieves an existing 256-bit quarterly bucket key; fails if shredded or missing.
    fn get_bucket_key(&self, bucket_id: &str)
    -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError>;

    /// Permanently shreds an entire quarterly retention bucket key.
    fn shred_bucket(&self, bucket_id: &str) -> Result<(), RetentionKeyringError>;

    /// Creates or retrieves the effective 256-bit wrapping key for a single subject slot inside
    /// its quarterly bucket. Fails with [`RetentionKeyringError::SubjectSlotRevoked`] if that
    /// subject slot was previously revoked (preventing key recreation).
    fn get_or_create_subject_slot_key(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError>;

    /// Retrieves the effective 256-bit wrapping key for an existing subject slot; fails if
    /// either the quarterly bucket was shredded OR this specific subject slot was revoked.
    fn get_subject_slot_key(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<Zeroizing<[u8; 32]>, RetentionKeyringError>;

    /// Permanently revokes and destroys custody material for a single subject slot across live
    /// storage and all historical backups WITHOUT disturbing other subjects in the same bucket.
    /// Must be idempotent when called repeatedly for the same slot.
    fn revoke_subject_slot(&self, slot: &SubjectKeySlotRef) -> Result<(), RetentionKeyringError>;

    /// Returns `true` iff `slot` has been permanently revoked in external custody.
    fn is_subject_slot_revoked(
        &self,
        slot: &SubjectKeySlotRef,
    ) -> Result<bool, RetentionKeyringError>;
}
