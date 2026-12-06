//! Execution context (`TenantCtx`), `UnitOfWork`, and bounded monotonic `RingBuffer` for WS resume.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::problem::ProblemDetails;
use crate::ulid::{ActorId, CommandReceiptId, OrgId, SessionId, TenantId};

/// Kind of authenticated caller executing a command or query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    /// Interactive authenticated human user.
    Human,
    /// AI assistant or autonomous agent (subject to `ai_forbidden` barriers).
    Ai,
    /// First-party signed service seam.
    Service,
}

/// Verified server-derived tenant, organization, persona, and epoch context (never from JSON body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantCtx {
    /// Control-plane tenant ID.
    pub tenant_id: TenantId,
    /// Active organization ID.
    pub org_id: OrgId,
    /// Authenticated actor ID.
    pub actor_id: ActorId,
    /// Caller actor classification (`human`, `ai`, `service`).
    pub actor_kind: ActorKind,
    /// Active session ID.
    pub session_id: SessionId,
    /// Active persona role identifier (`|active_persona| == 1`).
    pub active_role_id: String,
    /// Monotonic RBAC/ABAC policy epoch.
    pub policy_epoch: u64,
    /// Monotonic partner staff revocation epoch.
    pub staff_epoch: u64,
    /// Per-request correlation ID (`cmd_...`).
    pub correlation_id: CommandReceiptId,
    /// Server-verified direction visibility scope (`""` = least-privilege none, `"*"` = all
    /// directions, or comma-separated `dir_...` IDs). Defaults fail-closed to `""`.
    #[serde(default)]
    pub visible_direction_ids: String,
    /// Whether the verified persona is permitted to access sensitive rows (`is_sensitive = true`).
    /// Defaults fail-closed to `false`.
    #[serde(default)]
    pub read_sensitive: bool,
}

/// Pure storage-agnostic unit-of-work transaction boundary (`0` SQL/runtime deps).
pub trait UnitOfWork: Send {
    /// Commits all pending mutations atomically.
    fn commit(self) -> Result<(), ProblemDetails>;

    /// Rolls back all pending mutations.
    fn rollback(self) -> Result<(), ProblemDetails>;
}

/// Result of attempting to resume a bounded [`RingBuffer`] from a client `last_event_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RingBufferResume<T> {
    /// All missed items after `last_event_id` were still present in the buffer.
    Resumed(Vec<T>),
    /// `last_event_id` was evicted or never seen; caller must emit `resync_required`.
    ResyncRequired,
}

/// Fixed-capacity monotonic event ring buffer used by `/ws/v1/intents` for `resume` / `resync_required`.
#[derive(Debug, Clone)]
pub struct RingBuffer<T> {
    capacity: usize,
    entries: VecDeque<(String, T)>,
}

impl<T: Clone> RingBuffer<T> {
    /// Creates a ring buffer with at least capacity 1.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            entries: VecDeque::with_capacity(cap),
        }
    }

    /// Pushes a new `(event_id, item)` pair, evicting the oldest entry when full.
    pub fn push(&mut self, event_id: String, item: T) {
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back((event_id, item));
    }

    /// Returns current number of buffered entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true if no entries are buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Attempts to replay all events strictly after `last_event_id`.
    /// Returns [`RingBufferResume::ResyncRequired`] if `last_event_id` is no longer in the ring.
    #[must_use]
    pub fn resume_after(&self, last_event_id: &str) -> RingBufferResume<T> {
        let Some(pos) = self.entries.iter().position(|(id, _)| id == last_event_id) else {
            return RingBufferResume::ResyncRequired;
        };
        let missed = self
            .entries
            .iter()
            .skip(pos + 1)
            .map(|(_, item)| item.clone())
            .collect();
        RingBufferResume::Resumed(missed)
    }
}
