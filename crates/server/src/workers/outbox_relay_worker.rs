//! Durable transactional outbox relay worker built on [`erp_sdk_runtime::EventRelayEngine`],
//! providing exactly-once inbox deduplication, exponential backoff retries, DLQ transition,
//! and optional `WsIntentHub` live mirroring.

use std::sync::Arc;
use std::time::Duration;

use aifina_api::ApiState;
use aifina_api::ws::WsIntentHub;
use aifina_core::{
    ActorId, ActorKind, EventEnvelope, EventKind, ProblemDetails, SessionId, TenantCtx,
};
use aifina_ports::events::EventPublisher;
use aifina_store_pg::sdk_adapters::{PgDurableOutbox, PgInboxStore};
use aifina_store_sqlite::sdk_adapters::{SqliteDurableOutbox, SqliteInboxStore};
use erp_sdk_runtime::{
    DurableOutboxPort, EventRelayEngine, InboxDeduplicationPort, RelayConfig, RelayDispatcher,
    RelayTickReport,
};
use tokio_util::sync::CancellationToken;

/// Dual-DB backend adapter supporting claim-release on failed delivery.
#[derive(Clone)]
pub enum OutboxRelayBackend {
    /// SQLite 3.54 `STRICT` outbox + inbox store.
    Sqlite {
        /// Durable outbox port.
        outbox: Arc<SqliteDurableOutbox>,
        /// Deduplicating inbox store.
        inbox: Arc<SqliteInboxStore>,
    },
    /// PostgreSQL 19 `FORCE RLS` outbox + inbox store.
    Pg {
        /// Durable outbox port.
        outbox: Arc<PgDurableOutbox>,
        /// Deduplicating inbox store.
        inbox: Arc<PgInboxStore>,
    },
}

impl OutboxRelayBackend {
    fn as_ports(&self) -> (Arc<dyn DurableOutboxPort>, Arc<dyn InboxDeduplicationPort>) {
        match self {
            Self::Sqlite { outbox, inbox } => (
                Arc::clone(outbox) as Arc<dyn DurableOutboxPort>,
                Arc::clone(inbox) as Arc<dyn InboxDeduplicationPort>,
            ),
            Self::Pg { outbox, inbox } => (
                Arc::clone(outbox) as Arc<dyn DurableOutboxPort>,
                Arc::clone(inbox) as Arc<dyn InboxDeduplicationPort>,
            ),
        }
    }

    // The relay port only supplies an org ID. Bind claims and releases to the same
    // tenant from the durable event so the routed inbox can open a fenced TenantTx.
    fn for_event(&self, event: &EventEnvelope) -> Self {
        match self {
            Self::Pg { outbox, inbox } if inbox.requires_relay_context() => {
                let meta = &event.meta;
                let ctx = TenantCtx {
                    tenant_id: meta.tenant_id.clone(),
                    org_id: meta.org_id.clone(),
                    actor_id: ActorId::generate(),
                    actor_kind: ActorKind::Service,
                    session_id: SessionId::generate(),
                    active_role_id: "sdk_outbox_relay".to_owned(),
                    policy_epoch: meta.policy_epoch,
                    staff_epoch: 1,
                    correlation_id: meta.correlation_id.clone(),
                    visible_direction_ids: String::new(),
                    read_sensitive: false,
                    operational_unit_id: None,
                    scope_attrs: Default::default(),
                };
                Self::Pg {
                    outbox: Arc::clone(outbox),
                    inbox: Arc::new(inbox.as_ref().clone().with_tenant(&ctx)),
                }
            }
            _ => self.clone(),
        }
    }

    async fn release_claim(
        &self,
        org_id: &str,
        subscriber_id: &str,
        event_id: &str,
    ) -> Result<(), ProblemDetails> {
        match self {
            Self::Sqlite { inbox, .. } => {
                inbox.release_claim(org_id, subscriber_id, event_id).await
            }
            Self::Pg { inbox, .. } => inbox.release_claim(org_id, subscriber_id, event_id).await,
        }
    }
}

