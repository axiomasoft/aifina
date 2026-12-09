//! Port 5: Immutable WORM / CAS file custody port (`FileCustodyPort`).

use aifina_core::{OrgId, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

/// Content-addressed blob reference (`vault://sha256/<hex>`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CustodyBlobRef(pub String);

/// Retention hold mode for immutable custody storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CustodyHoldMode {
    /// Standard WORM retention lock.
    WormRetention,
    /// Legal hold preventing deletion until explicitly lifted.
    LegalHold,
}

/// Receipt returned after storing an immutable blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustodyPutReceipt {
    /// Canonical content-addressed blob reference.
    pub blob_ref: CustodyBlobRef,
    /// Lowercase SHA-256 hex digest.
    pub sha256_hex: String,
    /// Exact byte length stored.
    pub size_bytes: u64,
    /// Whether an identical blob already existed.
    pub deduplicated: bool,
}

/// Result of applying a retention or legal hold on a blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustodyHoldReceipt {
    /// Target blob reference.
    pub blob_ref: CustodyBlobRef,
    /// Applied hold mode.
    pub mode: CustodyHoldMode,
    /// Unix epoch seconds until which mutation/deletion is blocked.
    pub retain_until_epoch_seconds: i64,
    /// `true` when WORM lock is active (`HTTP 423 Locked` on delete/overwrite).
    pub locked_http_423: bool,
}

/// Integrity verification report for a stored blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustodyIntegrityVerdict {
    /// Target blob reference.
    pub blob_ref: CustodyBlobRef,
    /// `true` when stored digest matches expected digest.
    pub intact: bool,
    /// Expected SHA-256 hex digest.
    pub expected_sha256_hex: String,
    /// Actual computed SHA-256 hex digest.
    pub actual_sha256_hex: String,
}

/// Port 5: Immutable WORM / CAS file custody (Vaulter, On-Prem CAS, Local CAS).
pub trait FileCustodyPort: Send + Sync {
    /// Stores an immutable blob and returns its `vault://sha256/...` reference.
    fn put_immutable_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        bytes: &'a [u8],
        content_type: &'a str,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>>;

    /// Reads a byte range `[offset, offset + length)` or full blob stream from custody.
    fn get_blob_stream<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        range_start: Option<u64>,
        range_end_inclusive: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>>;

    /// Applies a retention or legal hold; locked blobs reject mutation with `423 Locked`.
    fn apply_retention_hold<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>>;

    /// Verifies cryptographic integrity of a stored blob.
    fn verify_custody_integrity<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>>;

    /// Guarded blob deletion: MUST fail with `423 aifina.archive.legal_hold_locked` under active hold.
    fn delete_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>>;
}

/// Optional custody capability for calendar-day archive holds.
pub trait ArchiveCustodyPort: FileCustodyPort {
    /// Atomically extends the inclusive horizon within this organization. NULL
    /// denotes an indefinite hold. A shorter horizon must be refused.
    fn extend_archive_hold<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        retain_until: Option<aifina_core::BusinessDate>,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let mode = if retain_until.is_some() {
                CustodyHoldMode::WormRetention
            } else {
                CustodyHoldMode::LegalHold
            };
            let until = retain_until
                .map(|day| day.to_utc_midnight_ms().map(|ms| ms / 1000 + 86_399))
                .transpose()
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                })?
                .unwrap_or(i64::MAX);
            let receipt = self
                .apply_retention_hold(org_id, blob_ref, mode, until)
                .await?;
            if !receipt.locked_http_423
                || receipt.retain_until_epoch_seconds != until
                || receipt.mode != mode
            {
                return Err(ProblemDetails::from_code(
                    "aifina.archive.legal_hold_locked",
                    "existing archive horizon cannot be shortened",
                )
                .with_status(423));
            }
            Ok(())
        })
    }
}
