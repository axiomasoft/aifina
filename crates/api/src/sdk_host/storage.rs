//! Keep the registered SDK ports and their readiness probe on the same binding.
#![forbid(unsafe_code)]

use super::{ApiSdkRuntime, Arc, ProblemDetails, SdkDomainStoreMode};
use crate::sdk_domain_adapters::{register_pg_domain_ports, register_sqlite_domain_ports};
use aifina_core::{EventEnvelope, EventId, EventKind, EventMetadata, TenantCtx};
use aifina_ports::{BoxFuture, OutboxEvent, OutboxPort};
use aifina_sdk::erp_sdk_ports::{InboxClaimVerdict, InboxPort};
use aifina_store_pg::sdk_adapters::PgSdkAdapterBundle;
use aifina_store_sqlite::sdk_adapters::SqliteSdkAdapterBundle;
use erp_sdk_runtime::{DurableOutboxPort, InboxDeduplicationPort, ServiceContainer};
use std::sync::RwLock;
use std::sync::atomic::Ordering;

#[derive(Default)]
pub(super) struct DomainBundles {
    domain_pg: Option<PgSdkAdapterBundle>,
    domain_sqlite: Option<SqliteSdkAdapterBundle>,
}

pub(super) fn uninitialized(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.uninitialized", detail).with_status(503)
}

impl DomainBundles {
    pub(super) fn register(
        di: &ServiceContainer,
        mode: SdkDomainStoreMode,
    ) -> Result<Self, ProblemDetails> {
        match mode {
            SdkDomainStoreMode::PgRouted { router, admission } => Self::pg(
                di,
                PgSdkAdapterBundle::from_placement_router(router, admission),
            ),
            SdkDomainStoreMode::SqlitePersistent(bundle) => Self::sqlite(di, bundle),
            SdkDomainStoreMode::Unconfigured => Ok(Self::default()),
            #[cfg(any(test, feature = "test-support"))]
            SdkDomainStoreMode::TempSqlite => Ok(Self {
                domain_sqlite: Some(crate::sdk_domain_adapters::register_default_domain_ports(
                    di,
                )?),
                domain_pg: None,
            }),
        }
    }

    fn pg(di: &ServiceContainer, bundle: PgSdkAdapterBundle) -> Result<Self, ProblemDetails> {
        register_pg_domain_ports(di, &bundle)?;
        Ok(Self {
            domain_pg: Some(bundle),
            domain_sqlite: None,
        })
    }

    fn sqlite(
        di: &ServiceContainer,
        bundle: SqliteSdkAdapterBundle,
    ) -> Result<Self, ProblemDetails> {
        register_sqlite_domain_ports(di, &bundle)?;
        Ok(Self {
            domain_pg: None,
            domain_sqlite: Some(bundle),
        })
    }

    pub(super) fn persistent_sqlite(&self) -> bool {
        self.domain_sqlite
            .as_ref()
            .is_some_and(SqliteSdkAdapterBundle::is_persistent)
    }
}

type Binding = Arc<RwLock<Arc<DomainBundles>>>;

/// Event bus adapter following the host's current storage binding.
pub struct ActiveOutboxPort(pub(super) Binding);

/// Webhook and event subscriber inbox following the same binding.
pub struct ActiveInboxPort(pub(super) Binding);

fn snapshot(binding: &Binding) -> Result<Arc<DomainBundles>, ProblemDetails> {
    binding
        .read()
        .map(|current| Arc::clone(&current))
        .map_err(|_| uninitialized("SDK storage lock unavailable"))
}

impl OutboxPort for ActiveOutboxPort {
    fn enqueue_event<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: OutboxEvent,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let binding = snapshot(&self.0)?;
            let outbox: Arc<dyn DurableOutboxPort> =
                match (&binding.domain_pg, &binding.domain_sqlite) {
                    (Some(pg), _) => pg.outbox(),
                    (_, Some(sq)) => sq.outbox(),
                    _ => return Err(uninitialized("persistent SDK storage bundle not attached")),
                };
            if ctx.org_id != event.org_id {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "Outbox organization mismatch",
                )
                .with_status(403));
            }
            // OutboxEvent carries the JCS payload alone. Restore the envelope using
            // the verified context and preserve the original event ID for deduplication.
            let mut meta = EventMetadata::from_tenant_ctx(
                ctx,
                event.topic,
                1,
                EventKind::Integration,
                "aifina.sdk",
                event.occurred_at_utc_ms,
            );
            meta.event_id = EventId::parse(event.event_id.as_str()).map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            })?;
            let payload: serde_json::Value =
                serde_json::from_str(&event.payload_jcs).map_err(|e| {
                    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                })?;
            let envelope = EventEnvelope::new_from_typed(meta, &payload)?;
            outbox.enqueue(ctx, envelope).await?;
            Ok(())
        })
    }
}