/// Durable outbox relay worker with exponential backoff, inbox deduplication, and DLQ handling.
#[derive(Clone)]
pub struct OutboxRelayWorker {
    backend: OutboxRelayBackend,
    config: RelayConfig,
    ws_hub: Option<Arc<WsIntentHub>>,
}

impl OutboxRelayWorker {
    /// Constructs a new [`OutboxRelayWorker`].
    #[must_use]
    pub fn new(
        backend: OutboxRelayBackend,
        config: RelayConfig,
        ws_hub: Option<Arc<WsIntentHub>>,
    ) -> Self {
        Self {
            backend,
            config,
            ws_hub,
        }
    }

    /// Executes one claim -> inbox-dedup -> deliver -> retry/DLQ/ack cycle at `now_ms`.
    pub async fn run_once(
        &self,
        dispatcher: &dyn RelayDispatcher,
        now_ms: i64,
    ) -> Result<RelayTickReport, ProblemDetails> {
        let (outbox, inbox) = self.backend.as_ports();
        let engine = EventRelayEngine::new(Arc::clone(&outbox), Arc::clone(&inbox), self.config);
        let claimed = outbox
            .claim_batch(
                self.config.worker_id,
                now_ms,
                self.config.lease_ms,
                self.config.batch_size,
            )
            .await?;

        let mut report = RelayTickReport {
            claimed: claimed.len(),
            ..RelayTickReport::default()
        };

        for rec in claimed {
            let subs = dispatcher.matching_subscribers(&rec.event);
            let backend = if subs.is_empty() {
                self.backend.clone()
            } else {
                self.backend.for_event(&rec.event)
            };
            let (_, inbox) = backend.as_ports();
            let event_id_str = rec.event.meta.event_id.to_string();
            let mut failed: Option<String> = None;

            for sub in subs {
                let first = inbox
                    .try_claim(&rec.org_id, &sub, &event_id_str, now_ms)
                    .await?;
                if !first {
                    report.deduplicated += 1;
                    continue;
                }
                if let Err(err) = dispatcher.deliver(&sub, &rec.event).await {
                    // Release inbox claim so the next backoff attempt can re-deliver.
                    let _ = backend
                        .release_claim(&rec.org_id, &sub, &event_id_str)
                        .await;
                    failed = Some(format!("{sub}: {}: {}", err.code, err.detail));
                    break;
                }
            }

            match failed {
                None => {
                    outbox
                        .mark_dispatched(&rec.outbox_id, rec.fencing_token, now_ms)
                        .await?;
                    if let Some(hub) = &self.ws_hub {
                        let _ = hub.publish_event(
                            &rec.event.meta.org_id,
                            format!("org.{}.events", rec.event.meta.org_id),
                            rec.event.meta.event_type.clone(),
                            rec.event.payload.clone(),
                        );
                    }
                    report.dispatched += 1;
                }
                Some(reason) => {
                    // `claim_batch` already incremented `rec.attempt_count`.
                    if rec.attempt_count >= self.config.max_attempts {
                        outbox
                            .move_to_dlq(&rec.outbox_id, rec.fencing_token, now_ms, &reason)
                            .await?;
                        report.dead_lettered += 1;
                    } else {
                        let next_at = now_ms
                            .checked_add(engine.backoff_ms(rec.attempt_count))
                            .unwrap_or(i64::MAX);
                        outbox
                            .schedule_retry(&rec.outbox_id, rec.fencing_token, next_at, &reason)
                            .await?;
                        report.retried += 1;
                    }
                }
            }
        }
        Ok(report)
    }

    /// Computes capped exponential backoff in milliseconds for 1-based `attempt`.
    #[must_use]
    pub fn backoff_ms(&self, attempt: u32) -> i64 {
        let (outbox, inbox) = self.backend.as_ports();
        EventRelayEngine::new(outbox, inbox, self.config).backoff_ms(attempt)
    }
}

/// Spawns the periodic background outbox relay loop attached to `state`'s active Dual-DB bundle.
pub fn spawn(
    state: Arc<ApiState>,
    stop: CancellationToken,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    spawn_with_pg_relay_pools(state, Vec::new(), stop, interval)
}

