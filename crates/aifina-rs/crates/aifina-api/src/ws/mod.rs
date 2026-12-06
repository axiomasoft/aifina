//! Two-step ticketed WebSocket `/ws/v1/intents` (`S03.01 §5`, `P1.5 §3.5`):
//! - 32-byte single-use ticket (`TTL = 30s`) issued via `POST /api/v1/personas/ws-ticket`
//! - Query `?token`/`?ticket` rejected with `400` BEFORE upgrade
//! - Upgrade requires `Sec-WebSocket-Protocol: aifina.intents.v1, ticket.<b64url>`
//! - Response header strictly `Sec-WebSocket-Protocol: aifina.intents.v1` (ZERO `ticket.*` echo!)
//! - `orgId` channel isolation -> immediate close `1008`
//! - `resume` / `resync_required` backed by `aifina_core::RingBuffer`
//! - Instant close `4001` upon `staff_epoch` bump; `1001 Going Away` on `GracefulShutdown`.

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
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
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

static TICKET_NONCE_SEQ: AtomicU64 = AtomicU64::new(1);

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
    /// Ticket expiration Unix epoch seconds.
    pub expires_at_epoch_secs: i64,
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
    ring_capacity: usize,
    event_tx: broadcast::Sender<IntentEvent>,
    epoch_tx: broadcast::Sender<StaffEpochBump>,
    event_seq: AtomicU64,
    active_connections: AtomicU64,
    shutdown_token: CancellationToken,
}

impl WsIntentHub {
    /// Creates a new WebSocket hub with per-org ring buffer capacity and shutdown token.
    #[must_use]
    pub fn new(ring_capacity: usize, shutdown_token: CancellationToken) -> Self {
        let (event_tx, _) = broadcast::channel(256);
        let (epoch_tx, _) = broadcast::channel(64);
        Self {
            tickets: Mutex::new(HashMap::new()),
            rings: Mutex::new(HashMap::new()),
            ring_capacity: ring_capacity.max(1),
            event_tx,
            epoch_tx,
            event_seq: AtomicU64::new(1),
            active_connections: AtomicU64::new(0),
            shutdown_token,
        }
    }

    /// Issues a cryptographically random 32-byte single-use base64url ticket (`TTL = 30s`).
    pub fn issue_ticket(
        &self,
        org_id: OrgId,
        actor_id: ActorId,
        session_id: SessionId,
        staff_epoch: u64,
        now_epoch_secs: i64,
    ) -> Result<(String, i64), ProblemDetails> {
        let mut entropy = [0u8; 32];
        fill_ticket_entropy(&mut entropy);
        let token = URL_SAFE_NO_PAD.encode(entropy);
        let expires_at = now_epoch_secs + WS_TICKET_TTL_SECONDS;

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

    /// Broadcasts a `staff_epoch` bump that immediately disconnects all active WS sessions for `actor_id`.
    pub fn bump_staff_epoch(&self, actor_id: &ActorId, new_staff_epoch: u64) {
        let _ = self.epoch_tx.send(StaffEpochBump {
            actor_id: actor_id.to_string(),
            new_staff_epoch,
        });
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

fn fill_ticket_entropy(out: &mut [u8; 32]) {
    let mut h = Sha256::new();
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut urand = [0u8; 32];
        if let Ok(mut f) = std::fs::File::open("/dev/urandom")
            && f.read_exact(&mut urand).is_ok()
        {
            h.update(urand);
        }
    }
    let seq = TICKET_NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0u128, |d| d.as_nanos());
    h.update(seq.to_le_bytes());
    h.update(nanos.to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    let digest = h.finalize();
    out.copy_from_slice(&digest);
}

/// Validates that no `?token=` or `?ticket=` query parameters exist, extracts `ticket.<b64url>`
/// from `Sec-WebSocket-Protocol`, redeems it, and upgrades responding strictly with
/// `Sec-WebSocket-Protocol: aifina.intents.v1` (ZERO `ticket.*` echo!).
pub fn handle_ws_intents_upgrade(
    uri: &Uri,
    headers: &HeaderMap,
    ws: WebSocketUpgrade,
    hub: Arc<WsIntentHub>,
    now_epoch_secs: i64,
    current_staff_epoch: impl Fn(&ActorId) -> u64,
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

    // 3. Consume one-time ticket and check current staff_epoch.
    let rec = match hub.consume_ticket(&ticket, now_epoch_secs) {
        Ok(r) => r,
        Err(prob) => return jcs_problem_response(&prob),
    };
    if current_staff_epoch(&rec.actor_id) > rec.staff_epoch {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.auth.partner_staff_revoked",
            "staff_epoch bumped; WebSocket ticket revoked",
        ));
    }

