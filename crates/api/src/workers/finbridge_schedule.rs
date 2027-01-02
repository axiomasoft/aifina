//! Maintenance, poll observability, and exact-cursor reconciliation for one admitted subscription.
use super::*;
use aifina_store_sqlite::adapters::finbridge::service::{RECOGNIZE, REPLAY, SignedCheckpoint};
use serde_json::json;

/// Outcome of one subscription poll cycle for status reporting and logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinBridgePollOutcome {
    /// Resumed a durable or backpressured collection before issuing a new GET.
    Resumed {
        /// Last committed cursor after resuming.
        through_cursor: i64,
    },
    /// Producer returned an empty page at `cursor` (`count = 0`).
    NoNewData {
        /// Last successful cursor position.
        cursor: i64,
    },
    /// Producer returned a verified page advancing from `after_cursor` to `through_cursor`.
    Polled {
        /// Requested exclusive starting cursor.
        after_cursor: i64,
        /// Inclusive through cursor of the ingested page.
        through_cursor: i64,
        /// Number of facts contained in the page.
        fact_count: usize,
    },
}

impl FinBridgePollOutcome {
    /// Human-readable status label.
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Resumed { .. } => "Возобновлено",
            Self::NoNewData { .. } => "Нет новых данных",
            Self::Polled { .. } => "Получены данные",
        }
    }

    /// Last successful cursor observed by this outcome.
    pub const fn cursor(&self) -> i64 {
        match self {
            Self::Resumed { through_cursor } | Self::Polled { through_cursor, .. } => {
                *through_cursor
            }
            Self::NoNewData { cursor } => *cursor,
        }
    }

    /// Number of facts in the page (if known).
    pub const fn fact_count(&self) -> Option<usize> {
        match self {
            Self::NoNewData { .. } => Some(0),
            Self::Polled { fact_count, .. } => Some(*fact_count),
            Self::Resumed { .. } => None,
        }
    }
}

/// Observable state of the latest poll attempt for one subscription.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinBridgePollStatus {
    /// Human-readable status label (`"Нет новых данных"`, `"Получены данные"`, `"Нет доступа"`, etc.).
    pub label: &'static str,
    /// Last successful cursor position (preserved across subsequent errors).
    pub last_successful_cursor: Option<i64>,
    /// Fact count of the last successful page (`0` for `NoNewData`).
    pub last_page_count: Option<usize>,
    /// Error code from the most recent failed attempt, if any.
    pub last_error_code: Option<String>,
    /// Human-readable failure reason from the most recent failed attempt, if any.
    pub last_error_reason: Option<&'static str>,
}

pub(super) fn classify_poll_error(error: &ProblemDetails) -> &'static str {
    if error.status == 403 || error.code.starts_with("aifina.authz.") {
        "Нет доступа"
    } else if error.status == 503 || error.code == "aifina.infra.upstream_unavailable" {
        "Источник недоступен"
    } else {
        "Ошибка обмена"
    }
}

impl Subscription {
    pub(super) fn record_poll_success(&self, outcome: &FinBridgePollOutcome) {
        if let Ok(mut guard) = self.last_poll.lock() {
            *guard = Some(FinBridgePollStatus {
                label: outcome.label(),
                last_successful_cursor: Some(outcome.cursor()),
                last_page_count: outcome.fact_count(),
                last_error_code: None,
                last_error_reason: None,
            });
        }
    }

    pub(super) fn record_poll_error(&self, error: &ProblemDetails) -> (&'static str, Option<i64>) {
        let reason = classify_poll_error(error);
        let last_successful_cursor = if let Ok(mut guard) = self.last_poll.lock() {
            let prev_cursor = guard.as_ref().and_then(|s| s.last_successful_cursor);
            let prev_count = guard.as_ref().and_then(|s| s.last_page_count);
            *guard = Some(FinBridgePollStatus {
                label: reason,
                last_successful_cursor: prev_cursor,
                last_page_count: prev_count,
                last_error_code: Some(error.code.clone()),
                last_error_reason: Some(reason),
            });
            prev_cursor
        } else {
            None
        };
        (reason, last_successful_cursor)
    }

