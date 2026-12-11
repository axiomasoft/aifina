//! Crash-safe fenced outbox delivery (`Inspect -> Claim -> Send/Lookup -> Acknowledge`),
//! deterministic integer circuit breaker, and Dual-DB `sys_outbox` state transitions.
//!
//! Enforces `INV-NO-IO-IN-TX`: every database inspection, claim, and acknowledgement executes
//! in a short transaction strictly outside the external [`EgressPort`] network call.

#[cfg(test)]
mod tests;

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails};
use aifina_ports::{BoxFuture, DualDbSqlTx, EgressPort, EgressRequest, EgressResponse, SqlParam};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Durable delivery state observed during the `Inspect` stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryState {
    /// Queued and safe to claim for first dispatch (`sys_outbox.status = 'PENDING'`).
    Queued,
    /// Previously claimed before an interruption; caller MUST reconcile via
    /// [`EgressPort::lookup_delivery_receipt`] and NEVER blindly re-send (`'DISPATCHING'`).
    ClaimedAwaitingAck {
        /// Opaque fence/claim token if tracked by the store.
        claim_token: Option<String>,
    },
    /// Already durably acknowledged (`'SENT'`).
    Acknowledged(DeliveryReceipt),
    /// Terminal dead-letter state (`'DEAD_LETTER'`).
    DeadLettered {
        /// Diagnostic failure summary.
        reason: String,
    },
}

/// Result of attempting to acquire the unique dispatch claim in the `Claim` stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// This caller acquired exclusive permission to issue the outbound `send`.
    Acquired,
    /// Another attempt already claimed this item and awaits gateway receipt lookup.
    AlreadyClaimed,
    /// Item was already acknowledged by a prior attempt.
    AlreadyAcknowledged(DeliveryReceipt),
}

/// Verified provider acknowledgement persisted during the `Acknowledge` stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryReceipt {
    /// Stable idempotent delivery key (`org_id/item_id` or caller-defined key).
    pub delivery_key: String,
    /// Provider/gateway acknowledgement identifier.
    pub provider_receipt_id: String,
    /// HTTP status code returned by the egress gateway (`200..300`).
    pub status_code: u16,
    /// Lowercase SHA-256 hex digest of the raw response payload.
    pub response_sha256: String,
    /// Acknowledgement timestamp in Unix epoch milliseconds.
    pub acknowledged_at_utc_ms: i64,
}

/// Outbound work item passed to [`FencedDeliveryEngine::deliver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FencedDeliveryItem {
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// Outbox event/item identifier.
    pub item_id: PrefixedUlid,
    /// Stable idempotency / lookup key independent of retries.
    pub delivery_key: String,
    /// Pre-built egress request routed through [`EgressPort`].
    pub request: EgressRequest,
}

/// Terminal outcome returned by [`FencedDeliveryEngine::deliver`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryOutcome {
    /// Dispatched on this attempt and durably acknowledged.
    Delivered(DeliveryReceipt),
    /// Previously claimed item reconciled via `lookup_delivery_receipt` and acknowledged.
    Reconciled(DeliveryReceipt),
    /// Already acknowledged prior to this invocation (zero network I/O performed).
    AlreadyAcknowledged(DeliveryReceipt),
}

/// Short-transaction claim store backing [`FencedDeliveryEngine`].
pub trait DeliveryClaimStore: Send + Sync {
    /// Stage 1 (`Inspect`): reads the current durable delivery state for `(org_id, item_id)`.
    fn inspect<'a>(
        &'a self,
        org_id: &'a OrgId,
        item_id: &'a PrefixedUlid,
    ) -> BoxFuture<'a, Result<DeliveryState, ProblemDetails>>;

    /// Stage 2 (`Claim`): atomically transitions `Queued -> ClaimedAwaitingAck`.
    fn claim<'a>(
        &'a self,
        org_id: &'a OrgId,
        item_id: &'a PrefixedUlid,
        claim_token: &'a str,
        now_utc_ms: i64,
    ) -> BoxFuture<'a, Result<ClaimOutcome, ProblemDetails>>;

    /// Stage 4 (`Acknowledge`): durably persists the verified provider receipt.
    fn acknowledge<'a>(
        &'a self,
        org_id: &'a OrgId,
        item_id: &'a PrefixedUlid,
        receipt: &'a DeliveryReceipt,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>>;
}

