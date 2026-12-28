//! Two-step ticketed WebSocket `/ws/v1/intents` (`S03.01 §5`, `P1.5 §3.5`):
//! - 32-byte single-use ticket (`TTL = 30s`) issued via `POST /api/v1/personas/ws-ticket`
//! - Query `?token`/`?ticket` rejected with `400` BEFORE upgrade
//! - Upgrade requires `Sec-WebSocket-Protocol: aifina.intents.v1, ticket.<b64url>`
//! - Response header strictly `Sec-WebSocket-Protocol: aifina.intents.v1` (ZERO `ticket.*` echo!)
//! - `orgId` channel isolation -> immediate close `1008`
//! - `resume` / `resync_required` backed by `aifina_core::RingBuffer`
//! - Instant close `4001` upon `staff_epoch` bump; `1001 Going Away` on `GracefulShutdown`.

mod upgrade;
pub use upgrade::handle_ws_intents_upgrade;

mod session;
use session::drive_ws_session;

pub mod partner_watch;

pub use partner_watch::{
    WS_MAX_CLOSE_BUDGET_MS, WS_SIGNAL_LOSS_DEADLINE_MS, WsPartnerMandate, WsRaceBarriers,
    WsRevocationContext,
};

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use axum::http::{HeaderMap, HeaderValue, Response, Uri};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use aifina_core::{
    ActorId, CommandReceiptId, OrgId, ProblemDetails, RingBuffer, RingBufferResume, SessionId,
    canonicalize_jcs_string,
};
use partner_watch::{is_session_revoked_live, wait_until_session_revoked};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::wire::jcs_problem_response;

/// Canonical WebSocket subprotocol echoed in the 101 Switching Protocols response.
pub const WS_INTENTS_SUBPROTOCOL: &str = "aifina.intents.v1";
/// Single-use WS ticket time-to-live (`30 s`).
pub const WS_TICKET_TTL_SECONDS: i64 = 30;
/// Close code for instant revocation on `staff_epoch` bump.
pub const WS_CLOSE_STAFF_EPOCH_REVOKED: u16 = 4001;
/// RFC 6455 close code for Policy Violation (`orgId` isolation breach).
pub const WS_CLOSE_POLICY_VIOLATION: u16 = 1008;
/// RFC 6455 close code for Graceful Shutdown (`Going Away`).
pub const WS_CLOSE_GOING_AWAY: u16 = 1001;

/// Bound ticket metadata stored for single-use redemption.
#[derive(Debug, Clone)]
pub struct WsTicketRecord {
    studio_scope: Option<(String, bool)>,
    /// Owning organization ID (`org_...`).
    pub org_id: OrgId,
    /// Authenticated actor ID (`usr_...`).
    pub actor_id: ActorId,
    /// Active session ID (`ses_...`).
    pub session_id: SessionId,
    /// `staff_epoch` captured when ticket was issued.
    pub staff_epoch: u64,
    /// Ticket expiration Unix epoch seconds (bounded by `assertion.expires_at` when present).
    pub expires_at_epoch_secs: i64,
    /// Optional partner mandate / lane epochs bound at ticket issuance (`P2.7`).
    pub partner_mandate: Option<WsPartnerMandate>,
    /// Optional distributed `(policy_epoch, staff_epoch)` pairs bound at ticket issuance.
    pub distributed_epochs: Option<(aifina_store_pg::EpochPair, aifina_store_pg::EpochPair)>,
}

/// Live intent event stored in [`RingBuffer`] and fanned out to org-scoped WS subscribers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentEvent {
    /// Monotonic event sequence number.
    pub seq: u64,
    /// Prefixed ULID event identifier (`cmd_...`).
    pub event_id: String,
    /// Owning organization ID (`org_...`).
    pub org_id: String,
    /// Channel topic (e.g. `"org.org_01J....inbox"`).
    pub channel: String,
    /// Intent event type (e.g. `"doc.pdf_ready"`).
    pub intent_type: String,
    /// Structured JSON payload.
    pub payload: serde_json::Value,
}

/// Internal broadcast signal for instant WS termination on `staff_epoch` bump.
#[derive(Debug, Clone)]
pub struct StaffEpochBump {
    /// Target actor whose `staff_epoch` was incremented.
    pub actor_id: String,
    /// New monotonic `staff_epoch`.
    pub new_staff_epoch: u64,
}

