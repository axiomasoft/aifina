//! Per-subscription pull, durable prefix acknowledgement and wakeup admission.
use crate::ApiState;
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{EgressHttpMethod, EgressPort, EgressRequest};
use aifina_store_sqlite::adapters::finbridge::{
    DeliveryPrefix,
    service::{Service, SignedCollection},
};
use axum::http::{HeaderMap, Method, request::Parts};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::sync::{Mutex, Notify};
use tokio_util::sync::CancellationToken;

#[path = "finbridge_compare.rs"]
mod compare;
pub use compare::{
    ComparisonError, ComparisonSnapshot, VerifiedComparisonPage, verify_sequence_parity,
};
#[path = "finbridge_config.rs"]
mod config;
pub use config::{ProducerContractSpec, SubscriptionSpec, build_subscription};
#[path = "finbridge_schedule.rs"]
mod schedule;
pub use schedule::{
    FinBridgeAdmissionReport, FinBridgePollOutcome, FinBridgePollStatus, start_finbridge,
    start_finbridge_with_report,
};

pub(crate) const PATH: &str = "/api/v1/seams/finbridge/wakeup";
const SIGNATURE: &str = "x-axioma-wire-signature";

fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "FinBridge subscription unavailable or outside signed scope",
    )
    .with_status(403)
}

fn invalid(error: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.finbridge.invalid_contract", error.to_string())
        .with_status(422)
}

/// Host-owned allowlisted origin, certificate pin and subscriber signing credential.
pub struct FinBridgeTransport {
    origin: String,
    pin: String,
    kid: String,
    key: SigningKey,
    egress: Arc<dyn EgressPort>,
}

impl FinBridgeTransport {
    /// Bind the fixed HTTPS origin and its pin independently of messages and responses.
    pub fn new(
        origin: &str,
        pin: String,
        kid: String,
        key: SigningKey,
        egress: Arc<dyn EgressPort>,
    ) -> Result<Self, ProblemDetails> {
        let url = Url::parse(origin).map_err(invalid)?;
        if url.scheme() != "https"
            || url.host().is_none()
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.query().is_some()
            || pin.len() != 64
            || !pin.bytes().all(|b| b.is_ascii_hexdigit())
            || kid.is_empty()
            || !kid.bytes().all(|b| b.is_ascii_graphic() && b != b';')
        {
            return Err(denied());
        }
        Ok(Self {
            origin: url.origin().ascii_serialization(),
            pin,
            kid,
            key,
            egress,
        })
    }
}

/// A configured online subscription. The ordinary host starts with an empty registry.
pub struct Subscription {
    pub(crate) service: Arc<Service>,
    ctx: TenantCtx,
    transport: FinBridgeTransport,
    limit: u8,
    route_profile: aifina_bridges::finbridge::billium::BilliumRouteProfile,
    last_poll: std::sync::Mutex<Option<FinBridgePollStatus>>,
    pub(crate) wake: Notify,
    serial: Mutex<()>,
}

impl Subscription {
    /// Prepare a worker without starting or registering it.
    pub fn new(
        service: Arc<Service>,
        ctx: TenantCtx,
        transport: FinBridgeTransport,
        limit: u8,
    ) -> Result<Self, ProblemDetails> {
        let route = service.checkpoint_route.as_ref().ok_or_else(denied)?;
        if route.key != transport.key.verifying_key()
            || route.kid != transport.kid
            || route.origin != transport.origin
            || route.pin != transport.pin
            || route.currencies.is_empty()
        {
            return Err(denied());
        }
        if !(1..=100).contains(&limit) {
            return Err(invalid("invalid pull limit"));
        }
        Ok(Self {
            service,
            ctx,
            transport,
            limit,
            route_profile: aifina_bridges::finbridge::billium::BilliumRouteProfile::LegacyAifinaV1,
            last_poll: std::sync::Mutex::new(None),
            wake: Notify::new(),
            serial: Mutex::new(()),
        })
    }