/// Extracts and validates a provider receipt identifier from a 2xx [`EgressResponse`].
pub trait DeliveryReceiptExtractor: Send + Sync {
    /// Validates the egress response and returns a non-empty provider receipt ID.
    fn extract_receipt_id(&self, response: &EgressResponse) -> Result<String, ProblemDetails>;
}

/// Default receipt extractor reading `X-Delivery-Receipt-Id`, JSON `deliveryReceiptId`,
/// or falling back to a deterministic SHA-256 receipt fingerprint for 2xx responses.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultReceiptExtractor;

impl DeliveryReceiptExtractor for DefaultReceiptExtractor {
    fn extract_receipt_id(&self, response: &EgressResponse) -> Result<String, ProblemDetails> {
        if !(200..300).contains(&response.status_code) {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!(
                    "egress delivery failed with HTTP status {}",
                    response.status_code
                ),
            )
            .with_status(502));
        }
        if let Some((_, val)) = response
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("x-delivery-receipt-id"))
            && !val.trim().is_empty()
        {
            return Ok(val.trim().to_owned());
        }
        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&response.body_bytes)
            && let Some(id) = json
                .get("deliveryReceiptId")
                .and_then(serde_json::Value::as_str)
            && !id.trim().is_empty()
        {
            return Ok(id.trim().to_owned());
        }
        Ok(format!(
            "sha256:{}",
            hex::encode(Sha256::digest(&response.body_bytes))
        ))
    }
}

/// Crash-safe 4-stage delivery engine (`Inspect -> Claim -> Send/Lookup -> Acknowledge`).
pub struct FencedDeliveryEngine<'a, S, E = DefaultReceiptExtractor> {
    store: &'a S,
    egress: &'a dyn EgressPort,
    extractor: E,
}

impl<'a, S: DeliveryClaimStore> FencedDeliveryEngine<'a, S, DefaultReceiptExtractor> {
    /// Creates a delivery engine using [`DefaultReceiptExtractor`].
    #[must_use]
    pub fn new(store: &'a S, egress: &'a dyn EgressPort) -> Self {
        Self {
            store,
            egress,
            extractor: DefaultReceiptExtractor,
        }
    }
}

impl<'a, S: DeliveryClaimStore, E: DeliveryReceiptExtractor> FencedDeliveryEngine<'a, S, E> {
    /// Creates a delivery engine with a custom [`DeliveryReceiptExtractor`].
    #[must_use]
    pub fn with_extractor(store: &'a S, egress: &'a dyn EgressPort, extractor: E) -> Self {
        Self {
            store,
            egress,
            extractor,
        }
    }

    /// Executes `Inspect -> Claim -> Send/Lookup -> Acknowledge` for one work item.
    pub async fn deliver(
        &self,
        item: &FencedDeliveryItem,
        claim_token: &str,
        now_utc_ms: i64,
    ) -> Result<DeliveryOutcome, ProblemDetails> {
        if item.delivery_key.trim().is_empty() || claim_token.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "delivery_key and claim_token must be non-empty",
            )
            .with_status(422));
        }
        if item.request.org_id != item.org_id {
            return Err(ProblemDetails::from_code(
                "aifina.security.rls_violation",
                "egress request org_id does not match delivery item org_id",
            )
            .with_status(403));
        }

        // Stage 1: Inspect
        let should_send = match self.store.inspect(&item.org_id, &item.item_id).await? {
            DeliveryState::Acknowledged(receipt) => {
                return Ok(DeliveryOutcome::AlreadyAcknowledged(receipt));
            }
            DeliveryState::DeadLettered { reason } => {
                return Err(ProblemDetails::from_code(
                    "aifina.conflict.revision_mismatch",
                    format!("outbox item dead-lettered: {reason}"),
                )
                .with_status(409));
            }
            DeliveryState::ClaimedAwaitingAck { .. } => false,
            DeliveryState::Queued => {
                // Stage 2: Claim
                match self
                    .store
                    .claim(&item.org_id, &item.item_id, claim_token, now_utc_ms)
                    .await?
                {
                    ClaimOutcome::Acquired => true,
                    ClaimOutcome::AlreadyClaimed => false,
                    ClaimOutcome::AlreadyAcknowledged(receipt) => {
                        return Ok(DeliveryOutcome::AlreadyAcknowledged(receipt));
                    }
                }
            }
        };

        // Stage 3: Send OR Lookup (strictly outside any DB transaction)
        let response = if should_send {
            let mut req = item.request.clone();
            req.headers
                .entry("Idempotency-Key".to_owned())
                .or_insert_with(|| item.delivery_key.clone());
            self.egress.send_signed_or_pinned_request(&req).await?
        } else {
            self.egress
                .lookup_delivery_receipt(&item.org_id, &item.delivery_key)
                .await?
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.conflict.revision_mismatch",
                        "claimed outbox delivery awaiting gateway reconciliation; refusing duplicate send",
                    )
                    .with_status(409)
                })?
        };

        // Stage 4: Acknowledge
        let provider_receipt_id = self.extractor.extract_receipt_id(&response)?;
        let receipt = DeliveryReceipt {
            delivery_key: item.delivery_key.clone(),
            provider_receipt_id,
            status_code: response.status_code,
            response_sha256: hex::encode(Sha256::digest(&response.body_bytes)),
            acknowledged_at_utc_ms: now_utc_ms,
        };
        self.store
            .acknowledge(&item.org_id, &item.item_id, &receipt)
            .await?;

        if should_send {
            Ok(DeliveryOutcome::Delivered(receipt))
        } else {
            Ok(DeliveryOutcome::Reconciled(receipt))
        }
    }
}

