//! CQRS command/query ports, Studio `UiSchemaProvider`, and `OutboxPort` (`v2/01 §5`).

use aifina_core::{CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, TenantCtx};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::BoxFuture;

/// Mutating command envelope dispatched through [`CommandBus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandEnvelope {
    /// Canonical command identifier (e.g. `"ledger.post_manual_memo"`).
    pub command_key: String,
    /// Client-supplied `Idempotency-Key` (`16..=128` printable ASCII).
    pub idempotency_key: String,
    /// Validated command payload JSON (boundary-free: zero `org_id`/`tenant_id`/`actor_id`).
    pub payload: Value,
}

/// Deterministic command execution receipt returned by [`CommandBus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandReceipt {
    /// Persisted `cmd_receipt` identifier (`cmd_...`).
    pub cmd_receipt_id: CommandReceiptId,
    /// HTTP status code associated with the result (`200` / `201`).
    pub status_code: u16,
    /// Canonical result data JSON object.
    pub data: Value,
    /// Whether this response was served from an already-completed idempotency record.
    pub idempotency_replayed: bool,
}

/// Write-side CQRS command bus (`0` HTTP/SQL/Tokio dependencies).
pub trait CommandBus: Send + Sync {
    /// Dispatches a validated mutating command within `ctx`.
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>>;
}

/// Read-side semantic analytical query request (`SemanticQuery`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryRequest {
    /// Logical view or report identifier (e.g. `"ledger.entries"`, `"org.current"`).
    pub view_key: String,
    /// Structured query filter parameters.
    pub filters: Value,
    /// Optional keyset pagination cursor.
    pub cursor: Option<String>,
    /// Maximum rows requested (enforced by query cost guard).
    pub limit: u32,
}

/// Paginated read-side query response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryPage {
    /// Result payload rows or document object.
    pub data: Value,
    /// Optional next keyset pagination cursor.
    pub next_cursor: Option<String>,
}

/// Read-side CQRS semantic query port (`0` HTTP/SQL/Tokio dependencies).
pub trait SemanticQuery: Send + Sync {
    /// Executes a read-only analytical or operational query within `ctx`.
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>>;
}

/// Renderer-agnostic Managed Forms 2.0 UI schema document served by `aifina-studio`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSchemaDocument {
    /// Unique form or view identifier.
    pub form_key: String,
    /// Monotonic schema version.
    pub version: u64,
    /// Canonical RFC 8785 JCS SHA-256 digest of `schema_json`.
    pub schema_sha256: String,
    /// Declarative `UiSchemaV2` JSON document rendered identically by Flutter and React 19.
    pub schema_json: Value,
}

/// Port providing renderer-agnostic Managed Forms 2.0 schemas.
pub trait UiSchemaProvider: Send + Sync {
    /// Resolves the active UI schema for `form_key` inside `ctx`.
    fn get_ui_schema<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        form_key: &'a str,
    ) -> BoxFuture<'a, Result<UiSchemaDocument, ProblemDetails>>;
}

/// Transactional Outbox event published atomically with business state mutations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxEvent {
    /// Monotonic event identifier (`cmd_...` or domain prefixed ULID).
    pub event_id: PrefixedUlid,
    /// Owning organization identifier (`org_...`).
    pub org_id: OrgId,
    /// Event topic / routing key (e.g. `"edo.envelope_received"`).
    pub topic: String,
    /// Canonical RFC 8785 JCS JSON payload string.
    pub payload_jcs: String,
    /// Event creation timestamp in Unix epoch milliseconds.
    pub occurred_at_utc_ms: i64,
}

/// Port for appending immutable events to the transactional outbox.
pub trait OutboxPort: Send + Sync {
    /// Enqueues an outbox event within the active organization boundary.
    fn enqueue_event<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: OutboxEvent,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>>;
}