/// Shared WebSocket intent hub managing single-use tickets, per-org `RingBuffer`, and epoch revocations.
pub struct WsIntentHub {
    tickets: Mutex<HashMap<String, WsTicketRecord>>,
    rings: Mutex<HashMap<String, RingBuffer<IntentEvent>>>,
    actor_staff_epochs: Mutex<HashMap<String, u64>>,
    ring_capacity: usize,
    event_tx: broadcast::Sender<IntentEvent>,
    epoch_rev_tx: watch::Sender<u64>,
    event_seq: AtomicU64,
    active_connections: AtomicU64,
    shutdown_token: CancellationToken,
    race_barriers: Mutex<Option<Arc<WsRaceBarriers>>>,
}

impl WsIntentHub {
    /// Creates a new WebSocket hub with per-org ring buffer capacity and shutdown token.
    #[must_use]
    pub fn new(ring_capacity: usize, shutdown_token: CancellationToken) -> Self {
        let (event_tx, _) = broadcast::channel(256);
        let (epoch_rev_tx, _) = watch::channel(0u64);
        Self {
            tickets: Mutex::new(HashMap::new()),
            rings: Mutex::new(HashMap::new()),
            actor_staff_epochs: Mutex::new(HashMap::new()),
            ring_capacity: ring_capacity.max(1),
            event_tx,
            epoch_rev_tx,
            event_seq: AtomicU64::new(1),
            active_connections: AtomicU64::new(0),
            shutdown_token,
            race_barriers: Mutex::new(None),
        }
    }

    /// Configures optional deterministic test race barriers (`§4.5`).
    pub fn set_race_barriers(&self, barriers: Option<Arc<WsRaceBarriers>>) {
        if let Ok(mut guard) = self.race_barriers.lock() {
            *guard = barriers;
        }
    }

    /// Returns the currently installed deterministic race barriers, if any.
    #[must_use]
    pub fn race_barriers(&self) -> Option<Arc<WsRaceBarriers>> {
        self.race_barriers.lock().ok().and_then(|g| g.clone())
    }

    /// Issues a cryptographically random 32-byte single-use base64url ticket (`TTL = 30s`).
    /// Fails closed with HTTP `503` if the OS cryptographic RNG is unavailable.
    pub fn issue_ticket(
        &self,
        org_id: OrgId,
        actor_id: ActorId,
        session_id: SessionId,
        staff_epoch: u64,
        now_epoch_secs: i64,
    ) -> Result<(String, i64), ProblemDetails> {
        self.issue_ticket_with_partner(
            org_id,
            actor_id,
            session_id,
            staff_epoch,
            now_epoch_secs,
            None,
        )
    }