    // 4. Upgrade with ONLY `aifina.intents.v1` selected (NEVER echoes `ticket.*`!).
    let mut resp = ws
        .protocols([WS_INTENTS_SUBPROTOCOL])
        .on_upgrade(move |socket| drive_ws_session(socket, hub, rec));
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

async fn drive_ws_session(socket: WebSocket, hub: Arc<WsIntentHub>, rec: WsTicketRecord) {
    hub.active_connections.fetch_add(1, Ordering::AcqRel);
    let (mut sink, mut stream) = socket.split();
    let mut event_rx = hub.event_tx.subscribe();
    let mut epoch_rx = hub.epoch_tx.subscribe();
    let shutdown = hub.shutdown_token.clone();

    let allowed_org_prefix = format!("org.{}.", rec.org_id);
    let my_org_id = rec.org_id.to_string();
    let my_actor_id = rec.actor_id.to_string();

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                let _ = sink.send(Message::Close(Some(CloseFrame {
                    code: WS_CLOSE_GOING_AWAY,
                    reason: "server graceful shutdown".into(),
                }))).await;
                break;
            }
            Ok(bump) = epoch_rx.recv() => {
                if bump.actor_id == my_actor_id && bump.new_staff_epoch > rec.staff_epoch {
                    let _ = sink.send(Message::Close(Some(CloseFrame {
                        code: WS_CLOSE_STAFF_EPOCH_REVOKED,
                        reason: "staff_epoch revoked".into(),
                    }))).await;
                    break;
                }
            }
            Ok(ev) = event_rx.recv() => {
                if ev.org_id == my_org_id
                    && let Ok(txt) = canonicalize_jcs_string(&serde_json::json!({
                        "type": "intent",
                        "event": ev,
                    }))
                    && sink.send(Message::Text(txt.into())).await.is_err()
                {
                    break;
                }
            }
            maybe_msg = stream.next() => {
                let Some(Ok(msg)) = maybe_msg else {
                    break;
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
                                    let _ = sink.send(Message::Close(Some(CloseFrame {
                                        code: WS_CLOSE_POLICY_VIOLATION,
                                        reason: "cross-org channel subscription forbidden".into(),
                                    }))).await;
                                    break;
                                }
                                if let Ok(ack) = canonicalize_jcs_string(&serde_json::json!({
                                    "type": "subscribed",
                                    "channel": channel,
                                })) {
                                    let _ = sink.send(Message::Text(ack.into())).await;
                                }
                            }
                            WsClientMessage::Resume { last_event_id } => {
                                match hub.resume_for_org(&my_org_id, &last_event_id) {
                                    RingBufferResume::Resumed(events) => {
                                        for ev in events {
                                            if let Ok(frame) = canonicalize_jcs_string(&serde_json::json!({
                                                "type": "intent",
                                                "replayed": true,
                                                "event": ev,
                                            })) {
                                                let _ = sink.send(Message::Text(frame.into())).await;
                                            }
                                        }
                                        if let Ok(done) = canonicalize_jcs_string(&serde_json::json!({
                                            "type": "resumed",
                                            "lastEventId": last_event_id,
                                        })) {
                                            let _ = sink.send(Message::Text(done.into())).await;
                                        }
                                    }
                                    RingBufferResume::ResyncRequired => {
                                        if let Ok(resync) = canonicalize_jcs_string(&serde_json::json!({
                                            "type": "resync_required",
                                            "reason": "lastEventId evicted from RingBuffer",
                                        })) {
                                            let _ = sink.send(Message::Text(resync.into())).await;
                                        }
                                    }
                                }
                            }
                            WsClientMessage::Ping => {
                                if let Ok(pong) = canonicalize_jcs_string(&serde_json::json!({"type": "pong"})) {
                                    let _ = sink.send(Message::Text(pong.into())).await;
                                }
                            }
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    hub.active_connections.fetch_sub(1, Ordering::AcqRel);
}