trait DurableInbox: InboxPort + InboxDeduplicationPort {}
impl<T: InboxPort + InboxDeduplicationPort> DurableInbox for T {}

impl ActiveInboxPort {
    fn resolve(&self) -> Result<Arc<dyn DurableInbox>, ProblemDetails> {
        let binding = snapshot(&self.0)?;
        match (&binding.domain_pg, &binding.domain_sqlite) {
            (Some(pg), _) => Ok(pg.inbox()),
            (_, Some(sq)) => Ok(sq.inbox()),
            _ => Err(uninitialized("persistent SDK storage bundle not attached")),
        }
    }
}

impl InboxPort for ActiveInboxPort {
    fn claim_once<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        consumer_id: &'a str,
        dedup_key: &'a str,
        event_id: &'a EventId,
        payload_sha256: &'a str,
    ) -> BoxFuture<'a, Result<InboxClaimVerdict, ProblemDetails>> {
        Box::pin(async move {
            self.resolve()?
                .claim_once(ctx, consumer_id, dedup_key, event_id, payload_sha256)
                .await
        })
    }

    fn mark_processed<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        consumer_id: &'a str,
        dedup_key: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            self.resolve()?
                .mark_processed(ctx, consumer_id, dedup_key)
                .await
        })
    }

    fn mark_failed<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        consumer_id: &'a str,
        dedup_key: &'a str,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            self.resolve()?
                .mark_failed(ctx, consumer_id, dedup_key, reason)
                .await
        })
    }
}

impl InboxDeduplicationPort for ActiveInboxPort {
    fn try_claim<'a>(
        &'a self,
        org_id: &'a str,
        subscriber_id: &'a str,
        event_id: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<bool, ProblemDetails>> {
        Box::pin(async move {
            self.resolve()?
                .try_claim(org_id, subscriber_id, event_id, now_ms)
                .await
        })
    }
}

impl ApiSdkRuntime {
    fn replace_domain(
        &self,
        register: impl FnOnce(&ServiceContainer) -> Result<DomainBundles, ProblemDetails>,
    ) -> Result<(), ProblemDetails> {
        let mut current = self
            .domain
            .write()
            .map_err(|_| uninitialized("SDK storage lock unavailable"))?;
        self.sdk_schema_verified.store(false, Ordering::Release);
        let di = self.host.services();
        let bundles = register(&di)?;
        crate::sdk_ecosystem_adapters::register_opening_balance_loader(&di)?;
        *current = Arc::new(bundles);
        self.sdk_schema_verified
            .store(current.persistent_sqlite(), Ordering::Release);
        Ok(())
    }

    /// Switch to PostgreSQL and require a fresh schema probe.
    pub fn attach_pg_domain_bundle(
        &self,
        bundle: PgSdkAdapterBundle,
    ) -> Result<(), ProblemDetails> {
        self.replace_domain(|di| DomainBundles::pg(di, bundle))
    }

    /// Switch to an explicitly opened SQLite store.
    pub fn attach_sqlite_domain_bundle(
        &self,
        bundle: SqliteSdkAdapterBundle,
    ) -> Result<(), ProblemDetails> {
        self.replace_domain(|di| DomainBundles::sqlite(di, bundle))
    }

    /// Returns the active SQLite adapter bundle, if attached.
    #[must_use]
    pub fn sqlite_domain_bundle(&self) -> Option<SqliteSdkAdapterBundle> {
        self.domain.read().ok()?.domain_sqlite.clone()
    }

    /// Returns the active PG19 adapter bundle, if attached.
    #[must_use]
    pub fn pg_domain_bundle(&self) -> Option<PgSdkAdapterBundle> {
        self.domain.read().ok()?.domain_pg.clone()
    }

