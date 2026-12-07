//! Two-step ticketed WebSocket `/ws/v1/intents` (`S03.01 §5`, `P1.5 §3.5`):
//! - 32-byte single-use ticket (`TTL = 30s`) issued via `POST /api/v1/personas/ws-ticket`
//! - Query `?token`/`?ticket` rejected with `400` BEFORE upgrade
//! - Upgrade requires `Sec-WebSocket-Protocol: aifina.intents.v1, ticket.<b64url>`
//! - Response header strictly `Sec-WebSocket-Protocol: aifina.intents.v1` (ZERO `ticket.*` echo!)
//! - `orgId` channel isolation -> immediate close `1008`
//! - `resume` / `resync_required` backed by `aifina_core::RingBuffer`
//! - Instant close `4001` upon `staff_epoch` bump; `1001 Going Away` on `GracefulShutdown`.

pub mod partner_watch;

pub use partner_watch::{
    WS_MAX_CLOSE_BUDGET_MS, WS_SIGNAL_LOSS_DEADLINE_MS, WsPartnerMandate, WsRaceBarriers,
    WsRevocationContext,
};

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aifina_core::{
    ActorId, CommandReceiptId, OrgId, ProblemDetails, RingBuffer, RingBufferResume, SessionId,
    canonicalize_jcs_string,
};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::header::SEC_WEBSOCKET_PROTOCOL;
use axum::http::{HeaderMap, HeaderValue, Response, Uri};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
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
                org_id,
                actor_id,
                session_id,
                staff_epoch,
                expires_at_epoch_secs: expires_at,
                partner_mandate,
            },
        );
        Ok((token, expires_at))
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

/// Validates that no `?token=` or `?ticket=` query parameters exist, extracts `ticket.<b64url>`
/// from `Sec-WebSocket-Protocol`, redeems it, subscribes to invalidation watches BEFORE final
/// epoch validation, and upgrades responding strictly with `Sec-WebSocket-Protocol: aifina.intents.v1`.
pub async fn handle_ws_intents_upgrade(
    uri: &Uri,
    headers: &HeaderMap,
    ws: WebSocketUpgrade,
    rctx: WsRevocationContext,
    now_epoch_secs: i64,
) -> Response<axum::body::Body> {
    // 1. Reject ?token or ?ticket in query string BEFORE upgrade (HTTP 400).
    if let Some(q) = uri.query() {
        for pair in q.split('&') {
            let k = pair.split('=').next().unwrap_or("");
            if k.eq_ignore_ascii_case("token")
                || k.eq_ignore_ascii_case("ticket")
                || k.eq_ignore_ascii_case("access_token")
            {
                return jcs_problem_response(&ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "Bearer tokens and WebSocket tickets are strictly forbidden in URL query string",
                ));
            }
        }
    }

    // 2. Parse Sec-WebSocket-Protocol: aifina.intents.v1, ticket.<b64url>.
    let mut has_v1 = false;
    let mut ticket_val: Option<String> = None;
    for hv in headers.get_all(SEC_WEBSOCKET_PROTOCOL) {
        if let Ok(s) = hv.to_str() {
            for proto in s.split(',').map(str::trim) {
                if proto == WS_INTENTS_SUBPROTOCOL {
                    has_v1 = true;
                } else if let Some(tok) = proto.strip_prefix("ticket.")
                    && !tok.is_empty()
                {
                    ticket_val = Some(tok.to_owned());
                }
            }
        }
    }
    if !has_v1 {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Sec-WebSocket-Protocol must include `aifina.intents.v1`",
        ));
    }
    let Some(ticket) = ticket_val else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "Sec-WebSocket-Protocol missing `ticket.<b64url>` subprotocol",
        ));
    };

    // 3. Consume one-time ticket, subscribe to lossless revocation watches BEFORE final epoch
    //    verification (closes upgrade-to-loop race window!), and verify live epochs across CP.
    let rec = match rctx.hub.consume_ticket(&ticket, now_epoch_secs) {
        Ok(r) => r,
        Err(prob) => return jcs_problem_response(&prob),
    };
    let barriers = rctx.hub.race_barriers();
    if let Some(ref b) = barriers
        && let (Some(reached), Some(release)) =
            (&b.before_subscribe_reached, &b.before_subscribe_release)
    {
        reached.notify_one();
        release.notified().await;
    }

    let epoch_rev_rx = rctx.hub.epoch_rev_tx.subscribe();
    let partner_rev_rx = rctx
        .partner_epoch_cache
        .as_ref()
        .map(|c| c.subscribe_revocations());

    if let Some(ref b) = barriers
        && let (Some(reached), Some(release)) = (
            &b.between_subscribe_and_check_reached,
            &b.between_subscribe_and_check_release,
        )
    {
        reached.notify_one();
        release.notified().await;
    }

    if is_session_revoked_live(&rctx, &rec).await {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.auth.partner_staff_revoked",
            "staff_epoch or partner mandate revoked; WebSocket upgrade rejected",
        ));
    }

    // 4. Upgrade with ONLY `aifina.intents.v1` selected (NEVER echoes `ticket.*`!).
    let mut resp = ws
        .protocols([WS_INTENTS_SUBPROTOCOL])
        .on_upgrade(move |socket| {
            drive_ws_session(socket, rctx, rec, epoch_rev_rx, partner_rev_rx)
        });
    // Double-guarantee response header contains strictly `aifina.intents.v1`.
    resp.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static(WS_INTENTS_SUBPROTOCOL),
    );
    resp
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WsClientMessage {
    Subscribe {
        channel: String,
    },
    Resume {
        #[serde(rename = "lastEventId")]
        last_event_id: String,
    },
    Ping,
}