    /// Issues a single-use WS ticket optionally bound to a partner mandate (`partner_firm_id`,
    /// 3 epochs, `lane_role`), clamping TTL strictly to `min(now + 30s, assertion.expires_at)`.
    pub fn issue_ticket_with_partner(
        &self,
        org_id: OrgId,
        actor_id: ActorId,
        session_id: SessionId,
        staff_epoch: u64,
        now_epoch_secs: i64,
        partner_mandate: Option<WsPartnerMandate>,
    ) -> Result<(String, i64), ProblemDetails> {
        let mut entropy = [0u8; 32];
        fill_ticket_entropy(&mut entropy)?;
        let token = URL_SAFE_NO_PAD.encode(entropy);
        let mut expires_at = now_epoch_secs + WS_TICKET_TTL_SECONDS;
        if let Some(exp) = partner_mandate
            .as_ref()
            .and_then(|m| m.assertion_expires_at_secs)
        {
            expires_at = expires_at.min(exp);
            if expires_at <= now_epoch_secs {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.unauthenticated",
                    "partner assertion expired; cannot issue WebSocket ticket",
                ));
            }
        }

        let mut guard = self.tickets.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "WS ticket store poisoned",
            )
        })?;
        guard.retain(|_, rec| rec.expires_at_epoch_secs > now_epoch_secs);
        guard.insert(
            token.clone(),
            WsTicketRecord {
                studio_scope: None,
                org_id,
                actor_id,
                session_id,
                staff_epoch,
                expires_at_epoch_secs: expires_at,
                partner_mandate,
                distributed_epochs: None,
            },
        );
        Ok((token, expires_at))
    }

    pub(crate) fn bind_distributed_epochs(
        &self,
        k: &str,
        ep: (aifina_store_pg::EpochPair, aifina_store_pg::EpochPair),
    ) {
        if let Ok(mut t) = self.tickets.lock()
            && let Some(r) = t.get_mut(k)
        {
            r.distributed_epochs = Some(ep);
        }
    }

    pub(crate) fn bind_studio(&self, ticket: &str, tenant: String, sandbox: bool) {
        if let Ok(mut tickets) = self.tickets.lock()
            && let Some(record) = tickets.get_mut(ticket)
        {
            record.studio_scope = Some((tenant, sandbox));
        }
    }

    /// Atomically redeems a single-use ticket (fails on reuse or expiry).
    pub fn consume_ticket(
        &self,
        ticket: &str,
        now_epoch_secs: i64,
    ) -> Result<WsTicketRecord, ProblemDetails> {
        let mut guard = self.tickets.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "WS ticket store poisoned",
            )
        })?;
        let Some(rec) = guard.remove(ticket) else {
            return Err(ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "WebSocket ticket unknown or already consumed",
            ));
        };
        if now_epoch_secs > rec.expires_at_epoch_secs {
            return Err(ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "WebSocket ticket expired (> 30s TTL)",
            ));
        }
        Ok(rec)
    }

    /// Publishes an event into the organization's `RingBuffer` and broadcasts to connected sockets.
    pub fn publish_event(
        &self,
        org_id: &OrgId,
        channel: impl Into<String>,
        intent_type: impl Into<String>,
        payload: serde_json::Value,
    ) -> IntentEvent {
        let seq = self.event_seq.fetch_add(1, Ordering::Relaxed);
        let event_id = CommandReceiptId::generate().to_string();
        let ev = IntentEvent {
            seq,
            event_id: event_id.clone(),
            org_id: org_id.to_string(),
            channel: channel.into(),
            intent_type: intent_type.into(),
            payload,
        };
        if let Ok(mut guard) = self.rings.lock() {
            let ring = guard
                .entry(org_id.to_string())
                .or_insert_with(|| RingBuffer::new(self.ring_capacity));
            ring.push(event_id, ev.clone());
        }
        let _ = self.event_tx.send(ev.clone());
        ev
    }

    /// Attempts to resume events after `last_event_id` for `org_id`.
    #[must_use]
    pub fn resume_for_org(
        &self,
        org_id: &str,
        last_event_id: &str,
    ) -> RingBufferResume<IntentEvent> {
        let Ok(guard) = self.rings.lock() else {
            return RingBufferResume::ResyncRequired;
        };
        let Some(ring) = guard.get(org_id) else {
            return RingBufferResume::ResyncRequired;
        };
        ring.resume_after(last_event_id)
    }

    /// Updates the authoritative `staff_epoch` for `actor_id` and wakes all lossless revocation
    /// watchers so active WS sessions terminate immediately (even under high revocation traffic).
    pub fn bump_staff_epoch(&self, actor_id: &ActorId, new_staff_epoch: u64) {
        if let Ok(mut guard) = self.actor_staff_epochs.lock() {
            let entry = guard.entry(actor_id.to_string()).or_insert(1);
            if new_staff_epoch > *entry {
                *entry = new_staff_epoch;
            }
        }
        self.epoch_rev_tx.send_modify(|rev| {
            *rev = rev.wrapping_add(1);
        });
    }

    /// Wakes all active WS revocation watchers after a cross-replica PG `NOTIFY` partner
    /// invalidation (staff revoke, firm epoch bump, or client handover).
    pub fn notify_partner_invalidation(&self) {
        self.epoch_rev_tx.send_modify(|rev| {
            *rev = rev.wrapping_add(1);
        });
    }

    #[cfg(test)]
    pub(crate) fn subscribe_epoch_rev(&self) -> watch::Receiver<u64> {
        self.epoch_rev_tx.subscribe()
    }

    /// Returns the hub's authoritative recorded `staff_epoch` for `actor_id` (defaults to `1`).
    #[must_use]
    pub fn recorded_staff_epoch(&self, actor_id: &ActorId) -> u64 {
        self.actor_staff_epochs
            .lock()
            .ok()
            .and_then(|g| g.get(actor_id.as_str()).copied())
            .unwrap_or(1)
    }

    /// Returns count of currently open WebSocket connections.
    #[must_use]
    pub fn active_connection_count(&self) -> u64 {
        self.active_connections.load(Ordering::Acquire)
    }

    /// Triggers graceful `1001 Going Away` shutdown on all active WebSocket connections.
    pub fn trigger_shutdown(&self) {
        self.shutdown_token.cancel();
    }
}

/// Cross-platform OS CSPRNG helper that strictly fails closed on RNG error (zero deterministic fallback).
pub fn fill_ticket_entropy_with<F>(out: &mut [u8; 32], fill_fn: F) -> Result<(), ProblemDetails>
where
    F: FnOnce(&mut [u8]) -> Result<(), String>,
{
    fill_fn(out).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("OS CSPRNG unavailable for WebSocket ticket generation: {e}"),
        )
        .with_status(503)
    })
}

fn fill_ticket_entropy(out: &mut [u8; 32]) -> Result<(), ProblemDetails> {
    fill_ticket_entropy_with(out, |buf| getrandom::fill(buf).map_err(|e| e.to_string()))
}
