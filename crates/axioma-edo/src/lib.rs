//! Universal jurisdiction-agnostic Electronic Document Interchange (EDO) core (`axioma-edo`).
//!
//! Enforces:
//! - `#![forbid(unsafe_code)]`, zero product names, zero country tokens
//! - Strict 2-short-TX sync protocol (`INV-NO-IO-IN-TX`) over [`aifina_ports::DualDbSqlTx`]
//! - Pluggable [`EdoOperatorPlugin`] & [`ReceiptCutoffPolicy`] registries
//! - Pure deterministic [`RoamingEnvelopePlanner`]
//! - WYSIWYS [`aifina_ports::SigningIntentEnvelope`] split-signature orchestrator with
//!   server-side [`aifina_ports::SignatureUpgradePort`] (`CAdES-BES` -> `CAdES-X Long Type 1`)
//! - Built-in air-gap [`OfflineZipPlugin`].

#![forbid(unsafe_code)]

pub mod adapters;
pub mod application;
pub mod domain;
pub mod ports;

pub use adapters::offline_zip::OfflineZipPlugin;
pub use application::signing::{
    CompleteSplitSignatureInput, PrepareIntentInput, SigningChallengeOrchestrator,
    SplitSignatureOutcome,
};
pub use application::sync_worker::{EdoRuntime, EdoSyncWorker};
pub use application::work_store::{
    CommitPullPageInput, DualDbEdoWorkStore, EdoWorkStore, MailboxRecord, StageOutboundInput,
    StoredEnvelopeSummary, commit_pull_page, ensure_mailbox_scope, list_envelopes,
    load_mailbox_cursor, stage_outbound_envelope, transition_envelope_state, upsert_mailbox,
};
pub use domain::{
    EdoCursor, EdoDeliveryEffect, EdoPullBatch, EnvelopeDirection, EnvelopeRef, EnvelopeState,
    Mailbox, MailboxConfig, MailboxId, OperatorCode, OperatorDispatchReceipt,
    OutboundDocumentPackage, PlannedEnvelope, PulledEnvelope, QueuedTechAck, ReceiptMode,
    RoamingEnvelopePlanner, RoutingPreflight, TechAckKind, TechAckPayload,
};
pub use ports::{
    DefaultStandardReceiptCutoff, EdoOperatorPlugin, EdoOperatorRegistry, EdoTransportCtx,
    EdoWorkChange, EdoWorkItem, ReceiptCutoffPolicy,
};

#[cfg(test)]
mod tests;