    /// Stable identifier of the configured route profile for this subscription.
    pub fn route_profile(&self) -> &'static str {
        self.route_profile.as_str()
    }

    /// Stable identifier of the subscription scope (for duplicate detection and logs).
    pub fn scope_fingerprint(&self) -> String {
        let e = self.service.source.envelope("");
        format!(
            "{}:{}:{}:{}:{}",
            e.get("tenantRef").copied().unwrap_or_default(),
            e.get("subscriberRef").copied().unwrap_or_default(),
            e.get("installationRef").copied().unwrap_or_default(),
            e.get("environment").copied().unwrap_or_default(),
            e.get("sellerRef").copied().unwrap_or_default(),
        )
    }

    /// Subscriber Ed25519 verifying key bytes (used to detect duplicate credentials at boot).
    pub fn subscriber_verifying_key(&self) -> ed25519_dalek::VerifyingKey {
        self.transport.key.verifying_key()
    }

    /// Latest observable poll outcome (including last successful cursor across errors).
    pub fn last_poll_status(&self) -> Option<FinBridgePollStatus> {
        self.last_poll.lock().ok().and_then(|g| g.clone())
    }

    fn check_binding(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        self.check_owner(state)?;
        // A release registry needs paired live qualification before external activation.
        if state
            .production_fail_closed
            .load(std::sync::atomic::Ordering::Acquire)
            || self
                .service
                .source
                .source
                .keys
                .iter()
                .any(|(kid, k)| state.wire_verifying_keys.get(kid) != Some(k))
            || state.finbridge.iter().any(|entry| {
                !std::ptr::eq(entry.as_ref(), self)
                    && (entry.service.source.envelope("") == self.service.source.envelope("")
                        || entry.transport.key.verifying_key()
                            == self.transport.key.verifying_key())
            })
        {
            return Err(denied());
        }
        Ok(())
    }

    fn check_owner(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        if self.ctx.policy_epoch != state.current_policy_epoch(&self.ctx.org_id)
            || self.ctx.staff_epoch != state.current_staff_epoch(&self.ctx.actor_id)
            || state
                .finbridge
                .iter()
                .filter(|entry| std::ptr::eq(entry.as_ref(), self))
                .count()
                != 1
        {
            return Err(denied());
        }
        Ok(())
    }

    fn authorize(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        self.check_binding(state)?;
        self.service.authorize_delivery(&self.ctx)
    }

    async fn exchange(
        &self,
        state: &ApiState,
        method: EgressHttpMethod,
        target: &str,
        wire: std::collections::BTreeMap<&str, &str>,
    ) -> Result<(String, String, String), ProblemDetails> {
        self.authorize(state)?;
        let bytes = canonicalize_jcs_bytes(&wire).map_err(invalid)?;
        let t = &self.transport;
        let sig = URL_SAFE_NO_PAD.encode(t.key.sign(&bytes).to_bytes());
        let request_signature = format!("ed25519;kid={};sig={sig}", t.kid);
        let reply = t
            .egress
            .send_signed_or_pinned_request(&EgressRequest {
                org_id: self.ctx.org_id.clone(),
                connector_key: self.service.source.connector_key().into(),
                method,
                target_uri: format!("{}{target}", t.origin),
                tls_pin_sha256: Some(t.pin.clone()),
                headers: [
                    (SIGNATURE.into(), request_signature.clone()),
                    ("content-type".into(), "application/json".into()),
                ]
                .into(),
                body_bytes: (method == EgressHttpMethod::Post).then_some(bytes),
                enforce_draft_only_payload_guard: false,
            })
            .await?;
        if reply.status_code != 200 {
            return Err(match reply.status_code {
                403 => denied(),
                502..=504 => ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "FinBridge producer unavailable",
                )
                .with_status(503),
                _ => invalid("FinBridge producer rejected delivery request"),
            });
        }
        let mut signatures = reply
            .headers
            .into_iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(SIGNATURE));
        let (_, signature) = signatures
            .next()
            .ok_or_else(|| invalid("missing response signature"))?;
        if signatures.next().is_some() {
            return Err(invalid("ambiguous response signature"));
        }
        Ok((
            String::from_utf8(reply.body_bytes).map_err(invalid)?,
            signature,
            request_signature,
        ))
    }

    async fn acknowledge(
        &self,
        state: &ApiState,
        prefix: &DeliveryPrefix,
    ) -> Result<(), ProblemDetails> {
        if prefix.pending == prefix.confirmed {
            return Ok(());
        }
        let mut wire = self.service.source.ack_envelope();
        let cursor = prefix.pending.to_string();
        wire.insert("ackedCursorSeq", &cursor);
        let (body, signature, _) = self
            .exchange(
                state,
                EgressHttpMethod::Post,
                "/api/v1/aifina/cursors/ack",
                wire,
            )
            .await?;
        self.authorize(state)?;
        self.service
            .confirm(
                state.command_bus.as_ref(),
                &self.ctx,
                prefix.pending,
                body,
                signature,
            )
            .await
    }

    /// Retry pending ACK before GET and return the observable poll outcome.
    pub async fn tick_with_outcome(
        &self,
        state: &ApiState,
    ) -> Result<FinBridgePollOutcome, ProblemDetails> {
        let result = self.tick_inner(state).await;
        match &result {
            Ok(outcome) => self.record_poll_success(outcome),
            Err(error) => {
                self.record_poll_error(error);
            }
        }
        result
    }

    async fn tick_inner(&self, state: &ApiState) -> Result<FinBridgePollOutcome, ProblemDetails> {
        let _guard = self.serial.lock().await;
        self.authorize(state)?;
        let query = state.semantic_query.as_ref();
        let prefix = self.service.prefix(query, &self.ctx).await?;
        self.acknowledge(state, &prefix).await?;
        self.authorize(state)?;
        let resume = self
            .service
            .resume(state.command_bus.as_ref(), query, &self.ctx)
            .await;
        if !matches!(resume, Ok(None)) {
            let committed = self.service.prefix(query, &self.ctx).await?;
            self.acknowledge(state, &committed).await?;
            return resume.map(|opt| FinBridgePollOutcome::Resumed {
                through_cursor: opt.map_or(committed.processed, |(_, through)| through),
            });
        }
        let target = format!(
            "/api/v1/aifina/facts?afterCursor={}&limit={}",
            prefix.processed, self.limit
        );
        let mut wire = self.service.source.request_envelope();
        wire.insert("method", "GET");
        wire.insert("target", &target);
        let (body, signature, _) = self
            .exchange(state, EgressHttpMethod::Get, &target, wire)
            .await?;
        self.authorize(state)?;
        let page = SignedCollection {
            body,
            signature,
            after: prefix.processed,
            limit: self.limit,
            manifest: None,
        };
        let res = self
            .service
            .ingest_collection(state.command_bus.as_ref(), &self.ctx, &page)
            .await;
        let committed = self.service.prefix(query, &self.ctx).await?;
        self.acknowledge(state, &committed).await?;
        let through = res?;
        let fact_count = serde_json::from_str::<Value>(&page.body)
            .ok()
            .and_then(|v| v["count"].as_u64())
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or_else(|| usize::from(through > prefix.processed));
        if fact_count == 0 && through == prefix.processed {
            Ok(FinBridgePollOutcome::NoNewData { cursor: through })
        } else {
            Ok(FinBridgePollOutcome::Polled {
                after_cursor: prefix.processed,
                through_cursor: through,
                fact_count,
            })
        }
    }

    /// Retry the pending ACK before GET. Re-read committed progress even after partial failure.
    pub async fn tick(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        self.tick_with_outcome(state).await.map(|_| ())
    }

    /// Run one subscription on wakeup or periodic poll until cancellation.
    pub async fn run(
        &self,
        state: &ApiState,
        period: Duration,
        stop: CancellationToken,
    ) -> Result<(), ProblemDetails> {
        if period.is_zero() {
            return Err(invalid("zero pull period"));
        }
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => return Ok(()),
                _ = interval.tick() => (),
                () = self.wake.notified() => (),
            }
            if let Err(error) = self.tick(state).await {
                tracing::warn!(code = %error.code, "FinBridge delivery failed");
            }
        }
    }
}

