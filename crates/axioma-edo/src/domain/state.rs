//! Universal EDO envelope direction and lifecycle state machine (`0` I/O).

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use crate::domain::invalid;

/// Direction of an EDO envelope relative to the owning organization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EnvelopeDirection {
    /// Received from an external counterparty via an operator mailbox.
    Inbound,
    /// Created locally and transmitted outbound to a counterparty.
    Outbound,
}

impl EnvelopeDirection {
    /// Returns the SQL `CHECK`-compatible representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbound => "INBOUND",
            Self::Outbound => "OUTBOUND",
        }
    }
}

/// Universal EDO envelope lifecycle state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EnvelopeState {
    /// Local unsigned/unsubmitted draft.
    Draft,
    /// Staged in outbox inside TX 1.
    Queued,
    /// Claimed for async dispatch in TX 2a.
    Claimed,
    /// Transmitted to operator and confirmed in TX 2b.
    Sent,
    /// Network timeout/crash during dispatch; requires idempotent receipt lookup.
    ReconcileUnknown,
    /// Confirmed not delivered; eligible for retry.
    FailedRetryable,
    /// Operator confirmed receipt into transport network.
    DeliveredOperator,
    /// Counterparty issued technological delivery receipt.
    CounterpartyReceived,
    /// Counterparty formally signed and accepted the document.
    Accepted,
    /// Counterparty requested clarification.
    ClarificationRequested,
    /// Counterparty formally rejected the document.
    Rejected,
    /// Inbound document pulled and persisted to WORM custody.
    InReceivedRaw,
    /// Operator quarantined or permanently deleted entity (`410` / malware hold).
    QuarantinedByOperator,
    /// Inbound envelope held due to mandate or signature verification failure.
    MandateHold,
    /// Verified inbound envelope published as a canonical fact to vertical consumers.
    RoutedToConsumers,
}

impl EnvelopeState {
    /// Returns the canonical uppercase SQL state label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::Queued => "QUEUED",
            Self::Claimed => "CLAIMED",
            Self::Sent => "SENT",
            Self::ReconcileUnknown => "RECONCILE_UNKNOWN",
            Self::FailedRetryable => "FAILED_RETRYABLE",
            Self::DeliveredOperator => "DELIVERED_OPERATOR",
            Self::CounterpartyReceived => "COUNTERPARTY_RECEIVED",
            Self::Accepted => "ACCEPTED",
            Self::ClarificationRequested => "CLARIFICATION_REQUESTED",
            Self::Rejected => "REJECTED",
            Self::InReceivedRaw => "IN_RECEIVED_RAW",
            Self::QuarantinedByOperator => "QUARANTINED_BY_OPERATOR",
            Self::MandateHold => "MANDATE_HOLD",
            Self::RoutedToConsumers => "ROUTED_TO_CONSUMERS",
        }
    }

    /// Parses a canonical SQL state string into [`EnvelopeState`].
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "DRAFT" => Ok(Self::Draft),
            "QUEUED" => Ok(Self::Queued),
            "CLAIMED" => Ok(Self::Claimed),
            "SENT" => Ok(Self::Sent),
            "RECONCILE_UNKNOWN" => Ok(Self::ReconcileUnknown),
            "FAILED_RETRYABLE" => Ok(Self::FailedRetryable),
            "DELIVERED_OPERATOR" => Ok(Self::DeliveredOperator),
            "COUNTERPARTY_RECEIVED" => Ok(Self::CounterpartyReceived),
            "ACCEPTED" => Ok(Self::Accepted),
            "CLARIFICATION_REQUESTED" => Ok(Self::ClarificationRequested),
            "REJECTED" => Ok(Self::Rejected),
            "IN_RECEIVED_RAW" => Ok(Self::InReceivedRaw),
            "QUARANTINED_BY_OPERATOR" => Ok(Self::QuarantinedByOperator),
            "MANDATE_HOLD" => Ok(Self::MandateHold),
            "ROUTED_TO_CONSUMERS" => Ok(Self::RoutedToConsumers),
            other => Err(invalid(format!("unknown envelope state `{other}`"))),
        }
    }

    /// Returns `true` iff transitioning from `self` to `next` is valid in the EDO FSM.
    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Draft, Self::Queued)
                | (Self::Queued | Self::FailedRetryable, Self::Claimed)
                | (
                    Self::Claimed,
                    Self::Sent | Self::ReconcileUnknown | Self::FailedRetryable
                )
                | (Self::ReconcileUnknown, Self::Sent | Self::FailedRetryable)
                | (Self::Sent, Self::DeliveredOperator)
                | (Self::DeliveredOperator, Self::CounterpartyReceived)
                | (
                    Self::CounterpartyReceived,
                    Self::Accepted | Self::ClarificationRequested | Self::Rejected
                )
                | (
                    Self::InReceivedRaw,
                    Self::MandateHold | Self::RoutedToConsumers
                )
                | (Self::MandateHold, Self::RoutedToConsumers | Self::Rejected)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_state_fsm_enforces_valid_transitions() -> Result<(), Box<dyn std::error::Error>> {
        assert!(EnvelopeState::Draft.can_transition_to(EnvelopeState::Queued));
        assert!(EnvelopeState::Queued.can_transition_to(EnvelopeState::Claimed));
        assert!(EnvelopeState::Claimed.can_transition_to(EnvelopeState::ReconcileUnknown));
        assert!(EnvelopeState::ReconcileUnknown.can_transition_to(EnvelopeState::Sent));
        assert!(EnvelopeState::InReceivedRaw.can_transition_to(EnvelopeState::RoutedToConsumers));
        assert!(!EnvelopeState::Draft.can_transition_to(EnvelopeState::Accepted));
        assert!(!EnvelopeState::QuarantinedByOperator.can_transition_to(EnvelopeState::Accepted));
        assert_eq!(
            EnvelopeState::parse(EnvelopeState::CounterpartyReceived.as_str())?,
            EnvelopeState::CounterpartyReceived
        );
        Ok(())
    }
}
