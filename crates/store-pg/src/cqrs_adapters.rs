//! Production PostgreSQL 19 [`aifina_ports::CommandBus`] and [`aifina_ports::SemanticQuery`] adapters wired through
//! [`PlacementRouter`], [`PerOrgTokenBucket`], [`TenantTx`], atomic PG 19 T14 `cmd_receipt` +
//! `sys_outbox` co-commit, verified persona scope propagation, and `WAIT FOR LSN`.

mod authority;
mod command;
mod diligence;
#[path = "adapters/hitl.rs"]
mod hitl;
mod mutation;
mod query;
mod special_commands;
pub use query::PgSemanticQuery;

use crate::licensing::PgEntitlementStore;
use crate::placement_router::PlacementRouter;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::TenantTx;
use crate::token_bucket::PerOrgTokenBucket;
use aifina_core::ProblemDetails;
use aifina_ports::BoxFuture;
use aifina_ports::ports::payroll::PayrollCommandHandler;
use std::future::Future;
use std::sync::{Arc, Mutex};

tokio::task_local! {
    static PG_SANDBOX_MODE: bool;
}

/// Runs `fut` with a server-verified `axioma.sandbox` boolean propagated into `TenantTx`.
pub async fn with_pg_sandbox_mode<F: Future>(sandbox: bool, fut: F) -> F::Output {
    PG_SANDBOX_MODE.scope(sandbox, fut).await
}

/// Returns the task-local `axioma.sandbox` flag (defaults fail-closed to `false`).
#[must_use]
pub fn current_pg_sandbox_mode() -> bool {
    PG_SANDBOX_MODE.try_with(|v| *v).unwrap_or(false)
}

/// Optional in-transaction hook executed inside PostgreSQL TX2 during HTTP dispatch.
pub type PgTx2Hook = Arc<
    dyn for<'tx, 'conn> Fn(&'tx mut TenantTx<'conn>) -> BoxFuture<'tx, Result<(), PgStoreError>>
        + Send
        + Sync,
>;

/// Pre-commit guard invoked immediately before pod `tx.commit().await` inside TX2.
/// Returns live Control Plane `FOR SHARE` lock transactions held open across pod `COMMIT`
/// and released immediately after pod commit finishes.
pub type PgPreCommitGuard = Arc<
    dyn Fn() -> BoxFuture<
            'static,
            Result<Vec<sqlx::Transaction<'static, sqlx::Postgres>>, PgStoreError>,
        > + Send
        + Sync,
>;

/// Durable HTTP reply and its read-after-write watermark.
pub struct CommittedHttpResponse {
    /// Exact canonical body stored in the idempotency receipt.
    pub body_jcs: String,
    /// WAL location returned in the response header.
    pub wal_lsn: String,
}

struct HttpTx2BridgeInner {
    org_id: String,
    idempotency_key: String,
    lease_token: String,
    status_code: i32,
    cached_response_jcs: String,
    held_shared_pod_permit: bool,
    tx_hook: Option<PgTx2Hook>,
    committed: Option<CommittedHttpResponse>,
}

/// Scoped HTTP Barrier-9 TX2 execution bridge allowing [`aifina_ports::CommandBus::dispatch`] to atomically
/// co-commit `sys_outbox` + `cmd_receipt` CAS (`lease_token`) inside an already-claimed HTTP
/// Barrier-8 lease while strictly honoring [`aifina_ports::CommandBus`] invocation and rejection semantics.
#[derive(Clone)]
pub struct HttpTx2Bridge {
    inner: Arc<Mutex<HttpTx2BridgeInner>>,
}