/// Parses comma-separated relay DSNs and verifies every registered pod primary is covered
/// by a least-privilege `aifina_sdk_outbox_relay` pool.
pub async fn parse_and_verify_pg_relay_pools(
    raw_urls: Option<&str>,
    router: &aifina_store_pg::PlacementRouter,
) -> Result<Vec<sqlx::PgPool>, ProblemDetails> {
    let unconfigured = |detail: String| {
        ProblemDetails::from_code("aifina.storage.outbox_relay_unconfigured", detail)
            .with_status(503)
    };
    let urls: Vec<&str> = raw_urls
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .collect();
    if urls.is_empty() {
        return Err(unconfigured(
            "AIFINA_SDK_OUTBOX_RELAY_URLS is required for routed PG outbox relay".to_owned(),
        ));
    }
    let primaries = router.registered_pod_rw_pools();
    if primaries.is_empty() {
        return Err(unconfigured(
            "no registered PG primaries available for outbox relay verification".to_owned(),
        ));
    }
    let mut primary_targets = std::collections::BTreeSet::new();
    for (pod_id, pool) in primaries {
        let target: (Option<String>, Option<i32>, String) = sqlx::query_as(
            "SELECT host(inet_server_addr()), inet_server_port(), current_database()",
        )
        .fetch_one(&pool)
        .await
        .map_err(|e| unconfigured(format!("primary probe failed for pod `{pod_id}`: {e}")))?;
        primary_targets.insert(target);
    }

    let mut relay_pools = Vec::with_capacity(urls.len());
    let mut covered_targets = std::collections::BTreeSet::new();
    for (index, url) in urls.into_iter().enumerate() {
        if !(url.starts_with("postgres://") || url.starts_with("postgresql://")) {
            return Err(unconfigured(format!(
                "invalid URL scheme in AIFINA_SDK_OUTBOX_RELAY_URLS at index {index}"
            )));
        }
        let pool = sqlx::PgPool::connect(url).await.map_err(|e| {
            unconfigured(format!(
                "failed to connect relay pool at index {index}: {e}"
            ))
        })?;
        let (target, least_priv): ((Option<String>, Option<i32>, String), bool) = sqlx::query_as(
            "SELECT host(inet_server_addr()), inet_server_port(), current_database(),
                    NOT rolbypassrls AND NOT rolsuper
                    AND pg_has_role(current_user, 'aifina_sdk_outbox_relay', 'USAGE')
                    AND NOT EXISTS (
                        SELECT 1 FROM pg_roles app
                        WHERE app.rolname IN ('axioma_app', 'aifina_app')
                          AND pg_has_role(current_user, app.oid, 'MEMBER')
                    )
                    AND has_table_privilege('sdk_outbox', 'SELECT')
                    AND has_table_privilege('sdk_outbox', 'UPDATE')
             FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&pool)
        .await
        .map_err(|e| {
            unconfigured(format!(
                "relay privilege check failed at index {index}: {e}"
            ))
        })
        .map(|(h, p, d, ok): (Option<String>, Option<i32>, String, bool)| ((h, p, d), ok))?;
        if !least_priv {
            pool.close().await;
            return Err(unconfigured(format!(
                "relay pool at index {index} violates least-privilege aifina_sdk_outbox_relay policy"
            )));
        }
        covered_targets.insert(target);
        relay_pools.push(pool);
    }
    for target in &primary_targets {
        if !covered_targets.contains(target) {
            for pool in relay_pools {
                pool.close().await;
            }
            return Err(unconfigured(format!(
                "missing dedicated outbox relay pool covering primary database `{}`",
                target.2
            )));
        }
    }
    Ok(relay_pools)
}

