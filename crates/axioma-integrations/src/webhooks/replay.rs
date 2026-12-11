//! Dual-DB webhook replay protection over `integ_webhook_receipt`.

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails};
use aifina_ports::{DualDbSqlTx, SqlParam};

use super::{VerifiedWebhook, invalid_input};

/// Outcome of recording a verified webhook in `integ_webhook_receipt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookReplayOutcome {
    /// First delivery admitted and persisted into `integ_webhook_receipt`.
    Admitted {
        /// Persisted receipt row identifier.
        receipt_id: PrefixedUlid,
    },
    /// Exact duplicate `(provider_code, webhook_id, payload_sha256)` safely ignored.
    Replayed {
        /// Existing receipt identifier.
        existing_receipt_id: String,
    },
    /// Same `(provider_code, webhook_id)` replayed with a different payload digest.
    PayloadConflict {
        /// Previously persisted payload SHA-256 hex digest.
        existing_payload_sha256: String,
    },
}

/// Records a verified webhook into `integ_webhook_receipt` via [`DualDbSqlTx`].
///
/// Must be called inside the same Dual-DB transaction as the downstream state mutation
/// so replay protection commits atomically with business effects.
pub async fn record_webhook_receipt(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    verified: &VerifiedWebhook,
    receipt_id: &PrefixedUlid,
    now_utc_ms: i64,
    retention_ms: i64,
) -> Result<WebhookReplayOutcome, ProblemDetails> {
    if retention_ms <= 0 {
        return Err(invalid_input("webhook replay retention must be positive"));
    }
    let lock_key = format!(
        "integ:webhook:{}:{}",
        verified.provider_code(),
        verified.webhook_id()
    );
    tx.lock_entity(org_id.as_str(), &lock_key).await?;

    let existing = tx
        .query_rows(
            "SELECT id, payload_sha256, expires_at_utc_ms \
             FROM integ_webhook_receipt \
             WHERE org_id = $1 AND provider_code = $2 AND webhook_id = $3",
            vec![
                SqlParam::from(org_id.as_str()),
                SqlParam::from(verified.provider_code()),
                SqlParam::from(verified.webhook_id()),
            ],
        )
        .await?;

    if let Some(row) = existing.first() {
        let existing_id = row.s("id")?;
        let existing_sha = row.s("payload_sha256")?;
        if existing_sha == verified.payload_sha256() {
            return Ok(WebhookReplayOutcome::Replayed {
                existing_receipt_id: existing_id,
            });
        }
        return Ok(WebhookReplayOutcome::PayloadConflict {
            existing_payload_sha256: existing_sha,
        });
    }

    let expires_at_utc_ms = now_utc_ms.saturating_add(retention_ms);
    tx.execute(
        "INSERT INTO integ_webhook_receipt \
         (org_id, id, provider_code, webhook_id, signature_scheme, payload_sha256, received_at_utc_ms, expires_at_utc_ms) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        vec![
            SqlParam::from(org_id.as_str()),
            SqlParam::from(receipt_id.as_str()),
            SqlParam::from(verified.provider_code()),
            SqlParam::from(verified.webhook_id()),
            SqlParam::from(verified.scheme().as_storage_str()),
            SqlParam::from(verified.payload_sha256()),
            SqlParam::from(now_utc_ms),
            SqlParam::from(expires_at_utc_ms),
        ],
    )
    .await?;

    Ok(WebhookReplayOutcome::Admitted {
        receipt_id: receipt_id.clone(),
    })
}

/// Admits a verified webhook exactly once: returns `Ok(true)` on first delivery,
/// `Ok(false)` on identical replay, and `Err(422)` on payload fingerprint conflict.
pub async fn admit_webhook_once(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    verified: &VerifiedWebhook,
    receipt_id: &PrefixedUlid,
    now_utc_ms: i64,
    retention_ms: i64,
) -> Result<bool, ProblemDetails> {
    match record_webhook_receipt(tx, org_id, verified, receipt_id, now_utc_ms, retention_ms).await?
    {
        WebhookReplayOutcome::Admitted { .. } => Ok(true),
        WebhookReplayOutcome::Replayed { .. } => Ok(false),
        WebhookReplayOutcome::PayloadConflict { .. } => Err(ProblemDetails::from_code(
            "aifina.idempotency.fingerprint_mismatch",
            "webhook_id replayed with a different payload digest",
        )
        .with_status(422)),
    }
}

/// Prunes expired replay receipts for `org_id` up to `now_utc_ms`.
pub async fn purge_expired_webhook_receipts(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    now_utc_ms: i64,
) -> Result<u64, ProblemDetails> {
    tx.execute(
        "DELETE FROM integ_webhook_receipt WHERE org_id = $1 AND expires_at_utc_ms <= $2",
        vec![SqlParam::from(org_id.as_str()), SqlParam::from(now_utc_ms)],
    )
    .await
}
