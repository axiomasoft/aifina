//! Canonical versioned kernel domain events emitted atomically into the transactional outbox
//! (`sdk_outbox`) in the same DB transaction as business state changes.

use std::collections::BTreeMap;

use erp_sdk_core::{EventEnvelope, EventId, EventKind, EventMetadata, ProblemDetails, TenantCtx};
use serde_json::Value;

/// Document created event topic.
pub const EVT_DOC_CREATED: &str = "doc.created";
/// Document updated event topic.
pub const EVT_DOC_UPDATED: &str = "doc.updated";
/// Document posted event topic.
pub const EVT_DOC_POSTED: &str = "doc.posted";
/// Document reversed/unposted event topic.
pub const EVT_DOC_REVERSED: &str = "doc.reversed";
/// Ledger journal posted event topic.
pub const EVT_LEDGER_JOURNAL_POSTED: &str = "ledger.journal.posted";
/// Ledger journal reversed event topic.
pub const EVT_LEDGER_JOURNAL_REVERSED: &str = "ledger.journal.reversed";
/// Accounting period closed event topic.
pub const EVT_LEDGER_PERIOD_CLOSED: &str = "ledger.period.closed";
/// Accounting period reopened event topic.
pub const EVT_LEDGER_PERIOD_REOPENED: &str = "ledger.period.reopened";
/// Party created event topic.
pub const EVT_PARTY_CREATED: &str = "party.created";
/// Party updated event topic.
pub const EVT_PARTY_UPDATED: &str = "party.updated";
/// Register movement recorded event topic.
pub const EVT_REGISTER_MOVEMENT_RECORDED: &str = "register.movement.recorded";
/// Treasury payment requested event topic.
pub const EVT_TREASURY_PAYMENT_REQUESTED: &str = "treasury.payment.requested";
/// Treasury payment approved event topic.
pub const EVT_TREASURY_PAYMENT_APPROVED: &str = "treasury.payment.approved";
/// Treasury payment settled event topic.
pub const EVT_TREASURY_PAYMENT_SETTLED: &str = "treasury.payment.settled";
/// Tax return compiled event topic.
pub const EVT_TAX_RETURN_COMPILED: &str = "tax.return.compiled";
/// Tax regime changed event topic.
pub const EVT_TAX_REGIME_CHANGED: &str = "tax.regime.changed";
/// Policy epoch bumped event topic.
pub const EVT_AUTHZ_POLICY_EPOCH_BUMPED: &str = "authz.policy_epoch.bumped";

/// All canonical kernel event types emitted by `aifina`.
pub const ALL_KERNEL_EVENT_TYPES: &[&str] = &[
    EVT_DOC_CREATED,
    EVT_DOC_UPDATED,
    EVT_DOC_POSTED,
    EVT_DOC_REVERSED,
    EVT_LEDGER_JOURNAL_POSTED,
    EVT_LEDGER_JOURNAL_REVERSED,
    EVT_LEDGER_PERIOD_CLOSED,
    EVT_LEDGER_PERIOD_REOPENED,
    EVT_PARTY_CREATED,
    EVT_PARTY_UPDATED,
    EVT_REGISTER_MOVEMENT_RECORDED,
    EVT_TREASURY_PAYMENT_REQUESTED,
    EVT_TREASURY_PAYMENT_APPROVED,
    EVT_TREASURY_PAYMENT_SETTLED,
    EVT_TAX_RETURN_COMPILED,
    EVT_TAX_REGIME_CHANGED,
    EVT_AUTHZ_POLICY_EPOCH_BUMPED,
];

/// Builds a versioned [`EventEnvelope`] inheriting full tenant/org/actor/correlation metadata
/// from `ctx`.
pub fn build_kernel_event(
    ctx: &TenantCtx,
    event_type: &str,
    idempotency_key: impl Into<String>,
    payload: &Value,
) -> Result<EventEnvelope, ProblemDetails> {
    let meta = EventMetadata {
        event_id: EventId::generate(),
        event_type: event_type.to_owned(),
        schema_version: 1,
        kind: EventKind::Integration,
        tenant_id: ctx.tenant_id.clone(),
        org_id: ctx.org_id.clone(),
        actor_id: ctx.actor_id.clone(),
        actor_kind: ctx.actor_kind,
        correlation_id: ctx.correlation_id.clone(),
        causation_id: None,
        idempotency_key: Some(idempotency_key.into()),
        occurred_at_utc_ms: jiff::Timestamp::now().as_millisecond(),
        producer: "aifina.kernel".to_owned(),
        partition_key: Some(ctx.org_id.as_str().to_owned()),
        policy_epoch: ctx.policy_epoch,
        headers: BTreeMap::new(),
    };
    EventEnvelope::new_from_typed(meta, payload)
}