/// Builds production relay workers and the host event-bus dispatcher.
pub fn build_production_relay_workers(
    state: &Arc<ApiState>,
    relay_pools: Vec<sqlx::PgPool>,
) -> Result<(Vec<OutboxRelayWorker>, Arc<dyn RelayDispatcher>), ProblemDetails> {
    let make_worker = |backend| OutboxRelayWorker::new(backend, RelayConfig::default(), None);
    let workers: Vec<_> = if let Some(pg) = state.sdk_runtime.pg_domain_bundle() {
        if !relay_pools.is_empty() {
            relay_pools
                .into_iter()
                .map(|pool| {
                    make_worker(OutboxRelayBackend::Pg {
                        outbox: Arc::new(PgDurableOutbox::new(pool)),
                        inbox: pg.inbox(),
                    })
                })
                .collect()
        } else if pg.backend().single_pool().is_some() {
            vec![make_worker(OutboxRelayBackend::Pg {
                outbox: pg.outbox(),
                inbox: pg.inbox(),
            })]
        } else {
            return Err(ProblemDetails::from_code(
                "aifina.storage.outbox_relay_unconfigured",
                "AIFINA_SDK_OUTBOX_RELAY_URLS is required for routed PG outbox relay",
            )
            .with_status(503));
        }
    } else if let Some(sq) = state.sdk_runtime.sqlite_domain_bundle() {
        vec![make_worker(OutboxRelayBackend::Sqlite {
            outbox: sq.outbox(),
            inbox: sq.inbox(),
        })]
    } else {
        Vec::new()
    };
    let dispatcher: Arc<dyn RelayDispatcher> = Arc::new(HostEventBusRelayDispatcher {
        host: Arc::clone(&state.sdk_runtime.host),
    });
    Ok((workers, dispatcher))
}

/// Each pod claims through its dedicated relay login and routes inbox writes by organization.
pub fn spawn_with_pg_relay_pools(
    state: Arc<ApiState>,
    relay_pools: Vec<sqlx::PgPool>,
    stop: CancellationToken,
    interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (workers, dispatcher) = match build_production_relay_workers(&state, relay_pools) {
            Ok(built) => built,
            Err(err) => {
                tracing::error!(error = %err.detail, "outbox relay not started");
                return;
            }
        };
        if workers.is_empty() {
            return;
        }
        // Independent loops keep a slow pod from delaying other pods' leases.
        let loops = workers.into_iter().enumerate().map(|(index, worker)| {
            let stop = stop.clone();
            let dispatcher = Arc::clone(&dispatcher);
            async move {
                loop {
                    tokio::select! {
                        _ = stop.cancelled() => return,
                        _ = tokio::time::sleep(interval) => {}
                    }
                    let now_ms = jiff::Timestamp::now().as_millisecond();
                    if let Err(err) = worker.run_once(dispatcher.as_ref(), now_ms).await {
                        tracing::warn!(index, error = %err.detail, "outbox relay tick failed");
                    }
                }
            }
        });
        futures_util::future::join_all(loops).await;
    })
}

struct HostEventBusRelayDispatcher {
    host: Arc<aifina_sdk::AifinaHost>,
}

impl RelayDispatcher for HostEventBusRelayDispatcher {
    fn matching_subscribers(&self, _event: &EventEnvelope) -> Vec<String> {
        vec!["aifina.core.event_bus_relay".to_owned()]
    }

    fn deliver<'a>(
        &'a self,
        _subscriber_id: &'a str,
        event: &'a EventEnvelope,
    ) -> aifina_ports::BoxFuture<'a, Result<(), ProblemDetails>> {
        let host = Arc::clone(&self.host);
        let mut local_event = event.clone();
        // Publish locally as Domain so ModularEventBus never re-enqueues into sdk_outbox,
        // and key per-subscriber durable inbox dedup strictly on the original event_id.
        local_event.meta.kind = EventKind::Domain;
        local_event.meta.idempotency_key = None;
        let ctx = TenantCtx {
            tenant_id: local_event.meta.tenant_id.clone(),
            org_id: local_event.meta.org_id.clone(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Service,
            session_id: SessionId::generate(),
            active_role_id: "sdk_outbox_relay".to_owned(),
            policy_epoch: local_event.meta.policy_epoch,
            staff_epoch: 1,
            correlation_id: local_event.meta.correlation_id.clone(),
            visible_direction_ids: String::new(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        Box::pin(async move { host.event_bus().publish(&ctx, local_event).await })
    }
}