impl HttpTx2Bridge {
    /// Creates a new HTTP Barrier-9 TX2 bridge bound to an active `cmd_receipt` lease.
    #[must_use]
    pub fn new(
        org_id: String,
        idempotency_key: String,
        lease_token: String,
        status_code: i32,
        cached_response_jcs: String,
        held_shared_pod_permit: bool,
        tx_hook: Option<PgTx2Hook>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HttpTx2BridgeInner {
                org_id,
                idempotency_key,
                lease_token,
                status_code,
                cached_response_jcs,
                held_shared_pod_permit,
                tx_hook,
                committed: None,
            })),
        }
    }

    /// Returns the persisted response body and WAL location if [`aifina_ports::CommandBus::dispatch`] atomically
    /// committed TX2 inside this bridge.
    #[must_use]
    pub fn take_committed(&self) -> Option<CommittedHttpResponse> {
        self.inner.lock().ok().and_then(|mut g| g.committed.take())
    }

    fn match_claim(
        &self,
        org_id: &str,
        idempotency_key: &str,
    ) -> Option<(String, i32, String, bool, Option<PgTx2Hook>)> {
        let g = self.inner.lock().ok()?;
        if g.org_id == org_id && g.idempotency_key == idempotency_key && g.committed.is_none() {
            Some((
                g.lease_token.clone(),
                g.status_code,
                g.cached_response_jcs.clone(),
                g.held_shared_pod_permit,
                g.tx_hook.clone(),
            ))
        } else {
            None
        }
    }

    fn record_committed(&self, body_jcs: String, wal_lsn: String) {
        if let Ok(mut g) = self.inner.lock() {
            g.committed = Some(CommittedHttpResponse { body_jcs, wal_lsn });
        }
    }
}

tokio::task_local! {
    static HTTP_TX2_BRIDGE: HttpTx2Bridge;
    static EXTRA_PG_TX_HOOK: PgTx2Hook;
    static EXTRA_PG_PRE_COMMIT_GUARD: PgPreCommitGuard;
}

/// Only the task that owns the pending HTTP receipt may prepare its external payroll request.
pub(crate) fn matches_http_lease(org: &str, key: &str, lease: &str) -> bool {
    HTTP_TX2_BRIDGE
        .try_with(|bridge| {
            bridge
                .match_claim(org, key)
                .is_some_and(|(token, ..)| token == lease)
        })
        .unwrap_or(false)
}

/// Runs `fut` with an active HTTP Barrier-9 [`HttpTx2Bridge`] scoped to the current task.
pub async fn with_http_tx2_bridge<F: Future>(bridge: HttpTx2Bridge, fut: F) -> F::Output {
    HTTP_TX2_BRIDGE.scope(bridge, fut).await
}

/// Runs `fut` with an extra in-transaction [`PgTx2Hook`] (e.g. same-TX `sys_audit_record` insert
/// for SoD advisory bypass or Owner Break-Glass) that executes inside the SAME `TenantTx` as
/// [`aifina_ports::CommandBus::dispatch`], rolling back atomically if the mutation fails.
pub async fn with_pg_tx_hook<F: Future>(hook: PgTx2Hook, fut: F) -> F::Output {
    EXTRA_PG_TX_HOOK.scope(hook, fut).await
}

/// Runs `fut` with a pre-commit [`PgPreCommitGuard`] (e.g. CP `FOR SHARE` partner row locks +
/// `Pdp::verify_prepared_at_commit`) held strictly across pod TX2 `COMMIT`.
pub async fn with_pg_pre_commit_guard<F: Future>(guard: PgPreCommitGuard, fut: F) -> F::Output {
    EXTRA_PG_PRE_COMMIT_GUARD.scope(guard, fut).await
}

/// Returns the active task-local [`PgPreCommitGuard`], if any.
#[must_use]
pub fn current_pg_pre_commit_guard() -> Option<PgPreCommitGuard> {
    EXTRA_PG_PRE_COMMIT_GUARD.try_with(Arc::clone).ok()
}

