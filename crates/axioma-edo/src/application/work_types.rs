//! Data transfer structs and [`SqlRow`] decoders for [`crate::application::work_store`].

use aifina_core::{DocumentId, PrefixedUlid, ProblemDetails};
use aifina_ports::{CustodyBlobRef, SqlRow};
use serde::{Deserialize, Serialize};

use crate::domain::{
    EdoDeliveryEffect, EnvelopeState, Mailbox, MailboxId, OperatorCode, PulledEnvelope, invalid,
};

/// Persisted mailbox record read from `edo_mailbox`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxRecord {
    /// Mailbox prefixed ULID (`mbx_...`).
    pub id: PrefixedUlid,
    /// Normalized operator code.
    pub operator_code: OperatorCode,
    /// Operator-assigned mailbox identifier.
    pub box_id: MailboxId,
    /// Optional configured HTTPS endpoint URI.
    pub endpoint_uri: Option<String>,
    /// Last committed canonical JCS cursor token.
    pub cursor_jcs: Option<String>,
    /// Overlap window in seconds.
    pub overlap_window_seconds: i64,
    /// Mailbox status (`ACTIVE` / `PAUSED` / `DISABLED`).
    pub status: String,
}

/// Projection of an envelope stored in `edo_envelope`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredEnvelopeSummary {
    /// Envelope prefixed ULID (`env_...`).
    pub id: PrefixedUlid,
    /// Owning mailbox ULID.
    pub mailbox_id: PrefixedUlid,
    /// Normalized operator code.
    pub operator_code: OperatorCode,
    /// Operator mailbox identifier.
    pub box_id: MailboxId,
    /// Optional local business document ID.
    pub document_id: Option<DocumentId>,
    /// Direction (`INBOUND` / `OUTBOUND`).
    pub direction: String,
    /// Counterparty participant identifier.
    pub counterparty_participant_id: String,
    /// Optional operator message ID.
    pub message_id: Option<String>,
    /// Optional operator entity ID.
    pub entity_id: Option<String>,
    /// Current lifecycle state.
    pub state: EnvelopeState,
    /// Durable WORM custody references.
    pub custody_refs: Vec<CustodyBlobRef>,
    /// Last update timestamp in Unix epoch milliseconds.
    pub updated_at_ms: i64,
}

/// Input for staging an outbound EDO envelope + `sync_outbox` work record in TX 1.
#[derive(Clone, Debug)]
pub struct StageOutboundInput<'a> {
    /// Target mailbox.
    pub mailbox: &'a Mailbox,
    /// Optional local document ID.
    pub document_id: Option<&'a DocumentId>,
    /// Counterparty participant ID.
    pub counterparty_participant_id: &'a str,
    /// Custody references for the immutable payload & detached signature.
    pub custody_refs: &'a [CustodyBlobRef],
    /// Unique idempotency key for the `sync_outbox` delivery item.
    pub delivery_key: &'a str,
    /// Delivery effect persisted in `sync_outbox`.
    pub effect: &'a EdoDeliveryEffect,
    /// Timestamp in Unix epoch milliseconds.
    pub now_ms: i64,
}

/// Input for TX 2 atomic commit of a pulled event page.
#[derive(Clone, Debug)]
pub struct CommitPullPageInput<'a> {
    /// Target mailbox.
    pub mailbox: &'a Mailbox,
    /// Cursor observed during TX 1 (`CAS` precondition when `next_cursor` is `Some`).
    pub expected_cursor: Option<&'a str>,
    /// Next cursor to persist atomically with pulled envelopes.
    pub next_cursor: Option<&'a str>,
    /// Envelopes whose artifacts are already replicated into WORM custody.
    pub envelopes: &'a [PulledEnvelope],
    /// Commit timestamp in Unix epoch milliseconds.
    pub now_ms: i64,
}

pub(crate) fn decode_mailbox_row(row: &SqlRow) -> Result<MailboxRecord, ProblemDetails> {
    Ok(MailboxRecord {
        id: PrefixedUlid::parse(&row.s("id")?).map_err(invalid)?,
        operator_code: OperatorCode::parse(row.s("operator_code")?)?,
        box_id: MailboxId::parse(row.s("box_id")?)?,
        endpoint_uri: row.os("endpoint_uri")?,
        cursor_jcs: row.os("cursor_jcs")?,
        overlap_window_seconds: row.i("overlap_window_seconds")?,
        status: row.s("status")?,
    })
}

pub(crate) fn decode_envelope_row(row: &SqlRow) -> Result<StoredEnvelopeSummary, ProblemDetails> {
    let doc_id = row
        .os("document_id")?
        .filter(|s| !s.is_empty())
        .map(|s| DocumentId::parse(&s))
        .transpose()
        .map_err(invalid)?;
    let custody_refs: Vec<CustodyBlobRef> =
        serde_json::from_str(&row.s("custody_refs_jcs")?).map_err(invalid)?;
    Ok(StoredEnvelopeSummary {
        id: PrefixedUlid::parse(&row.s("id")?).map_err(invalid)?,
        mailbox_id: PrefixedUlid::parse(&row.s("mailbox_id")?).map_err(invalid)?,
        operator_code: OperatorCode::parse(row.s("operator_code")?)?,
        box_id: MailboxId::parse(row.s("box_id")?)?,
        document_id: doc_id,
        direction: row.s("direction")?,
        counterparty_participant_id: row.s("counterparty_participant_id")?,
        message_id: row.os("message_id")?,
        entity_id: row.os("entity_id")?,
        state: EnvelopeState::parse(&row.s("state")?)?,
        custody_refs,
        updated_at_ms: row.i("updated_at_ms")?,
    })
}
