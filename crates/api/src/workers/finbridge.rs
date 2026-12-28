//! Per-subscription pull, durable prefix acknowledgement and wakeup admission.
use crate::ApiState;
use axum::http::{HeaderMap, Method, request::Parts};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{EgressHttpMethod, EgressPort, EgressRequest};
use reqwest::Url;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use aifina_store_sqlite::adapters::finbridge::{
    DeliveryPrefix, LateAckRecord, OwnerLease, OwnerState,
    service::{Service, SignedCollection},
};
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

fn owner_denied(code: &'static str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(403)
}

fn is_owner_fencing_error(error: &ProblemDetails) -> bool {
    error.status == 403
        && matches!(
            error.code.as_str(),
            "aifina.finbridge.owner_frozen"
                | "aifina.finbridge.owner_unverified"
                | "aifina.finbridge.owner_unactivated"
                | "aifina.finbridge.stale_owner_generation"
                | "aifina.authz.access_denied"
        )
}

fn compare_owner_lease(
    persisted: Option<&OwnerLease>,
    claimed: Option<&(String, u64)>,
) -> Result<(), ProblemDetails> {
    match (persisted, claimed) {
        (None, None) => Ok(()),
        (None, Some((owner, generation))) => Err(owner_denied(
            "aifina.finbridge.owner_unactivated",
            format!(
                "claimed FinBridge owner {owner} generation {generation} is not active in storage"
            ),
        )),
        (Some(lease), _) if lease.state != OwnerState::Active => Err(owner_denied(
            "aifina.finbridge.owner_frozen",
            format!(
                "FinBridge subscription writes are frozen at generation {} ({})",
                lease.generation, lease.owner
            ),
        )),
        (Some(lease), None) => Err(owner_denied(
            "aifina.finbridge.owner_unverified",
            format!(
                "FinBridge writer has not verified active owner {} generation {}",
                lease.owner, lease.generation
            ),
        )),
        (Some(lease), Some((owner, generation)))
            if owner != &lease.owner || *generation != lease.generation =>
        {
            Err(owner_denied(
                "aifina.finbridge.stale_owner_generation",
                format!(
                    "stale FinBridge owner {owner}/gen {generation}; active is {}/gen {}",
                    lease.owner, lease.generation
                ),
            ))
        }
        (Some(_), Some(_)) => Ok(()),
    }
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

    async fn read_persisted_owner(
        &self,
        state: &ApiState,
    ) -> Result<Option<OwnerLease>, ProblemDetails> {
        let data = self
            .service
            .owner_state(state.semantic_query.as_ref(), &self.ctx)
            .await?;
        if data.is_null() {
            return Ok(None);
        }
        let raw_lease = data
            .get("ownerLease")
            .ok_or_else(|| invalid("missing ownerLease in owner state"))?;
        if raw_lease.is_null() {
            return Ok(None);
        }
        serde_json::from_value(raw_lease.clone())
            .map(Some)
            .map_err(|e| invalid(format!("invalid persisted owner lease: {e}")))
    }

    fn check_claimed_unchanged(
        &self,
        expected: Option<&(String, u64)>,
    ) -> Result<(), ProblemDetails> {
        let current = self.service.admission.claimed_owner();
        if current.as_ref() != expected {
            return Err(owner_denied(
                "aifina.finbridge.stale_owner_generation",
                "FinBridge worker owner binding changed during execution",
            ));
        }
        Ok(())
    }

    async fn verify_owner_lease(
        &self,
        state: &ApiState,
        expected_owner: Option<&(String, u64)>,
    ) -> Result<(), ProblemDetails> {
        self.check_claimed_unchanged(expected_owner)?;
        let persisted = self.read_persisted_owner(state).await?;
        compare_owner_lease(persisted.as_ref(), expected_owner)
    }

    async fn archive_late_ack(
        &self,
        state: &ApiState,
        expected_owner: Option<&(String, u64)>,
        cursor: i64,
        body: &str,
        signature: &str,
    ) {
        let (owner, generation) = match expected_owner {
            Some((owner, generation)) => (owner.as_str(), *generation),
            None => ("legacy", 0),
        };
        let operation_ref = format!("late-ack:{owner}:gen{generation}:cursor{cursor}");
        if let Err(archive_err) = self
            .service
            .archive_late_ack(
                state.command_bus.as_ref(),
                &self.ctx,
                LateAckRecord {
                    owner,
                    generation,
                    cursor,
                    operation_ref: &operation_ref,
                    body,
                    signature,
                },
            )
            .await
        {
            tracing::warn!(
                code = %archive_err.code,
                owner,
                generation,
                cursor,
                "Failed to archive late FinBridge ACK response"
            );
        }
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
        expected_owner: Option<&(String, u64)>,
    ) -> Result<(), ProblemDetails> {
        if prefix.pending == prefix.confirmed {
            return Ok(());
        }
        self.authorize(state)?;
        self.verify_owner_lease(state, expected_owner).await?;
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
        let post_check = match self.authorize(state) {
            Ok(()) => self.verify_owner_lease(state, expected_owner).await,
            Err(err) => Err(err),
        };
        if let Err(err) = post_check {
            if is_owner_fencing_error(&err) {
                self.archive_late_ack(state, expected_owner, prefix.pending, &body, &signature)
                    .await;
            }
            return Err(err);
        }
        if let Err(err) = self
            .service
            .confirm(
                state.command_bus.as_ref(),
                &self.ctx,
                prefix.pending,
                body.clone(),
                signature.clone(),
            )
            .await
        {
            if is_owner_fencing_error(&err) {
                self.archive_late_ack(state, expected_owner, prefix.pending, &body, &signature)
                    .await;
            }
            return Err(err);
        }
        Ok(())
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
        let expected_owner = self.service.admission.claimed_owner();
        self.verify_owner_lease(state, expected_owner.as_ref())
            .await?;
        let query = state.semantic_query.as_ref();
        let prefix = self.service.prefix(query, &self.ctx).await?;
        self.acknowledge(state, &prefix, expected_owner.as_ref())
            .await?;
        self.authorize(state)?;
        self.verify_owner_lease(state, expected_owner.as_ref())
            .await?;
        let resume = self
            .service
            .resume(state.command_bus.as_ref(), query, &self.ctx)
            .await;
        if !matches!(resume, Ok(None)) {
            if let Err(ref error) = resume
                && (is_owner_fencing_error(error) || error.status == 503)
            {
                return Err(error.clone());
            }
            let committed = self.service.prefix(query, &self.ctx).await?;
            self.acknowledge(state, &committed, expected_owner.as_ref())
                .await?;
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
        self.verify_owner_lease(state, expected_owner.as_ref())
            .await?;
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
        if let Err(ref error) = res
            && (is_owner_fencing_error(error) || error.status == 503)
        {
            return Err(error.clone());
        }
        let committed = self.service.prefix(query, &self.ctx).await?;
        self.acknowledge(state, &committed, expected_owner.as_ref())
            .await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApiConfig;
    use aifina_ports::{
        BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, EgressResponse, QueryPage,
        QueryRequest, SemanticQuery,
    };
    use serde_json::json;
    use std::sync::{
        Mutex as StdMutex,
        atomic::{AtomicI64, AtomicUsize, Ordering},
    };
    use aifina_store_sqlite::adapters::finbridge::fixtures::{
        facts::signed_payload, service as fixture_service,
    };

    fn active_lease(owner: &str, generation: u64) -> OwnerLease {
        OwnerLease {
            owner: owner.into(),
            generation,
            state: OwnerState::Active,
            operation_ref: format!("op-act-{generation}"),
            updated_at: 1_700_000_000_000,
        }
    }

    fn frozen_lease(owner: &str, generation: u64) -> OwnerLease {
        OwnerLease {
            owner: owner.into(),
            generation,
            state: OwnerState::Frozen,
            operation_ref: format!("op-frz-{generation}"),
            updated_at: 1_700_000_000_001,
        }
    }

    type OwnerQueryHook = Box<dyn Fn(usize) + Send + Sync>;

    struct ModelState {
        processed: AtomicI64,
        pending: AtomicI64,
        confirmed: AtomicI64,
        owner_lease: StdMutex<Option<OwnerLease>>,
        owner_query_error: StdMutex<Option<ProblemDetails>>,
        raw_owner_override: StdMutex<Option<Value>>,
        on_owner_query: StdMutex<Option<OwnerQueryHook>>,
        owner_queries: AtomicUsize,
        confirm_calls: AtomicUsize,
        confirm_error: StdMutex<Option<ProblemDetails>>,
        late_acks: StdMutex<Vec<Value>>,
        post_calls: AtomicUsize,
        get_calls: AtomicUsize,
    }

    impl ModelState {
        fn new(p: i64, q: i64, c: i64, lease: Option<OwnerLease>) -> Arc<Self> {
            Arc::new(Self {
                processed: AtomicI64::new(p),
                pending: AtomicI64::new(q),
                confirmed: AtomicI64::new(c),
                owner_lease: StdMutex::new(lease),
                owner_query_error: StdMutex::new(None),
                raw_owner_override: StdMutex::new(None),
                on_owner_query: StdMutex::new(None),
                owner_queries: AtomicUsize::new(0),
                confirm_calls: AtomicUsize::new(0),
                confirm_error: StdMutex::new(None),
                late_acks: StdMutex::new(Vec::new()),
                post_calls: AtomicUsize::new(0),
                get_calls: AtomicUsize::new(0),
            })
        }

        fn counts(&self) -> (usize, usize, usize, usize) {
            (
                self.post_calls.load(Ordering::Acquire),
                self.get_calls.load(Ordering::Acquire),
                self.confirm_calls.load(Ordering::Acquire),
                self.late_acks.lock().unwrap().len(),
            )
        }
    }

    struct ModelBus(Arc<ModelState>);
    impl CommandBus for ModelBus {
        fn dispatch<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            env: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            Box::pin(async move {
                match env.command_key.as_str() {
                    "finbridge.confirm_ack" => {
                        self.0.confirm_calls.fetch_add(1, Ordering::AcqRel);
                        if let Some(err) = self.0.confirm_error.lock().unwrap().clone() {
                            return Err(err);
                        }
                        let cursor = env.payload["cursor"]
                            .as_str()
                            .and_then(|s| s.parse::<i64>().ok())
                            .or_else(|| env.payload["cursor"].as_i64())
                            .unwrap_or_default();
                        self.0.confirmed.store(cursor, Ordering::Release);
                        Ok(CommandReceipt {
                            cmd_receipt_id: CommandReceiptId::generate(),
                            status_code: 200,
                            idempotency_replayed: false,
                            data: json!({"outcome": "CONFIRMED"}),
                        })
                    }
                    "finbridge.owner_control" => {
                        if env.payload["action"] == "ARCHIVE_LATE_ACK" {
                            self.0.late_acks.lock().unwrap().push(env.payload);
                            return Ok(CommandReceipt {
                                cmd_receipt_id: CommandReceiptId::generate(),
                                status_code: 200,
                                idempotency_replayed: false,
                                data: json!({"outcome": "LATE_ACK_ARCHIVED"}),
                            });
                        }
                        Err(invalid("unexpected owner_control action"))
                    }
                    "finbridge.configure" => Ok(CommandReceipt {
                        cmd_receipt_id: CommandReceiptId::generate(),
                        status_code: 200,
                        idempotency_replayed: false,
                        data: json!({"outcome": "CONFIGURED"}),
                    }),
                    other => Err(invalid(format!("unexpected command: {other}"))),
                }
            })
        }
    }

    struct ModelQuery(Arc<ModelState>);
    impl SemanticQuery for ModelQuery {
        fn execute<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            req: QueryRequest,
        ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                let data = if req.filters.get("ownerOnly").is_some() {
                    let n = self.0.owner_queries.fetch_add(1, Ordering::AcqRel) + 1;
                    if let Some(hook) = self.0.on_owner_query.lock().unwrap().as_ref() {
                        hook(n);
                    }
                    if let Some(err) = self.0.owner_query_error.lock().unwrap().clone() {
                        return Err(err);
                    }
                    if let Some(raw) = self.0.raw_owner_override.lock().unwrap().clone() {
                        raw
                    } else {
                        let lease = self.0.owner_lease.lock().unwrap().clone();
                        json!({
                            "streamId": "ext_stream",
                            "ownerLease": lease,
                            "history": [],
                        })
                    }
                } else if req.filters.get("progressOnly").is_some() {
                    json!({
                        "processed": self.0.processed.load(Ordering::Acquire).to_string(),
                        "pending": self.0.pending.load(Ordering::Acquire).to_string(),
                        "confirmed": self.0.confirmed.load(Ordering::Acquire).to_string(),
                    })
                } else if req.filters.get("chartOn").is_some() {
                    json!({"ready": true, "stockVersion": "3"})
                } else {
                    Value::Null
                };
                Ok(QueryPage {
                    data,
                    next_cursor: None,
                })
            })
        }
    }

    struct ModelEgress {
        donor_key: SigningKey,
        model: Arc<ModelState>,
        on_post: StdMutex<Option<Box<dyn Fn() + Send + Sync>>>,
    }

    impl EgressPort for ModelEgress {
        fn send_signed_or_pinned_request<'a>(
            &'a self,
            req: &'a EgressRequest,
        ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
            Box::pin(async move {
                match req.method {
                    EgressHttpMethod::Post => {
                        self.model.post_calls.fetch_add(1, Ordering::AcqRel);
                        if let Some(hook) = self.on_post.lock().unwrap().as_ref() {
                            hook();
                        }
                        let cursor = self.model.pending.load(Ordering::Acquire).to_string();
                        let receipt = json!({
                            "schema": "finbridge.accounting.ack_receipt.v1",
                            "environment": "prod",
                            "tenantRef": "tenant",
                            "subscriberRef": "accounting",
                            "installationRef": "inst_cloud_ru1",
                            "sellerRef": "seller_example_ooo",
                            "ackedCursorSeq": cursor,
                        });
                        let signed = signed_payload(&self.donor_key, 0, &receipt);
                        Ok(EgressResponse {
                            status_code: 200,
                            headers: [(
                                SIGNATURE.into(),
                                signed["signature"].as_str().unwrap().into(),
                            )]
                            .into(),
                            body_bytes: canonicalize_jcs_bytes(&receipt).unwrap(),
                        })
                    }
                    EgressHttpMethod::Get => {
                        self.model.get_calls.fetch_add(1, Ordering::AcqRel);
                        let after = self.model.processed.load(Ordering::Acquire).to_string();
                        let page = json!({
                            "schema": "finbridge.accounting.page.v1",
                            "tenantRef": "tenant",
                            "subscriberRef": "accounting",
                            "installationRef": "inst_cloud_ru1",
                            "environment": "prod",
                            "sellerRef": "seller_example_ooo",
                            "afterCursor": after,
                            "throughCursor": after,
                            "limit": 2,
                            "count": 0,
                            "facts": [],
                        });
                        let signed = signed_payload(&self.donor_key, 0, &page);
                        Ok(EgressResponse {
                            status_code: 200,
                            headers: [(
                                SIGNATURE.into(),
                                signed["signature"].as_str().unwrap().into(),
                            )]
                            .into(),
                            body_bytes: canonicalize_jcs_bytes(&page).unwrap(),
                        })
                    }
                    EgressHttpMethod::Put => Err(invalid("unexpected PUT method")),
                }
            })
        }
    }

    fn build_harness(
        model: Arc<ModelState>,
        claimed_owner: Option<(&str, u64)>,
        on_post: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> (Arc<ApiState>, Arc<Subscription>) {
        let donor_key = SigningKey::from_bytes(&[19; 32]);
        let mut ctx = TenantCtx {
            tenant_id: aifina_core::TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            org_id: aifina_core::OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            actor_id: aifina_core::ActorId::from_parts(1_700_000_000_000, 0, 1),
            actor_kind: aifina_core::ActorKind::Service,
            session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 1),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let svc = fixture_service(&ctx, &donor_key);
        match claimed_owner {
            Some((owner, generation)) => svc.admission.bind_owner(owner, generation),
            None => svc.admission.clear_owner(),
        }
        ctx.actor_id = svc.actor.clone();
        ctx.active_role_id = svc.role.clone();
        let egress = Arc::new(ModelEgress {
            donor_key: donor_key.clone(),
            model: model.clone(),
            on_post: StdMutex::new(on_post),
        });
        let transport = FinBridgeTransport::new(
            "https://subledger.test",
            "ab".repeat(32),
            "billing".into(),
            SigningKey::from_bytes(&[1; 32]),
            egress,
        )
        .unwrap();
        let sub = Arc::new(Subscription::new(svc, ctx, transport, 2).unwrap());
        let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        state.command_bus = Arc::new(ModelBus(model.clone()));
        state.semantic_query = Arc::new(ModelQuery(model));
        state
            .wire_verifying_keys
            .insert("billing".into(), donor_key.verifying_key());
        (Arc::new(state.with_finbridge(vec![sub.clone()])), sub)
    }

    #[tokio::test]
    async fn tick_stops_before_post_when_registry_unavailable_or_owner_invalid() {
        // 1. Registry unavailable (503) on restart with pending ACK 42 (C=41): 0 POST, 0 GET, C unchanged.
        let model = ModelState::new(42, 42, 41, Some(active_lease("old", 7)));
        *model.owner_query_error.lock().unwrap() = Some(
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "owner registry unavailable",
            )
            .with_status(503),
        );
        let (state, sub) = build_harness(model.clone(), Some(("old", 7)), None);
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (503, "aifina.infra.upstream_unavailable")
        );
        assert_eq!(model.counts(), (0, 0, 0, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);

        // 2. Restored copy with active lease and unverified worker (claimed == None, J29).
        let model = ModelState::new(42, 42, 41, Some(active_lease("old", 7)));
        let (state, sub) = build_harness(model.clone(), None, None);
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.finbridge.owner_unverified")
        );
        assert_eq!(model.counts(), (0, 0, 0, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);

        // 3. Stale owner old/7 after handover to new/8 (J27).
        let model = ModelState::new(42, 42, 41, Some(active_lease("new", 8)));
        let (state, sub) = build_harness(model.clone(), Some(("old", 7)), None);
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.finbridge.stale_owner_generation")
        );
        assert_eq!(model.counts(), (0, 0, 0, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);

        // 4. Frozen lease at old/7 (J27/J29).
        let model = ModelState::new(42, 42, 41, Some(frozen_lease("old", 7)));
        let (state, sub) = build_harness(model.clone(), Some(("old", 7)), None);
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.finbridge.owner_frozen")
        );
        assert_eq!(model.counts(), (0, 0, 0, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);

        // 5. Claimed owner old/7 with no persisted lease in storage.
        let model = ModelState::new(42, 42, 41, None);
        let (state, sub) = build_harness(model.clone(), Some(("old", 7)), None);
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.finbridge.owner_unactivated")
        );
        assert_eq!(model.counts(), (0, 0, 0, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);

        // 6. Malformed owner state payload fails closed.
        let model = ModelState::new(42, 42, 41, Some(active_lease("old", 7)));
        *model.raw_owner_override.lock().unwrap() = Some(json!({"streamId": "ext_stream"}));
        let (state, sub) = build_harness(model.clone(), Some(("old", 7)), None);
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.finbridge.invalid_contract")
        );
        assert_eq!(model.counts(), (0, 0, 0, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);
    }

    #[tokio::test]
    async fn tick_rechecks_owner_before_post_and_archives_delayed_response_after_handover() {
        // 1. Handover occurs between tick entry and pre-POST check -> 0 POST sent.
        let model = ModelState::new(42, 42, 41, Some(active_lease("old", 7)));
        let hook_model = model.clone();
        *model.on_owner_query.lock().unwrap() = Some(Box::new(move |n| {
            if n == 2 {
                *hook_model.owner_lease.lock().unwrap() = Some(active_lease("new", 8));
            }
        }));
        let (state, sub) = build_harness(model.clone(), Some(("old", 7)), None);
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.finbridge.stale_owner_generation")
        );
        assert_eq!(model.counts(), (0, 0, 0, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);

        // 2. Handover occurs while POST is in flight -> late ACK archived, confirm skipped, C stays 41.
        let model = ModelState::new(42, 42, 41, Some(active_lease("old", 7)));
        let hook_model = model.clone();
        let (state, sub) = build_harness(
            model.clone(),
            Some(("old", 7)),
            Some(Box::new(move || {
                *hook_model.owner_lease.lock().unwrap() = Some(active_lease("new", 8));
            })),
        );
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.finbridge.stale_owner_generation")
        );
        assert_eq!(model.counts(), (1, 0, 0, 1));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);
        let archived = model.late_acks.lock().unwrap()[0].clone();
        assert_eq!(archived["owner"], "old");
        assert_eq!(archived["generation"], 7);
        assert_eq!(archived["cursor"], "42");
        assert_eq!(archived["operationRef"], "late-ack:old:gen7:cursor42");

        // 3. Registry becomes unavailable (503) right after POST -> confirm skipped, C stays 41.
        let model = ModelState::new(42, 42, 41, Some(active_lease("old", 7)));
        let hook_model = model.clone();
        let (state, sub) = build_harness(
            model.clone(),
            Some(("old", 7)),
            Some(Box::new(move || {
                *hook_model.owner_query_error.lock().unwrap() = Some(
                    ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "registry lost after POST",
                    )
                    .with_status(503),
                );
            })),
        );
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (503, "aifina.infra.upstream_unavailable")
        );
        assert_eq!(model.counts(), (1, 0, 0, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);

        // 4. Confirm TOCTOU race (storage freezes between post-POST read and commit) -> late ACK archived.
        let model = ModelState::new(42, 42, 41, Some(active_lease("old", 7)));
        *model.confirm_error.lock().unwrap() = Some(owner_denied(
            "aifina.finbridge.owner_frozen",
            "frozen in tx",
        ));
        let (state, sub) = build_harness(model.clone(), Some(("old", 7)), None);
        let err = sub.tick(&state).await.unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.finbridge.owner_frozen")
        );
        assert_eq!(model.counts(), (1, 0, 1, 1));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 41);

        // 5. Verified active owner retries pending ACK 42, confirms C=42, then polls GET.
        let model = ModelState::new(42, 42, 41, Some(active_lease("old", 7)));
        let (state, sub) = build_harness(model.clone(), Some(("old", 7)), None);
        let outcome = sub.tick_with_outcome(&state).await.unwrap();
        assert_eq!(outcome, FinBridgePollOutcome::NoNewData { cursor: 42 });
        assert_eq!(model.counts(), (1, 1, 1, 0));
        assert_eq!(model.confirmed.load(Ordering::Acquire), 42);
    }
}