/// Production PostgreSQL [`aifina_ports::CommandBus`] wired through [`PlacementRouter`] (L1 hint +
/// `55000 AXIOMA_PLACEMENT_FENCED` reload), [`PerOrgTokenBucket`] admission control (including
/// retry admission if a dedicated route reloads onto a shared pod), verified `TenantCtx`
/// `visible_direction_ids` / `read_sensitive` scope, atomic PG 19 T14 `cmd_receipt` +
/// `sys_outbox` co-commit in ONE transaction, and post-commit WAL LSN capture.
pub struct PgCommandBus {
    router: Arc<PlacementRouter>,
    admission: Arc<PerOrgTokenBucket>,
    pre_admitted_shared: bool,
    entitlement_store: Option<Arc<PgEntitlementStore>>,
    migration_keyring: Option<Arc<dyn aifina_ports::ExternalRetentionKeyringPort>>,
    registry: Option<Arc<aifina_store_sqlite::engines::art54_1_ru_registries::RegistryHost>>,
    payroll_handler: Option<Arc<dyn PayrollCommandHandler>>,
}

impl PgCommandBus {
    /// Creates a [`PgCommandBus`] bound to `router` and `admission`.
    #[must_use]
    pub fn new(router: Arc<PlacementRouter>, admission: Arc<PerOrgTokenBucket>) -> Self {
        Self {
            router,
            admission,
            pre_admitted_shared: false,
            entitlement_store: None,
            migration_keyring: None,
            registry: None,
            payroll_handler: None,
        }
    }

    /// Creates a [`PgCommandBus`] for use inside HTTP admission middleware that already holds
    /// a Shared-Pod [`PerOrgTokenBucket`] permit when the initial route was `SHARED_POD`.
    /// Retains `admission` so any retry onto a `SHARED_POD` still acquires a permit.
    #[must_use]
    pub fn new_pre_admitted(
        router: Arc<PlacementRouter>,
        admission: Arc<PerOrgTokenBucket>,
    ) -> Self {
        Self {
            router,
            admission,
            pre_admitted_shared: true,
            entitlement_store: None,
            migration_keyring: None,
            registry: None,
            payroll_handler: None,
        }
    }

    /// Attaches a [`PgEntitlementStore`] for mandatory in-transaction 3-plane licensing,
    /// `MonotonicClockGuard`, and `Tariffler` slot enforcement on every command.
    #[must_use]
    pub fn with_entitlement_store(mut self, store: Arc<PgEntitlementStore>) -> Self {
        self.entitlement_store = Some(store);
        self
    }

    /// Use the configured registry for evidence refreshes.
    pub fn with_registry(
        mut self,
        registry: Option<Arc<aifina_store_sqlite::engines::art54_1_ru_registries::RegistryHost>>,
    ) -> Self {
        self.registry = registry;
        self
    }

    /// Share the production PII vault keyring with migration writes.
    pub fn with_migration_keyring(
        mut self,
        keyring: Arc<dyn aifina_ports::ExternalRetentionKeyringPort>,
    ) -> Self {
        self.migration_keyring = Some(keyring);
        self
    }

    /// Attaches a host-provided [`PayrollCommandHandler`] (`configs/payroll`).
    #[must_use]
    pub fn with_payroll_handler(mut self, handler: Arc<dyn PayrollCommandHandler>) -> Self {
        self.payroll_handler = Some(handler);
        self
    }
}

impl PgCommandBus {
    async fn command_outcome<T>(
        &self,
        result: Result<T, PgStoreError>,
        org: &str,
        now_secs: i64,
    ) -> Result<T, ProblemDetails> {
        match result {
            Ok(value) => Ok(value),
            Err(PgStoreError::LicenseTamperDetected {
                account_id,
                scope_key,
                hwm,
                reason,
                problem,
            }) => {
                if let Some(store) = &self.entitlement_store {
                    store
                        .persist_tamper_for_org(
                            org,
                            &account_id,
                            &scope_key,
                            hwm,
                            &reason,
                            now_secs,
                        )
                        .await;
                }
                Err(problem)
            }
            Err(error) => Err(error.to_problem_details()),
        }
    }
}