    pub(crate) fn require_domain_store(&self) -> Result<(), ProblemDetails> {
        if self.is_unconfigured() {
            Err(uninitialized("persistent SDK storage bundle not attached"))
        } else {
            Ok(())
        }
    }

    /// No usable domain binding is attached.
    #[must_use]
    pub fn is_unconfigured(&self) -> bool {
        !self
            .domain
            .read()
            .is_ok_and(|d| d.domain_pg.is_some() || d.domain_sqlite.is_some())
    }

    /// Temporary test databases never qualify as persistent.
    #[must_use]
    pub fn has_persistent_store(&self) -> bool {
        self.domain
            .read()
            .is_ok_and(|d| d.domain_pg.is_some() || d.persistent_sqlite())
    }

    /// Cached outcome of the last schema probe for this binding.
    #[must_use]
    pub fn is_schema_verified(&self) -> bool {
        self.sdk_schema_verified.load(Ordering::Acquire)
    }

    /// Requires verified dedicated relay pool coverage before `/readyz` returns `200`.
    pub fn set_relay_coverage_required(&self, required: bool) {
        self.relay_coverage_required
            .store(required, Ordering::Release);
    }

    /// Marks dedicated relay pool coverage as verified for all registered primaries.
    pub fn set_relay_coverage_ready(&self, ready: bool) {
        self.relay_coverage_ready.store(ready, Ordering::Release);
    }

    /// Returns `true` unless relay coverage is required and not yet verified.
    #[must_use]
    pub fn is_relay_coverage_ready(&self) -> bool {
        !self.relay_coverage_required.load(Ordering::Acquire)
            || self.relay_coverage_ready.load(Ordering::Acquire)
    }

    /// Probe the current store without applying migrations.
    pub async fn verify_persistent_store_ready(&self) -> Result<(), ProblemDetails> {
        let snapshot = snapshot(&self.domain)?;
        let result = match (&snapshot.domain_pg, &snapshot.domain_sqlite) {
            (Some(pg), _) => pg.verify_schema_ready().await,
            (_, Some(sq)) if sq.is_persistent() => {
                sq.verify_schema_ready().await.map_err(|problem| {
                    if problem.status == 503 {
                        problem
                    } else {
                        ProblemDetails::from_code(
                            "aifina.infra.upstream_unavailable",
                            "SQLite SDK storage unavailable",
                        )
                        .with_status(503)
                    }
                })
            }
            (_, Some(_)) => Err(uninitialized(
                "temporary SQLite bundle is forbidden in production",
            )),
            _ => Err(uninitialized("persistent SDK storage bundle not attached")),
        };
        // A probe that raced with reattachment cannot certify the replacement.
        let current = self
            .domain
            .read()
            .map_err(|_| uninitialized("SDK storage lock unavailable"))?;
        if !Arc::ptr_eq(&snapshot, &current) {
            return Err(uninitialized("SDK storage changed during verification"));
        }
        self.sdk_schema_verified
            .store(result.is_ok(), Ordering::Release);
        result
    }
}

#[cfg(test)]
#[tokio::test]
async fn temporary_binding_never_certifies_a_persistent_store()
-> Result<(), Box<dyn std::error::Error>> {
    let state = crate::ApiState::new(Default::default(), Default::default());
    let runtime = &state.sdk_runtime;
    let temp = runtime.sqlite_domain_bundle().ok_or("missing test store")?;
    assert!(state.is_ready());
    assert!(!runtime.is_unconfigured());
    assert!(!runtime.has_persistent_store());
    let problem = state
        .verify_sdk_storage_ready()
        .await
        .err()
        .ok_or("temporary store accepted")?;
    assert_eq!(problem.status, 503);
    assert_eq!(problem.code, "aifina.storage.uninitialized");
    assert!(!runtime.is_schema_verified());

    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/unused")?;
    pool.close().await;
    runtime.attach_pg_domain_bundle(PgSdkAdapterBundle::new(pool))?;
    assert!(runtime.sqlite_domain_bundle().is_none());
    assert!(runtime.has_persistent_store());
    assert!(!runtime.is_schema_verified());
    runtime.attach_sqlite_domain_bundle(temp)?;
    assert!(runtime.pg_domain_bundle().is_none());
    assert!(!runtime.has_persistent_store());
    assert!(!runtime.is_schema_verified());
    Ok(())
}
