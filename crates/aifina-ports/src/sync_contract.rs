//! Portal-ready Offline/Cloud synchronization envelope contract (`SyncEnvelopePort`).
//!
//! Pure Layer 0 traits and RFC 8785 JCS DTOs only (`0` Portal logic, `0` runtime/DB deps).

use std::collections::BTreeMap;

use aifina_core::{PrefixedUlid, ProblemDetails, TenantId};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

/// Replication durability and conflict-resolution class for synchronized entities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SyncClass {
    /// Append-only sealed ledger and WORM audit records (never mutated in place).
    ClassALedgerWorm,
    /// Primary business documents and transactional drafts.
    ClassBDocuments,
    /// Shared reference catalogs and master data.
    ClassCMasterData,
    /// Locally derived projections and caches (regenerable, never authoritative upstream).
    ClassDLocalDerived,
}

/// Per-tenant replication cursor anchored to genesis lineage and schema epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCursor {
    /// Tenant account identifier (`ten_...`).
    pub tenant_id: TenantId,
    /// Last durably applied monotonic per-tenant synchronization sequence.
    pub confirmed_sync_seq: i64,
    /// Immutable genesis identifier preventing cross-lineage replay after restore/fork.
    pub tenant_genesis_id: String,
    /// Monotonic schema compatibility epoch.
    pub schema_epoch: i64,
}

/// Lightweight server push/poll hint notifying clients of a newer sync head or policy epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPokeEvent {
    /// Tenant account identifier (`ten_...`).
    pub tenant_id: TenantId,
    /// Current highest committed synchronization sequence on the authority node.
    pub head_sync_seq: i64,
    /// Current tenant policy/authorization epoch.
    pub policy_epoch: i64,
}

/// Sparse delta record carrying forward-compatible `_unknown_fields` metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncDeltaEnvelope {
    /// Monotonic per-tenant synchronization sequence.
    pub sync_seq: i64,
    /// Replication class governing conflict and replay rules.
    pub sync_class: SyncClass,
    /// Logical entity or table identifier.
    pub entity_kind: String,
    /// Entity prefixed ULID.
    pub entity_id: PrefixedUlid,
    /// Monotonic entity row version (`>= 1`).
    pub row_version: i64,
    /// Canonical RFC 8785 JCS sparse delta payload.
    pub delta_jcs: String,
    /// Server commit timestamp in Unix epoch milliseconds.
    pub committed_at_utc_ms: i64,
    /// Forward-compatible sparse delta metadata preserved verbatim across older schema epochs.
    #[serde(
        rename = "_unknown_fields",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub unknown_fields: BTreeMap<String, String>,
}

/// Paginated delta-pull response batch returned by [`SyncEnvelopePort::pull_envelopes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPullBatch {
    /// Cursor reflecting the end of this batch.
    pub next_cursor: SyncCursor,
    /// Ordered sparse delta envelopes.
    pub envelopes: Vec<SyncDeltaEnvelope>,
    /// `true` when additional envelopes remain after `next_cursor`.
    pub has_more: bool,
}

/// Outbound batch of sparse deltas pushed to the authority node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPushBatch {
    /// Client's last confirmed cursor prior to this push.
    pub cursor: SyncCursor,
    /// Client idempotency key guarding against duplicate push application.
    pub idempotency_key: String,
    /// Ordered sparse delta envelopes to apply.
    pub envelopes: Vec<SyncDeltaEnvelope>,
}

/// Acknowledgement returned by [`SyncEnvelopePort::push_envelopes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPushAck {
    /// Updated authoritative cursor after push admission.
    pub confirmed_cursor: SyncCursor,
    /// Number of envelopes admitted in this batch.
    pub accepted_count: u64,
    /// `true` when the response was replayed from an existing idempotency receipt.
    pub replayed: bool,
}

/// Portal-ready bidirectional delta-envelope synchronization port (`0` Portal logic in Layer 0).
pub trait SyncEnvelopePort: Send + Sync {
    /// Pulls ordered sparse delta envelopes strictly after `cursor` filtered by `classes`.
    fn pull_envelopes<'a>(
        &'a self,
        cursor: &'a SyncCursor,
        classes: &'a [SyncClass],
        limit: u32,
    ) -> BoxFuture<'a, Result<SyncPullBatch, ProblemDetails>>;

    /// Pushes an idempotent batch of sparse delta envelopes to the authority node.
    fn push_envelopes<'a>(
        &'a self,
        batch: &'a SyncPushBatch,
    ) -> BoxFuture<'a, Result<SyncPushAck, ProblemDetails>>;

    /// Reads the latest lightweight [`SyncPokeEvent`] head for `tenant_id`.
    fn peek_head<'a>(
        &'a self,
        tenant_id: &'a TenantId,
    ) -> BoxFuture<'a, Result<SyncPokeEvent, ProblemDetails>>;
}

#[cfg(test)]
mod tests {
    use aifina_core::canonicalize_jcs_string;

    use super::*;

    #[test]
    fn sync_contracts_preserve_unknown_fields_and_roundtrip_jcs()
    -> Result<(), Box<dyn std::error::Error>> {
        let tenant_id = TenantId::parse("ten_01J00000000000000000000001")?;
        let cursor = SyncCursor {
            tenant_id: tenant_id.clone(),
            confirmed_sync_seq: 42,
            tenant_genesis_id: "gen_01J00000000000000000000001".to_owned(),
            schema_epoch: 3,
        };
        let poke = SyncPokeEvent {
            tenant_id,
            head_sync_seq: 45,
            policy_epoch: 7,
        };
        let env = SyncDeltaEnvelope {
            sync_seq: 43,
            sync_class: SyncClass::ClassALedgerWorm,
            entity_kind: "fin_journal_entry".to_owned(),
            entity_id: PrefixedUlid::parse("jrn_01J00000000000000000000001")?,
            row_version: 1,
            delta_jcs: r#"{"status":"POSTED"}"#.to_owned(),
            committed_at_utc_ms: 1_700_000_000_000,
            unknown_fields: BTreeMap::from([("futureFlag".to_owned(), "true".to_owned())]),
        };

        let env_jcs = canonicalize_jcs_string(&env)?;
        assert!(env_jcs.contains("\"_unknown_fields\""));
        assert!(env_jcs.contains("\"CLASS_A_LEDGER_WORM\""));
        let decoded: SyncDeltaEnvelope = serde_json::from_str(&env_jcs)?;
        assert_eq!(decoded, env);

        let cursor_jcs = canonicalize_jcs_string(&cursor)?;
        assert_eq!(serde_json::from_str::<SyncCursor>(&cursor_jcs)?, cursor);

        let poke_jcs = canonicalize_jcs_string(&poke)?;
        assert_eq!(serde_json::from_str::<SyncPokeEvent>(&poke_jcs)?, poke);
        Ok(())
    }
}