/// Deterministic integer circuit breaker (`Closed -> Open -> HalfOpen`) with injected clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CircuitBreaker {
    failure_threshold: u32,
    open_window_ms: i64,
    consecutive_failures: u32,
    opened_until_utc_ms: Option<i64>,
}

impl CircuitBreaker {
    /// Creates a closed circuit breaker.
    #[must_use]
    pub fn new(failure_threshold: u32, open_window_ms: i64) -> Self {
        Self {
            failure_threshold: failure_threshold.max(1),
            open_window_ms: open_window_ms.max(1_000),
            consecutive_failures: 0,
            opened_until_utc_ms: None,
        }
    }

    /// Returns `Ok(())` if closed or half-open (`now_utc_ms >= opened_until_utc_ms`), else `503`.
    pub fn check_admitted(&self, now_utc_ms: i64) -> Result<(), ProblemDetails> {
        if let Some(until) = self.opened_until_utc_ms
            && now_utc_ms < until
        {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "outbound integration circuit breaker is open",
            )
            .with_status(503));
        }
        Ok(())
    }

    /// Resets failure count and closes the breaker after a successful probe or delivery.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.opened_until_utc_ms = None;
    }

    /// Records a transport failure and opens the breaker once `failure_threshold` is reached.
    pub fn record_failure(&mut self, now_utc_ms: i64) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= self.failure_threshold {
            self.opened_until_utc_ms = Some(now_utc_ms.saturating_add(self.open_window_ms));
        }
    }
}

/// Dual-DB helper: inspects `sys_outbox.status` for `(org_id, event_id)`.
pub async fn inspect_sys_outbox_status(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    event_id: &PrefixedUlid,
) -> Result<Option<String>, ProblemDetails> {
    let rows = tx
        .query_rows(
            "SELECT status FROM sys_outbox WHERE org_id = $1 AND event_id = $2",
            vec![
                SqlParam::from(org_id.as_str()),
                SqlParam::from(event_id.as_str()),
            ],
        )
        .await?;
    rows.first().map(|r| r.s("status")).transpose()
}

/// Dual-DB helper: atomically transitions `sys_outbox` from `'PENDING'` to `'DISPATCHING'`.
pub async fn claim_sys_outbox_row(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    event_id: &PrefixedUlid,
) -> Result<bool, ProblemDetails> {
    let lock_key = format!("integ:outbox:{}", event_id.as_str());
    tx.lock_entity(org_id.as_str(), &lock_key).await?;
    let updated = tx
        .execute(
            "UPDATE sys_outbox SET status = 'DISPATCHING' \
             WHERE org_id = $1 AND event_id = $2 AND status = 'PENDING'",
            vec![
                SqlParam::from(org_id.as_str()),
                SqlParam::from(event_id.as_str()),
            ],
        )
        .await?;
    Ok(updated == 1)
}

/// Dual-DB helper: transitions `sys_outbox` from `'DISPATCHING'` to `'SENT'`.
pub async fn acknowledge_sys_outbox_row(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    event_id: &PrefixedUlid,
) -> Result<bool, ProblemDetails> {
    let updated = tx
        .execute(
            "UPDATE sys_outbox SET status = 'SENT' \
             WHERE org_id = $1 AND event_id = $2 AND status = 'DISPATCHING'",
            vec![
                SqlParam::from(org_id.as_str()),
                SqlParam::from(event_id.as_str()),
            ],
        )
        .await?;
    Ok(updated == 1)
}