    /// Recheck route, credentials, required durable coverage and dated chart at each boot.
    pub async fn prepare(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        if let Err(problem) = self.check_binding(state) {
            self.service.revoke();
            self.check_owner(state)?;
            self.service
                .register_required(state.command_bus.as_ref(), &self.ctx)
                .await?;
            return Err(problem);
        }
        self.service
            .prepare(
                state.command_bus.as_ref(),
                state.semantic_query.as_ref(),
                &self.ctx,
            )
            .await
    }

    /// Reconcile each configured currency at the cursor and effects version read before GET.
    pub async fn reconcile(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        let _guard = self.serial.lock().await;
        self.authorize(state)?;
        let expected_owner = self.service.admission.claimed_owner();
        self.verify_owner_lease(state, expected_owner.as_ref())
            .await?;
        let route = self.service.checkpoint_route.as_ref().ok_or_else(denied)?;
        for &currency in &route.currencies {
            let data = self
                .service
                .inspect(state.semantic_query.as_ref(), &self.ctx, json!({}))
                .await?
                .data;
            let position = |name: &str| {
                data[name]
                    .as_str()
                    .ok_or_else(|| invalid("missing configured stream"))?
                    .parse::<i64>()
                    .map_err(invalid)
            };
            let cursor = position("processed")?;
            let version = position("effectVersion")?;
            let target = self
                .route_profile
                .balance_target(&self.service.source.source.seller_ref, cursor, currency)
                .map_err(invalid)?;
            let mut wire = self.service.source.request_envelope();
            wire.insert("method", "GET");
            wire.insert("target", &target);
            let Exchange {
                body,
                signature,
                request_signature,
                request_proof,
            } = self
                .exchange(state, EgressHttpMethod::Get, &target, wire)
                .await?;
            self.authorize(state)?;
            self.verify_owner_lease(state, expected_owner.as_ref())
                .await?;
            self.service
                .record_checkpoint(
                    state.command_bus.as_ref(),
                    &self.ctx,
                    SignedCheckpoint {
                        cursor,
                        version,
                        currency,
                        body,
                        signature,
                        request_signature,
                        request_proof,
                        origin: self.transport.origin.clone(),
                        pin: self.transport.pin.clone(),
                    },
                )
                .await?;
        }
        Ok(())
    }

    async fn maintenance(&self, state: &ApiState) -> Result<(), ProblemDetails> {
        let _guard = self.serial.lock().await;
        self.authorize(state)?;
        let expected_owner = self.service.admission.claimed_owner();
        self.verify_owner_lease(state, expected_owner.as_ref())
            .await?;
        let now = crate::middleware::current_epoch_secs(state)
            .checked_mul(1000)
            .ok_or_else(|| invalid("clock out of range"))?;
        let date = aifina_core::BusinessDate::from_utc_ms(now).map_err(invalid)?;
        let debt = self
            .service
            .inspect(
                state.semantic_query.as_ref(),
                &self.ctx,
                json!({"dueOn":date}),
            )
            .await?
            .data;
        for (field, key) in [("openings", REPLAY), ("due", RECOGNIZE)] {
            for row in debt[field].as_array().into_iter().flatten() {
                self.authorize(state)?;
                self.verify_owner_lease(state, expected_owner.as_ref())
                    .await?;
                let mut ctx = self.ctx.clone();
                ctx.correlation_id = CommandReceiptId::generate();
                let payload = if key == REPLAY {
                    json!({"opening":row["id"],"attempt":ctx.correlation_id})
                } else {
                    json!({"invoice":row["source_fact_ref"],"date":row["recognition_date"],"attempt":ctx.correlation_id})
                };
                self.service
                    .dispatch(state.command_bus.as_ref(), &ctx, key, payload)
                    .await?;
            }
        }
        Ok(())
    }

