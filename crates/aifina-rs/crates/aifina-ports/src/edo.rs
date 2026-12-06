//! Port 3: Multi-operator EDO & GIS EPD port (`EdoProviderPort`).

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::{BoxFuture, HumanActorProof};

/// EDO operator box identifier (e.g. Diadoc boxId or SBIS org box).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EdoBoxId(pub String);

/// Universal Message (УС) codes per DualReceiptUntilCutoff policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UniversalMessageCode {
    /// УС 1999: Technological receipt confirmation.
    Us1999,
    /// УС 2007: MChD 003 hold / rejection upon verified cryptographic violation.
    Us2007MchdHold,
    /// УС 2999: Clarification request.
    Us2999Clarify,
    /// УС 3999: Rejection.
    Us3999Reject,
}

/// Counterparty routing and roaming preflight result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CounterpartyRoutingInfo {
    /// Participant identifier (`2BM-...`, `2BE-...`).
    pub counterparty_participant_id: String,
    /// EDO operator code (`diadoc`, `sbis`, `taxcom`).
    pub operator_code: String,
    /// `true` if counterparty is on a different EDO operator.
    pub is_roaming: bool,
    /// Roaming law: 1 legal УПД/УКД == 1 transport envelope.
    pub roaming_requires_single_document_per_envelope: bool,
}

/// Lossless sync cursor for Diadoc V8 (`afterIndexKey`) or SBIS 4-tuple.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdoSyncCursor {
    /// Opaque operator cursor token.
    pub cursor_token: String,
    /// Overlap window in seconds for lossless polling (default 60s).
    pub overlap_window_seconds: u32,
}

/// Single event from an EDO operator event feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdoEventItem {
    /// Operator event identifier.
    pub event_id: String,
    /// Operator message identifier.
    pub message_id: String,
    /// Document/entity identifier within the message.
    pub entity_id: String,
    /// Normalized event type.
    pub event_type: String,
    /// Event timestamp in Unix epoch seconds.
    pub occurred_at_epoch_seconds: i64,
    /// Canonical RFC 8785 JCS JSON metadata.
    pub payload_jcs: String,
}

/// Batch of EDO events with next cursor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdoEventBatch {
    /// Pulled events.
    pub events: Vec<EdoEventItem>,
    /// Cursor to persist after custody replication succeeds.
    pub next_cursor: EdoSyncCursor,
    /// Whether more events are immediately available.
    pub has_more: bool,
}

/// Outbound formalized EDO package (seller/buyer title + detached signature).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboundEdoPackage {
    /// Sender EDO box identifier.
    pub sender_box_id: EdoBoxId,
    /// Recipient participant identifier.
    pub counterparty_participant_id: String,
    /// Formalized format code (e.g. `upd_5_03`, `ukd_5_02`).
    pub document_format_code: String,
    /// Formalized XML bytes.
    pub xml_bytes: Vec<u8>,
    /// Optional detached CAdES-BES/X signature bytes.
    pub detached_signature_bytes: Option<Vec<u8>>,
}

/// Reference to an existing EDO envelope for technological responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdoEnvelopeRef {
    /// EDO box identifier.
    pub box_id: EdoBoxId,
    /// Operator message identifier.
    pub message_id: String,
    /// Operator entity identifier.
    pub entity_id: String,
}

/// Receipt returned after dispatching an EDO envelope or universal message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdoDispatchReceipt {
    /// Assigned operator message identifier.
    pub message_id: String,
    /// Assigned operator entity identifier.
    pub entity_id: String,
    /// Dispatch timestamp in Unix epoch seconds.
    pub dispatched_at_epoch_seconds: i64,
    /// Whether DualReceiptUntilCutoff policy applied.
    pub dual_receipt_policy_applied: bool,
}

/// Port 3: Multi-operator EDO & GIS EPD port.
pub trait EdoProviderPort: Send + Sync {
    /// Preflights counterparty routing and roaming (`1 УПД/УКД == 1 envelope`).
    fn check_counterparty_routing<'a>(
        &'a self,
        org_id: &'a OrgId,
        sender_box_id: &'a EdoBoxId,
        counterparty_participant_id: &'a str,
    ) -> BoxFuture<'a, Result<CounterpartyRoutingInfo, ProblemDetails>>;

    /// Losslessly pulls new events using operator cursor (`V8` / SBIS 4-tuple).
    fn pull_new_events<'a>(
        &'a self,
        org_id: &'a OrgId,
        box_id: &'a EdoBoxId,
        cursor: &'a EdoSyncCursor,
        limit: u32,
    ) -> BoxFuture<'a, Result<EdoEventBatch, ProblemDetails>>;

    /// Sends a signed outbound formalized УПД/УКД title (`ai_forbidden = true`, requires [`HumanActorProof`]).
    fn send_signed_upd<'a>(
        &'a self,
        org_id: &'a OrgId,
        idempotency_id: &'a PrefixedUlid,
        human_proof: &'a HumanActorProof,
        package: &'a OutboundEdoPackage,
    ) -> BoxFuture<'a, Result<EdoDispatchReceipt, ProblemDetails>>;

    /// Sends a technological Universal Message (`1999`, `2007`, `2999`, `3999`).
    fn send_universal_message<'a>(
        &'a self,
        org_id: &'a OrgId,
        idempotency_id: &'a PrefixedUlid,
        target_envelope: &'a EdoEnvelopeRef,
        code: UniversalMessageCode,
        reason_text: Option<&'a str>,
    ) -> BoxFuture<'a, Result<EdoDispatchReceipt, ProblemDetails>>;
}
