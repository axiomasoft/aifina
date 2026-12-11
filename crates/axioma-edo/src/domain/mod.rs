//! Pure domain types, envelope FSM, and deterministic roaming envelope planner (`0` I/O).

pub mod state;

use std::path::PathBuf;

use aifina_core::{
    DocumentId, OrgId, PrefixedUlid, ProblemDetails, UlidError, canonicalize_jcs_string,
};
use aifina_ports::CustodyBlobRef;
use serde::{Deserialize, Serialize};

pub use state::{EnvelopeDirection, EnvelopeState};

/// Opaque operator identifier registered at the composition root (e.g. `"offline_zip"`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OperatorCode(pub String);

impl OperatorCode {
    /// Creates a normalized lowercase [`OperatorCode`], rejecting empty strings.
    pub fn parse(raw: impl AsRef<str>) -> Result<Self, ProblemDetails> {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            return Err(invalid("operator_code must not be empty"));
        }
        Ok(Self(trimmed.to_ascii_lowercase()))
    }

    /// Returns the normalized operator identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the canonical lowercase key for registry lookups.
    #[must_use]
    pub fn normalized(&self) -> String {
        self.0.trim().to_ascii_lowercase()
    }
}

/// Opaque per-operator mailbox identifier.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MailboxId(pub String);

impl MailboxId {
    /// Validates and constructs a non-empty [`MailboxId`].
    pub fn parse(raw: impl Into<String>) -> Result<Self, ProblemDetails> {
        let val = raw.into();
        if val.trim().is_empty() {
            return Err(invalid("mailbox_id must not be empty"));
        }
        Ok(Self(val))
    }

    /// Returns the raw mailbox identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Operator mailbox binding within an authenticated organization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mailbox {
    /// Registered operator code.
    pub operator_code: OperatorCode,
    /// Mailbox identifier at that operator.
    pub box_id: MailboxId,
}

/// Deployment-owned operator mailbox configuration (selected by authenticated org).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MailboxConfig {
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// Operator and mailbox identifier.
    pub mailbox: Mailbox,
    /// Trusted HTTPS operator endpoint origin (empty for local offline spools).
    pub endpoint: String,
    /// 64-char hex SPKI/certificate SHA-256 fingerprint enforced by controlled egress.
    pub tls_pin_sha256: String,
    /// Canonical JCS bootstrap cursor used before the first committed pull.
    pub initial_cursor: String,
    /// Optional local directory root for air-gap spool plugins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spool_dir: Option<PathBuf>,
}

/// Generic technical acknowledgement kind mapped by country plugins to wire codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum TechAckKind {
    /// Technological delivery receipt confirmation.
    DeliveryReceipt,
    /// Mandate or signature verification hold.
    MandateOrSignatureHold,
    /// Clarification / amendment request.
    ClarificationRequest,
    /// Formal rejection.
    Rejection,
    /// Informational message.
    Informational,
    /// Structured custom acknowledgement payload.
    StructuredCustom,
}

/// Jurisdiction/operator technological receipt policy mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum ReceiptMode {
    /// Emit both legacy signed receipt and modern universal technical acknowledgement.
    DualLegacyAndStandard,
    /// Emit only the standard universal technical acknowledgement.
    StandardOnly,
}

/// Counterparty routing and roaming preflight verdict returned by an operator plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingPreflight {
    /// Counterparty network participant identifier.
    pub counterparty_participant_id: String,
    /// Target operator code hosting the counterparty.
    pub operator_code: OperatorCode,
    /// `true` when sender and recipient belong to different EDO operators.
    pub is_roaming: bool,
    /// Maximum documents allowed inside a single transport envelope (`1` for strict roaming).
    pub max_documents_per_envelope: usize,
}

/// Lossless operator pull cursor with overlap window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdoCursor {
    /// Opaque canonical cursor token (typically RFC 8785 JCS JSON).
    pub cursor_token: String,
    /// Overlap window in seconds for lossless polling.
    pub overlap_window_seconds: u32,
}

/// External operator reference to an existing envelope entity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeRef {
    /// Operator mailbox identifier.
    pub box_id: MailboxId,
    /// Operator message identifier.
    pub message_id: String,
    /// Operator entity identifier within the message.
    pub entity_id: String,
}

/// Outbound signed document package handed to an [`crate::EdoOperatorPlugin`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundDocumentPackage {
    /// Sender mailbox identifier.
    pub sender_box_id: MailboxId,
    /// Counterparty participant identifier.
    pub counterparty_participant_id: String,
    /// Domain-neutral document format identifier.
    pub document_format_code: String,
    /// Exact immutable document payload bytes.
    pub payload_bytes: Vec<u8>,
    /// Detached cryptographic signature bytes over `payload_bytes`.
    pub detached_signature_bytes: Vec<u8>,
    /// Optional canonical JCS operator-specific metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_jcs: Option<String>,
}

/// Payload for an outbound technical acknowledgement.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TechAckPayload {
    /// Optional plugin-specific wire code override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_code: Option<String>,
    /// Optional human-readable reason or clarification note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_text: Option<String>,
    /// Optional custody references `[receipt_xml, detached_signature]` for dual-receipt mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_receipt_refs: Option<[CustodyBlobRef; 2]>,
    /// Optional pre-encoded acknowledgement XML/JSON body bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_bytes: Option<Vec<u8>>,
}

/// Receipt returned after an operator accepts an outbound document or acknowledgement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorDispatchReceipt {
    /// Assigned operator message identifier.
    pub message_id: String,
    /// Assigned operator entity identifier.
    pub entity_id: String,
    /// Dispatch timestamp in Unix epoch seconds.
    pub dispatched_at_epoch_seconds: i64,
    /// `true` iff dual legacy+standard receipt mode was applied.
    pub dual_receipt_policy_applied: bool,
}