    /// Hosted workers run after boot admission and share its ordered shutdown token.
    pub async fn serve(&self, state: &ApiState, stop: CancellationToken) {
        let mut daily = tokio::time::interval(Duration::from_secs(86400));
        daily.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut poll = tokio::time::interval(Duration::from_secs(60));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let checkpoint = tokio::select! {biased; ()=stop.cancelled()=>break,
            _=poll.tick()=>false,_=daily.tick()=>true,()=self.wake.notified()=>false};
            let work = async {
                if checkpoint {
                    self.reconcile(state)
                        .await
                        .map(|()| None::<FinBridgePollOutcome>)
                        .map_err(|error| (false, error))
                } else {
                    let outcome = self
                        .tick_with_outcome(state)
                        .await
                        .map_err(|error| (false, error))?;
                    self.maintenance(state)
                        .await
                        .map_err(|error| (true, error))?;
                    Ok(Some(outcome))
                }
            };
            tokio::select! { biased; ()=stop.cancelled()=>break,
                result=work=>match result {
                    Ok(None) => tracing::info!(
                        route_profile = self.route_profile(),
                        "FinBridge reconciliation checkpoint completed"
                    ),
                    Ok(Some(FinBridgePollOutcome::NoNewData { cursor })) => tracing::info!(
                        status = "no_new_data",
                        label = "Нет новых данных",
                        route_profile = self.route_profile(),
                        cursor,
                        last_successful_cursor = cursor,
                        fact_count = 0usize,
                        "FinBridge subscription poll completed"
                    ),
                    Ok(Some(FinBridgePollOutcome::Polled {
                        after_cursor,
                        through_cursor,
                        fact_count,
                    })) => tracing::info!(
                        status = "polled",
                        label = "Получены данные",
                        route_profile = self.route_profile(),
                        after_cursor,
                        through_cursor,
                        last_successful_cursor = through_cursor,
                        fact_count,
                        "FinBridge subscription poll completed"
                    ),
                    Ok(Some(FinBridgePollOutcome::Resumed { through_cursor })) => tracing::info!(
                        status = "resumed",
                        label = "Возобновлено",
                        route_profile = self.route_profile(),
                        through_cursor,
                        last_successful_cursor = through_cursor,
                        "FinBridge subscription poll completed"
                    ),
                    Err((maintenance, error)) => {
                        let reason = classify_poll_error(&error);
                        let last_successful_cursor = self
                            .last_poll_status()
                            .and_then(|s| s.last_successful_cursor);
                        tracing::warn!(
                            code = %error.code,
                            status = error.status,
                            reason,
                            checkpoint,
                            maintenance,
                            route_profile = self.route_profile(),
                            ?last_successful_cursor,
                            "FinBridge subscription work failed"
                        );
                    }
                }
            }
        }
        self.service.revoke();
    }
}

/// Result of checking boot admission across the process FinBridge registry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinBridgeAdmissionReport {
    /// Total subscriptions registered in `ApiState::finbridge`.
    pub registered: usize,
    /// Subscriptions admitted and scheduled for polling (even without wakeup hints).
    pub admitted: usize,
    /// Subscriptions refused during boot admission.
    pub denied: usize,
    /// Problem codes reported by refused subscriptions.
    pub refusal_reasons: Vec<String>,
}

/// Prepare registered subscriptions after authority boot and return an admission report.
pub async fn start_finbridge_with_report(
    state: Arc<ApiState>,
    stop: CancellationToken,
) -> (FinBridgeAdmissionReport, tokio::task::JoinHandle<()>) {
    let mut workers = tokio::task::JoinSet::new();
    let mut report = FinBridgeAdmissionReport {
        registered: state.finbridge.len(),
        ..FinBridgeAdmissionReport::default()
    };
    for subscription in &state.finbridge {
        if let Err(problem) = subscription.prepare(&state).await {
            report.denied += 1;
            report.refusal_reasons.push(problem.code.clone());
            tracing::warn!(
                code = %problem.code,
                reason = "Нет доступа",
                route_profile = subscription.route_profile(),
                "FinBridge subscription admission refused"
            );
            continue;
        }
        report.admitted += 1;
        tracing::info!(
            route_profile = subscription.route_profile(),
            "FinBridge subscription admitted for scheduled polling"
        );
        let (worker, host, token) = (subscription.clone(), state.clone(), stop.clone());
        workers.spawn(async move { worker.serve(&host, token).await });
    }
    let handle = tokio::spawn(async move {
        stop.cancelled().await;
        while let Some(joined) = workers.join_next().await {
            if let Err(error) = joined {
                tracing::error!(%error, "FinBridge worker exited abnormally");
            }
        }
    });
    (report, handle)
}