fn one_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// Resolve the cryptographically verified key and body before the receipt cache is consulted.
pub(crate) fn authenticate(
    state: &ApiState,
    parts: &mut Parts,
    raw: &[u8],
    kid: &str,
    correlation: CommandReceiptId,
) -> Result<TenantCtx, ProblemDetails> {
    let body: Value = serde_json::from_slice(raw).map_err(invalid)?;
    let cursor = body["cursorSeq"].as_str().ok_or_else(denied)?;
    if parts.method != Method::POST
        || parts.uri.query().is_some()
        || parts.headers.contains_key("authorization")
        || one_header(&parts.headers, SIGNATURE).is_none()
        || canonicalize_jcs_bytes(&body).map_err(invalid)? != raw
        || one_header(&parts.headers, "idempotency-key")
            != Some(format!("{:x}", Sha256::digest(raw)).as_str())
        || body.as_object().is_none_or(|o| o.len() != 7)
        || !cursor
            .parse::<i64>()
            .is_ok_and(|n| n >= 0 && n.to_string() == cursor)
    {
        return Err(denied());
    }
    let verified = state.wire_verifying_keys.get(kid).ok_or_else(denied)?;
    let mut matches = state.finbridge.iter().filter(|s| {
        body["schema"] == s.service.source.wakeup_schema()
            && s.service.source.matches_scope(&body)
            && s.service.source.source.keys.get(kid) == Some(verified)
    });
    let entry = matches.next().ok_or_else(denied)?;
    if matches.next().is_some() {
        return Err(denied());
    }
    entry.authorize(state)?;
    let mut ctx = entry.ctx.clone();
    ctx.correlation_id = correlation;
    parts.extensions.insert(entry.clone());
    Ok(ctx)
}
