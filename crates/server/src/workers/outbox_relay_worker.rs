//! Durable transactional outbox relay worker built on [`erp_sdk_runtime::EventRelayEngine`],
//! providing exactly-once inbox deduplication, exponential backoff retries, DLQ transition,
//! and optional `WsIntentHub` live mirroring.

use std::sync::Arc;
use std::time::Duration;

use aifina_api::ApiState;
use aifina_api::ws::WsIntentHub;
use aifina_core::{EventEnvelope, ProblemDetails};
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
                    let _ = self
                        .backend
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
    tokio::spawn(async move {
        let backend = if let Some(pg) = state.sdk_runtime.pg_domain_bundle() {
            OutboxRelayBackend::Pg {
                outbox: pg.outbox(),
                inbox: pg.inbox(),
            }
        } else if let Some(sq) = state.sdk_runtime.sqlite_domain_bundle() {
            OutboxRelayBackend::Sqlite {
                outbox: sq.outbox(),
                inbox: sq.inbox(),
            }
        } else {
            return;
        };
        let worker = OutboxRelayWorker::new(
            backend,
            RelayConfig::default(),
            Some(Arc::clone(&state.ws_hub)),
        );
        let dispatcher = NoopWsDispatcher;
        loop {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(interval) => {}
            }
            let now_ms = jiff::Timestamp::now().as_millisecond();
            if let Err(err) = worker.run_once(&dispatcher, now_ms).await {
                tracing::warn!(error = %err.detail, "outbox relay tick failed");
            }
        }
    })
}

struct NoopWsDispatcher;

impl RelayDispatcher for NoopWsDispatcher {
    fn matching_subscribers(&self, _event: &EventEnvelope) -> Vec<String> {
        Vec::new()
    }

    fn deliver<'a>(
        &'a self,
        _subscriber_id: &'a str,
        _event: &'a EventEnvelope,
    ) -> aifina_ports::BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async { Ok(()) })
    }
}