enum WsSendOutcome {
    Sent,
    Closed,
}

async fn send_close_frame(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    code: u16,
    reason: &'static str,
) {
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(WS_MAX_CLOSE_BUDGET_MS),
        sink.send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn send_text_checking_revocation(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    rctx: &WsRevocationContext,
    rec: &WsTicketRecord,
    epoch_rev_rx: &mut watch::Receiver<u64>,
    partner_rev_rx: &mut Option<watch::Receiver<u64>>,
    shutdown: &CancellationToken,
    replay_index: Option<usize>,
    text: String,
) -> WsSendOutcome {
    if shutdown.is_cancelled() {
        send_close_frame(sink, WS_CLOSE_GOING_AWAY, "server graceful shutdown").await;
        return WsSendOutcome::Closed;
    }
    if is_session_revoked_live(rctx, rec).await {
        send_close_frame(sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
        return WsSendOutcome::Closed;
    }
    let stall_hook = replay_index.and_then(|idx| {
        let b = rctx.hub.race_barriers()?;
        if b.replay_send_block_at_index == Some(idx) {
            Some((
                b.replay_send_reached.clone()?,
                b.replay_send_release.clone()?,
            ))
        } else {
            None
        }
    });
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {
            send_close_frame(sink, WS_CLOSE_GOING_AWAY, "server graceful shutdown").await;
            WsSendOutcome::Closed
        }
        _ = wait_until_session_revoked(rctx, rec, epoch_rev_rx, partner_rev_rx) => {
            send_close_frame(sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
            WsSendOutcome::Closed
        }
        res = async {
            if let Some((reached, release)) = stall_hook {
                reached.notify_one();
                release.notified().await;
            }
            sink.send(Message::Text(text.into())).await
        } => {
            if res.is_err() {
                WsSendOutcome::Closed
            } else {
                WsSendOutcome::Sent
            }
        }
    }
}

async fn drive_ws_session(
    socket: WebSocket,
    rctx: WsRevocationContext,
    rec: WsTicketRecord,
    mut epoch_rev_rx: watch::Receiver<u64>,
    mut partner_rev_rx: Option<watch::Receiver<u64>>,
) {
    let hub = Arc::clone(&rctx.hub);
    hub.active_connections.fetch_add(1, Ordering::AcqRel);
    let (mut sink, mut stream) = socket.split();
    // Subscribe to live event channel BEFORE any backlog read (deduped via `ev.seq <= last_sent_seq`).
    let mut event_rx = hub.event_tx.subscribe();
    let shutdown = hub.shutdown_token.clone();

    let allowed_org_prefix = format!("org.{}.", rec.org_id);
    let my_org_id = rec.org_id.to_string();
    let mut last_sent_seq: u64 = 0;

    // Immediately verify revocation on session entry to catch any bump during HTTP 101 handoff.
    if is_session_revoked_live(&rctx, &rec).await {
        send_close_frame(
            &mut sink,
            WS_CLOSE_STAFF_EPOCH_REVOKED,
            "staff_epoch revoked",
        )
        .await;
        hub.active_connections.fetch_sub(1, Ordering::AcqRel);
        return;
    }

    'session: loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                send_close_frame(&mut sink, WS_CLOSE_GOING_AWAY, "server graceful shutdown").await;
                break 'session;
            }
            _ = wait_until_session_revoked(&rctx, &rec, &mut epoch_rev_rx, &mut partner_rev_rx) => {
                send_close_frame(&mut sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
                break 'session;
            }
            ev_res = event_rx.recv() => {
                if is_session_revoked_live(&rctx, &rec).await {
                    send_close_frame(&mut sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
                    break 'session;
                }
                match ev_res {
                    Ok(ev) => {
                        if ev.org_id == my_org_id && ev.seq > last_sent_seq {
                            last_sent_seq = ev.seq;
                            if let Ok(txt) = canonicalize_jcs_string(&serde_json::json!({
                                "type": "intent",
                                "event": ev,
                            })) && matches!(
                                send_text_checking_revocation(
                                    &mut sink,
                                    &rctx,
                                    &rec,
                                    &mut epoch_rev_rx,
                                    &mut partner_rev_rx,
                                    &shutdown,
                                    None,
                                    txt,
                                )
                                .await,
                                WsSendOutcome::Closed
                            ) {
                                break 'session;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Ok(resync) = canonicalize_jcs_string(&serde_json::json!({
                            "type": "resync_required",
                            "reason": "live intent stream lagged",
                        })) && matches!(
                            send_text_checking_revocation(
                                &mut sink,
                                &rctx,
                                &rec,
                                &mut epoch_rev_rx,
                                &mut partner_rev_rx,
                                &shutdown,
                                None,
                                resync,
                            )
                            .await,
                            WsSendOutcome::Closed
                        ) {
                            break 'session;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break 'session,
                }
            }
            maybe_msg = stream.next() => {
                if is_session_revoked_live(&rctx, &rec).await {
                    send_close_frame(&mut sink, WS_CLOSE_STAFF_EPOCH_REVOKED, "staff_epoch revoked").await;
                    break 'session;
                }
                let Some(Ok(msg)) = maybe_msg else {
                    break 'session;
                };
                match msg {
                    Message::Text(txt) => {
                        let Ok(cmd) = serde_json::from_str::<WsClientMessage>(&txt) else {
                            continue;
                        };
                        match cmd {
                            WsClientMessage::Subscribe { channel } => {
                                // Enforce strict orgId isolation on channel subscriptions!
                                if !channel.starts_with(&allowed_org_prefix) {
                                    send_close_frame(
                                        &mut sink,
                                        WS_CLOSE_POLICY_VIOLATION,
                                        "cross-org channel subscription forbidden",
                                    )
                                    .await;
                                    break 'session;
                                }
                                if let Ok(ack) = canonicalize_jcs_string(&serde_json::json!({
                                    "type": "subscribed",
                                    "channel": channel,
                                })) && matches!(
                                    send_text_checking_revocation(
                                        &mut sink,
                                        &rctx,
                                        &rec,
                                        &mut epoch_rev_rx,
                                        &mut partner_rev_rx,
                                        &shutdown,
                                        None,
                                        ack,
                                    )
                                    .await,
                                    WsSendOutcome::Closed
                                ) {
                                    break 'session;
                                }
                            }
                            WsClientMessage::Resume { last_event_id } => {
                                match hub.resume_for_org(&my_org_id, &last_event_id) {
                                    RingBufferResume::Resumed(events) => {
                                        for (replay_idx, ev) in events.into_iter().enumerate() {
                                            if ev.seq <= last_sent_seq {
                                                continue;
                                            }
                                            last_sent_seq = ev.seq;
                                            if let Ok(frame) = canonicalize_jcs_string(&serde_json::json!({
                                                "type": "intent",
                                                "replayed": true,
                                                "event": ev,
                                            })) && matches!(
                                                send_text_checking_revocation(
                                                    &mut sink,
                                                    &rctx,
                                                    &rec,
                                                    &mut epoch_rev_rx,
                                                    &mut partner_rev_rx,
                                                    &shutdown,
                                                    Some(replay_idx),
                                                    frame,
                                                )
                                                .await,
                                                WsSendOutcome::Closed
                                            ) {
                                                break 'session;
                                            }
                                        }
                                        if let Ok(done) = canonicalize_jcs_string(&serde_json::json!({
                                            "type": "resumed",
                                            "lastEventId": last_event_id,
                                        })) && matches!(
                                            send_text_checking_revocation(
                                                &mut sink,
                                                &rctx,
                                                &rec,
                                                &mut epoch_rev_rx,
                                                &mut partner_rev_rx,
                                                &shutdown,
                                                None,
                                                done,
                                            )
                                            .await,
                                            WsSendOutcome::Closed
                                        ) {
                                            break 'session;
                                        }
                                    }
                                    RingBufferResume::ResyncRequired => {
                                        if let Ok(resync) = canonicalize_jcs_string(&serde_json::json!({
                                            "type": "resync_required",
                                            "reason": "lastEventId evicted from RingBuffer",
                                        })) && matches!(
                                            send_text_checking_revocation(
                                                &mut sink,
                                                &rctx,
                                                &rec,
                                                &mut epoch_rev_rx,
                                                &mut partner_rev_rx,
                                                &shutdown,
                                                None,
                                                resync,
                                            )
                                            .await,
                                            WsSendOutcome::Closed
                                        ) {
                                            break 'session;
                                        }
                                    }
                                }
                            }
                            WsClientMessage::Ping => {
                                if let Ok(pong) = canonicalize_jcs_string(&serde_json::json!({"type": "pong"}))
                                    && matches!(
                                        send_text_checking_revocation(
                                            &mut sink,
                                            &rctx,
                                            &rec,
                                            &mut epoch_rev_rx,
                                            &mut partner_rev_rx,
                                            &shutdown,
                                            None,
                                            pong,
                                        )
                                        .await,
                                        WsSendOutcome::Closed
                                    )
                                {
                                    break 'session;
                                }
                            }
                        }
                    }
                    Message::Close(_) => break 'session,
                    _ => {}
                }
            }
        }
    }

    hub.active_connections.fetch_sub(1, Ordering::AcqRel);
}