/// Inbound envelope whose raw artifacts have already been replicated into WORM custody.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PulledEnvelope {
    /// Operator event identifier.
    pub event_id: String,
    /// Optional correlated local document identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<DocumentId>,
    /// Sender / counterparty participant identifier.
    pub counterparty_participant_id: String,
    /// Operator message identifier.
    pub message_id: String,
    /// Operator entity identifier.
    pub entity_id: String,
    /// Resulting envelope state (`InReceivedRaw` or `QuarantinedByOperator`).
    pub state: EnvelopeState,
    /// Durable WORM custody references written prior to returning this batch.
    pub custody_refs: Vec<CustodyBlobRef>,
    /// Event timestamp in Unix epoch seconds.
    pub occurred_at_epoch_seconds: i64,
    /// Optional canonical JCS metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_jcs: Option<String>,
}

/// Page of pulled envelopes with next cursor and continuation flag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdoPullBatch {
    /// Envelopes whose artifacts are already durable in custody.
    pub envelopes: Vec<PulledEnvelope>,
    /// Next cursor to persist atomically after custody replication.
    pub next_cursor: EdoCursor,
    /// `true` if another page is immediately available.
    pub has_more: bool,
}

/// Queued technical acknowledgement carried inside [`EdoDeliveryEffect`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedTechAck {
    /// Existing target envelope reference.
    pub target: EnvelopeRef,
    /// Generic acknowledgement kind.
    pub kind: TechAckKind,
    /// Acknowledgement payload and optional legacy receipt references.
    pub payload: TechAckPayload,
}

/// Persisted delivery work payload loaded in TX 1 before async egress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdoDeliveryEffect {
    /// Target mailbox.
    pub mailbox: Mailbox,
    /// When `Some`, dispatches a technical acknowledgement; when `None`, performs a cursor pull.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack: Option<QueuedTechAck>,
}

/// A planned outbound transport envelope with its own fresh local identity.
#[derive(Debug, PartialEq, Eq)]
pub struct PlannedEnvelope<'a> {
    /// Fresh local transport identity allocated by the caller.
    pub id: PrefixedUlid,
    /// Ordered documents carried inside this envelope.
    pub documents: &'a [DocumentId],
}

/// Pure deterministic envelope splitter respecting roaming and per-operator batch limits.
pub struct RoamingEnvelopePlanner;

impl RoamingEnvelopePlanner {
    /// Splits `documents` according to `route` without clock, I/O, or signer dependencies.
    ///
    /// Roaming routes or routes declaring `max_documents_per_envelope <= 1` strictly emit
    /// one document per transport envelope.
    pub fn plan_envelopes<'a>(
        route: &RoutingPreflight,
        documents: &'a [DocumentId],
        mut fresh_envelope_id: impl FnMut() -> Result<PrefixedUlid, UlidError>,
    ) -> Result<Vec<PlannedEnvelope<'a>>, UlidError> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        let capacity = if route.is_roaming || route.max_documents_per_envelope <= 1 {
            1
        } else {
            route.max_documents_per_envelope.min(documents.len())
        };
        documents
            .chunks(capacity)
            .map(|slice| {
                Ok(PlannedEnvelope {
                    id: fresh_envelope_id()?,
                    documents: slice,
                })
            })
            .collect()
    }
}

/// Constructs a 422 validation error scoped to `axioma.edo.invalid`.
#[must_use]
pub fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("axioma.edo.invalid", detail.to_string()).with_status(422)
}

/// Constructs a 502 upstream operator error scoped to `axioma.edo.upstream`.
#[must_use]
pub fn upstream(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("axioma.edo.upstream", detail.to_string()).with_status(502)
}

/// Constructs a 409 conflict error scoped to `axioma.edo.conflict`.
#[must_use]
pub fn conflict(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("axioma.edo.conflict", detail.to_string()).with_status(409)
}

/// Serializes `value` as canonical RFC 8785 JCS text.
pub fn jcs<T: Serialize>(value: &T) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(value).map_err(invalid)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn roaming_planner_splits_one_doc_per_envelope_and_batches_local()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut route = RoutingPreflight {
            counterparty_participant_id: "part-002".to_owned(),
            operator_code: OperatorCode::parse("op_beta")?,
            is_roaming: true,
            max_documents_per_envelope: 10,
        };
        let docs = [1, 2, 3].map(|i| DocumentId::from_parts(0, 0, i));
        let mut seq = 0_u64;
        let mut fresh = || {
            seq += 1;
            PrefixedUlid::from_parts("env", 0, 0, seq)
        };

        let roaming_plan = RoamingEnvelopePlanner::plan_envelopes(&route, &docs, &mut fresh)?;
        assert_eq!(roaming_plan.len(), 3);
        assert_eq!(
            roaming_plan
                .iter()
                .map(|p| &p.id)
                .collect::<BTreeSet<_>>()
                .len(),
            3
        );
        for (env, doc) in roaming_plan.iter().zip(&docs) {
            assert_eq!(env.documents, std::slice::from_ref(doc));
        }

        route.is_roaming = false;
        route.max_documents_per_envelope = 2;
        let local_plan = RoamingEnvelopePlanner::plan_envelopes(&route, &docs, &mut fresh)?;
        assert_eq!(local_plan.len(), 2);
        assert_eq!(local_plan[0].documents, &docs[..2]);
        assert_eq!(local_plan[1].documents, &docs[2..]);

        assert!(RoamingEnvelopePlanner::plan_envelopes(&route, &[], &mut fresh)?.is_empty());
        Ok(())
    }
}
