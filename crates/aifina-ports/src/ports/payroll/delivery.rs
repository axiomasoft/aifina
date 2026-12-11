//! Durable EFS-1 claim and gateway acknowledgement used across the IO boundary.

use crate::BoxFuture;
use aifina_core::{PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

/// Host-attested EFS-1 egress delivery confirmation returned by the configured egress gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Efs1DeliveryConfirmation {
    /// Delivery receipt ID returned by SFR egress gateway.
    pub delivery_receipt_id: String,
    /// Host HMAC-SHA256 attestation over `(org_id, efs1_id, xml_vaulter_ref, delivery_receipt_id)`.
    pub delivery_attestation_hmac: String,
}

/// Result of reserving an eligible outbox row with a short committed transaction.
pub enum Efs1DeliveryClaim {
    /// This caller acquired the only permission to send.
    Acquired,
    /// Reuse a previous confirmed delivery after interruption before business commit.
    Confirmed(Efs1DeliveryConfirmation),
    /// A matching command already claimed this event and awaits proof of delivery.
    AwaitingAcknowledgement,
}

impl Efs1DeliveryClaim {
    /// The event is unavailable, owned by another request, or awaiting reconciliation.
    pub fn conflict() -> ProblemDetails {
        ProblemDetails::from_code("aifina.payroll.efs1_delivery_conflict", "Submission unavailable or already claimed. Reconcile an unacknowledged delivery with the gateway before retrying.").with_status(409)
    }

    /// Resolve a competing claim. Only a matching, acknowledged submission can be resumed.
    pub fn from_existing(ack: Option<Option<String>>) -> Result<Self, ProblemDetails> {
        let Some(json) = ack.ok_or_else(Self::conflict)? else {
            return Ok(Self::AwaitingAcknowledgement);
        };
        serde_json::from_str(&json)
            .map(Self::Confirmed)
            .map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.payroll.invalid_delivery_evidence",
                    "Malformed persisted delivery acknowledgement",
                )
                .with_status(500)
            })
    }
}

/// Short, committed storage operations surrounding external EFS-1 delivery.
/// The implementation binds organization, actor and command idempotency key.
pub trait Efs1DeliveryClaims: Send + Sync {
    /// Reserve a QUEUED event or recover an acknowledgement for this submission.
    fn claim<'a>(
        &'a self,
        event: &'a PrefixedUlid,
        container: &'a str,
    ) -> BoxFuture<'a, Result<Efs1DeliveryClaim, ProblemDetails>>;

    /// Record the verified acknowledgement before proceeding to the business transaction.
    fn acknowledge<'a>(
        &'a self,
        event: &'a PrefixedUlid,
        container: &'a str,
        ack: &'a Efs1DeliveryConfirmation,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>>;
}