/// Prepare registered subscriptions after authority boot and join them on shutdown.
pub async fn start_finbridge(
    state: Arc<ApiState>,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    start_finbridge_with_report(state, stop).await.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApiConfig;
    use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
    use aifina_ports::{
        BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, EgressPort, EgressRequest,
        EgressResponse, QueryPage, QueryRequest, SemanticQuery,
    };
    use aifina_store_sqlite::adapters::finbridge::fixtures::{
        facts::{signed_fact, signed_payload},
        service,
    };
    use ed25519_dalek::SigningKey;
    use std::sync::{
        Mutex,
        atomic::{AtomicI64, AtomicU8, Ordering},
    };
    use tokio::sync::Notify;

    struct StubBus {
        processed: Arc<AtomicI64>,
    }
    impl CommandBus for StubBus {
        fn dispatch<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            env: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            Box::pin(async move {
                let data = match env.command_key.as_str() {
                    "finbridge.retain" => json!({"index": 0}),
                    "finbridge.ingest" => {
                        self.processed.fetch_add(1, Ordering::AcqRel);
                        json!({"outcome": "POSTED"})
                    }
                    _ => json!({"outcome": "OK"}),
                };
                Ok(CommandReceipt {
                    cmd_receipt_id: CommandReceiptId::generate(),
                    status_code: 200,
                    idempotency_replayed: false,
                    data,
                })
            })
        }
    }

    struct ProgressQuery {
        processed: Arc<AtomicI64>,
    }
    impl SemanticQuery for ProgressQuery {
        fn execute<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            req: QueryRequest,
        ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                let p = self.processed.load(Ordering::Acquire).to_string();
                let data = if req.filters.get("chartOn").is_some() {
                    json!({"ready": true, "stockVersion": "3"})
                } else if req.filters.get("progressOnly").is_some() {
                    json!({"processed": p, "pending": p, "confirmed": p})
                } else {
                    json!(null)
                };
                Ok(QueryPage {
                    data,
                    next_cursor: None,
                })
            })
        }
    }

    struct ScriptedEgress {
        donor_key: SigningKey,
        mode: AtomicU8,
        hit: Notify,
        calls: AtomicU8,
    }
    impl EgressPort for ScriptedEgress {
        fn send_signed_or_pinned_request<'a>(
            &'a self,
            _req: &'a EgressRequest,
        ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::AcqRel);
                let mode = self.mode.load(Ordering::Acquire);
                let reply = match mode {
                    0 => {
                        let page = json!({
                            "schema": "finbridge.accounting.page.v1",
                            "tenantRef": "tenant",
                            "subscriberRef": "accounting",
                            "installationRef": "inst_cloud_ru1",
                            "environment": "prod",
                            "sellerRef": "seller_example_ooo",
                            "afterCursor": "40",
                            "throughCursor": "40",
                            "limit": 2,
                            "count": 0,
                            "facts": []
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
                    1 => {
                        let facts = [41_i64, 42_i64]
                            .into_iter()
                            .map(|c| {
                                let signed = signed_fact(&self.donor_key, 0, 0, |f| {
                                    f["cursorSeq"] = json!(c.to_string());
                                    aifina_store_sqlite::adapters::finbridge::fixtures::facts::change_identity(
                                        f,
                                        &format!("pay_01JEF901A2B3C4D5E6F7G8{c:04}"),
                                    );
                                });
                                serde_json::from_str::<Value>(signed["body"].as_str().unwrap())
                                    .unwrap()
                            })
                            .collect::<Vec<_>>();
                        let page = json!({
                            "schema": "finbridge.accounting.page.v1",
                            "tenantRef": "tenant",
                            "subscriberRef": "accounting",
                            "installationRef": "inst_cloud_ru1",
                            "environment": "prod",
                            "sellerRef": "seller_example_ooo",
                            "afterCursor": "40",
                            "throughCursor": "42",
                            "limit": 2,
                            "count": 2,
                            "facts": facts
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
                    _ => Ok(EgressResponse {
                        status_code: 503,
                        headers: Default::default(),
                        body_bytes: Vec::new(),
                    }),
                };
                self.hit.notify_waiters();
                reply
            })
        }
    }

    #[derive(Clone, Default)]
    struct CaptureWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for CaptureWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn poll_reports_no_new_data_cursor_and_preserves_cursor_across_refusal_and_503() {
        let donor_key = SigningKey::from_bytes(&[19; 32]);
        let processed = Arc::new(AtomicI64::new(40));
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
        let svc = service(&ctx, &donor_key);
        ctx.actor_id = svc.actor.clone();
        ctx.active_role_id = svc.role.clone();
        let egress = Arc::new(ScriptedEgress {
            donor_key: donor_key.clone(),
            mode: AtomicU8::new(0),
            hit: Notify::new(),
            calls: AtomicU8::new(0),
        });
        let transport = FinBridgeTransport::new(
            "https://subledger.test",
            "ab".repeat(32),
            "billing".into(),
            SigningKey::from_bytes(&[1; 32]),
            egress.clone(),
        )
        .unwrap();
        let sub = Arc::new(Subscription::new(svc, ctx, transport, 2).unwrap());
        let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        state.command_bus = Arc::new(StubBus {
            processed: processed.clone(),
        });
        state.semantic_query = Arc::new(ProgressQuery {
            processed: processed.clone(),
        });
        state
            .wire_verifying_keys
            .insert("billing".into(), donor_key.verifying_key());
        let state = Arc::new(state.with_finbridge(vec![sub.clone()]));
        sub.prepare(&state).await.unwrap();

        // 1. Empty page -> "Нет новых данных" with cursor 40 logged via serve().
        let logs = Arc::new(Mutex::new(Vec::new()));
        let writer = CaptureWriter(logs.clone());
        let dispatch = tracing::Dispatch::new(
            tracing_subscriber::fmt()
                .with_writer(move || writer.clone())
                .with_ansi(false)
                .finish(),
        );
        let stop = CancellationToken::new();
        let stopper_sub = sub.clone();
        let stopper_egress = egress.clone();
        let stopper_stop = stop.clone();
        let stopper_logs = logs.clone();
        let stopper = tokio::spawn(async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    let done = stopper_egress.calls.load(Ordering::Acquire) > 0
                        && stopper_sub.last_poll_status().is_some()
                        && String::from_utf8_lossy(&stopper_logs.lock().unwrap())
                            .contains("Нет новых данных");
                    if done {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            stopper_stop.cancel();
        });
        let fut = sub.serve(&state, stop.clone());
        tokio::pin!(fut);
        futures_util::future::poll_fn(|cx| {
            tracing::dispatcher::with_default(&dispatch, || fut.as_mut().poll(cx))
        })
        .await;
        stopper.await.unwrap();
        assert_eq!(
            sub.last_poll_status(),
            Some(FinBridgePollStatus {
                label: "Нет новых данных",
                last_successful_cursor: Some(40),
                last_page_count: Some(0),
                last_error_code: None,
                last_error_reason: None,
            })
        );
        let captured = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
        assert!(captured.contains("Нет новых данных"), "{captured}");
        assert!(captured.contains("last_successful_cursor=40"), "{captured}");

        // 2. Non-empty page -> advances last_successful_cursor to 42 with fact_count 2.
        sub.prepare(&state).await.unwrap();
        egress.mode.store(1, Ordering::Release);
        let outcome = sub.tick_with_outcome(&state).await.unwrap();
        assert_eq!(
            outcome,
            FinBridgePollOutcome::Polled {
                after_cursor: 40,
                through_cursor: 42,
                fact_count: 2,
            }
        );
        assert_eq!(outcome.label(), "Получены данные");
        assert_eq!(
            sub.last_poll_status(),
            Some(FinBridgePollStatus {
                label: "Получены данные",
                last_successful_cursor: Some(42),
                last_page_count: Some(2),
                last_error_code: None,
                last_error_reason: None,
            })
        );

        // 3. Upstream 503 -> "Источник недоступен", preserving cursor 42.
        egress.mode.store(2, Ordering::Release);
        let err_503 = sub.tick_with_outcome(&state).await.unwrap_err();
        assert_eq!(err_503.status, 503);
        assert_eq!(err_503.code, "aifina.infra.upstream_unavailable");
        assert_eq!(
            sub.last_poll_status(),
            Some(FinBridgePollStatus {
                label: "Источник недоступен",
                last_successful_cursor: Some(42),
                last_page_count: Some(2),
                last_error_code: Some("aifina.infra.upstream_unavailable".to_owned()),
                last_error_reason: Some("Источник недоступен"),
            })
        );

        // 4. Admission denied (production_fail_closed=true) -> "Нет доступа", preserving cursor 42.
        state.production_fail_closed.store(true, Ordering::Release);
        let err_403 = sub.tick_with_outcome(&state).await.unwrap_err();
        assert_eq!(err_403.status, 403);
        assert_eq!(err_403.code, "aifina.authz.access_denied");
        assert_eq!(
            sub.last_poll_status(),
            Some(FinBridgePollStatus {
                label: "Нет доступа",
                last_successful_cursor: Some(42),
                last_page_count: Some(2),
                last_error_code: Some("aifina.authz.access_denied".to_owned()),
                last_error_reason: Some("Нет доступа"),
            })
        );
    }

    #[tokio::test]
    async fn reconcile_refuses_frozen_owner_before_egress() {
        struct FrozenOwnerQuery;
        impl SemanticQuery for FrozenOwnerQuery {
            fn execute<'a>(
                &'a self,
                _ctx: &'a TenantCtx,
                req: QueryRequest,
            ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
                Box::pin(async move {
                    let data = if req.filters.get("chartOn").is_some() {
                        json!({"ready": true, "stockVersion": "3"})
                    } else if req.filters.get("progressOnly").is_some() {
                        json!({"processed": "40", "pending": "40", "confirmed": "40"})
                    } else if req.filters.get("ownerOnly").is_some() {
                        json!({
                            "ownerLease": {
                                "owner": "worker-a",
                                "generation": 2,
                                "state": "FROZEN",
                                "operationRef": "op-freeze-1",
                                "updatedAt": 1_700_000_000_000_i64
                            }
                        })
                    } else {
                        json!(null)
                    };
                    Ok(QueryPage {
                        data,
                        next_cursor: None,
                    })
                })
            }
        }

        let donor_key = SigningKey::from_bytes(&[23; 32]);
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
        let svc = service(&ctx, &donor_key);
        svc.admission.bind_owner("worker-a", 2);
        ctx.actor_id = svc.actor.clone();
        ctx.active_role_id = svc.role.clone();
        let egress = Arc::new(ScriptedEgress {
            donor_key: donor_key.clone(),
            mode: AtomicU8::new(0),
            hit: Notify::new(),
            calls: AtomicU8::new(0),
        });
        let transport = FinBridgeTransport::new(
            "https://subledger.test",
            "ab".repeat(32),
            "billing".into(),
            SigningKey::from_bytes(&[1; 32]),
            egress.clone(),
        )
        .unwrap();
        let sub = Arc::new(Subscription::new(svc, ctx, transport, 2).unwrap());
        let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        state.command_bus = Arc::new(StubBus {
            processed: Arc::new(AtomicI64::new(40)),
        });
        state.semantic_query = Arc::new(FrozenOwnerQuery);
        state
            .wire_verifying_keys
            .insert("billing".into(), donor_key.verifying_key());
        let state = Arc::new(state.with_finbridge(vec![sub.clone()]));
        let err = sub.reconcile(&state).await.unwrap_err();
        assert_eq!(err.code, "aifina.finbridge.owner_frozen");
        assert_eq!(egress.calls.load(Ordering::Acquire), 0);
    }
}
