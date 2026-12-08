//! Production PostgreSQL 19 [`CommandBus`] and [`SemanticQuery`] adapters wired through
//! [`PlacementRouter`], [`PerOrgTokenBucket`], [`TenantTx`], atomic PG 19 T14 `cmd_receipt` +
//! `sys_outbox` co-commit, verified persona scope propagation, and `WAIT FOR LSN`.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex};

use aifina_core::{
    CommandReceiptId, OrgId, ProblemDetails, ProblemViolation, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::ports::payroll::PayrollCommandHandler;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, OutboxEvent, QueryPage, QueryRequest,
    SemanticQuery,
};
use serde_json::{Value, json};

use crate::authority::{ClaimDisasterRecoveryWriterCommand, RuntimeAuthorityGuard};
use crate::licensing::{ActivateAxlicInput, PgEntitlementStore};
use crate::outbox::{
    IdempotentClaimOutcome, claim_idempotency_lease_pg19, complete_cmd_receipt_cas_pg19,
    enqueue_outbox_event_on_conn,
};
use crate::placement_router::{DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS, PlacementRouter, ReadRouteTarget};
use crate::pool_factory::PgStoreError;
use crate::sync::{
    OfflineOutboxPushItem, SyncChangelogDraft, assert_offline_push_command_admissible,
    push_outbox_t14_idempotent,
};
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue};
use crate::token_bucket::PerOrgTokenBucket;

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

struct HttpTx2BridgeInner {
    org_id: String,
    idempotency_key: String,
    lease_token: String,
    status_code: i32,
    cached_response_jcs: String,
    held_shared_pod_permit: bool,
    tx_hook: Option<PgTx2Hook>,
    committed: Option<(String, String)>,
}

/// Scoped HTTP Barrier-9 TX2 execution bridge allowing [`PgCommandBus::dispatch`] to atomically
/// co-commit `sys_outbox` + `cmd_receipt` CAS (`lease_token`) inside an already-claimed HTTP
/// Barrier-8 lease while strictly honoring [`CommandBus`] invocation and rejection semantics.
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

    /// Returns `(cmd_receipt_id, post_commit_wal_lsn)` if [`PgCommandBus::dispatch`] atomically
    /// committed TX2 inside this bridge.
    #[must_use]
    pub fn take_committed(&self) -> Option<(String, String)> {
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

    fn record_committed(&self, receipt_id: String, post_commit_lsn: String) {
        if let Ok(mut g) = self.inner.lock() {
            g.committed = Some((receipt_id, post_commit_lsn));
        }
    }
}

tokio::task_local! {
    static HTTP_TX2_BRIDGE: HttpTx2Bridge;
    static EXTRA_PG_TX_HOOK: PgTx2Hook;
    static EXTRA_PG_PRE_COMMIT_GUARD: PgPreCommitGuard;
}

/// Runs `fut` with an active HTTP Barrier-9 [`HttpTx2Bridge`] scoped to the current task.
pub async fn with_http_tx2_bridge<F: Future>(bridge: HttpTx2Bridge, fut: F) -> F::Output {
    HTTP_TX2_BRIDGE.scope(bridge, fut).await
}

/// Runs `fut` with an extra in-transaction [`PgTx2Hook`] (e.g. same-TX `sys_audit_record` insert
/// for SoD advisory bypass or Owner Break-Glass) that executes inside the SAME `TenantTx` as
/// [`PgCommandBus::dispatch`], rolling back atomically if the mutation fails.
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

async fn enforce_partner_tx2_tokens_in_tx(
    tx: &mut TenantTx<'_>,
    cp_pool: Option<&sqlx::PgPool>,
    org_id: &str,
    payload: &Value,
) -> Result<(), PgStoreError> {
    if let Some(tok_id) = payload
        .get("confirmationTokenId")
        .or_else(|| payload.get("boundConfirmationToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        crate::partners::verify_and_consume_confirmation_token_in_tx(tx, cp_pool, org_id, tok_id)
            .await?;
    }
    if let Some(grant_id) = payload
        .get("autonomyGrantId")
        .or_else(|| payload.get("agtGrantId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        crate::partners::verify_autonomy_grant_in_tx(tx, cp_pool, org_id, grant_id).await?;
    }
    Ok(())
}

/// Production PostgreSQL [`CommandBus`] wired through [`PlacementRouter`] (L1 hint +
/// `55000 AXIOMA_PLACEMENT_FENCED` reload), [`PerOrgTokenBucket`] admission control (including
/// retry admission if a dedicated route reloads onto a shared pod), verified `TenantCtx`
/// `visible_direction_ids` / `read_sensitive` scope, atomic PG 19 T14 `cmd_receipt` +
/// `sys_outbox` co-commit in ONE transaction, and post-commit WAL LSN capture.
pub struct PgCommandBus {
    router: Arc<PlacementRouter>,
    admission: Arc<PerOrgTokenBucket>,
    pre_admitted_shared: bool,
    entitlement_store: Option<Arc<PgEntitlementStore>>,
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

    /// Attaches a host-provided [`PayrollCommandHandler`] (`configs/payroll`).
    #[must_use]
    pub fn with_payroll_handler(mut self, handler: Arc<dyn PayrollCommandHandler>) -> Self {
        self.payroll_handler = Some(handler);
        self
    }
}

impl CommandBus for PgCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            if let Some(ability) = crate::adapters::tax::command_ability(&cmd.command_key)
                .or_else(|| crate::adapters::ru_vat::command_ability(&cmd.command_key))
            {
                aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false)?;
            }
            // Non-disableable Art. 86 NK RF (`SOD-08` cross-INN batch signing ban +
            // `ClientDirectEgressPolicy` + live `cp_partner_client_grant` MChD 003 check)
            // enforced directly at the CommandBus boundary regardless of caller transport!
            enforce_command_bus_art86_barriers(ctx, &cmd, &self.router).await?;

            if cmd.command_key == "lic.envelope.override" {
                let store = self.entitlement_store.as_ref().ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "PgEntitlementStore is required for lic.envelope.override",
                    )
                    .with_status(503)
                })?;
                let raw_json = ActivateAxlicInput::extract_raw_json(&cmd.payload)?;
                let now_secs = jiff::Timestamp::now().as_second();
                let (diag, idempotent_noop) = store
                    .activate_axlic_for_ctx(ctx, &raw_json, now_secs)
                    .await?;
                let data = serde_json::to_value(&diag).unwrap_or_else(|_| json!({}));
                return Ok(CommandReceipt {
                    cmd_receipt_id: CommandReceiptId::generate(),
                    status_code: 200,
                    data,
                    idempotency_replayed: idempotent_noop,
                });
            }

            // Major 7: Offline sync push routed strictly through CommandBus with server-side allowlist!
            if cmd.command_key == "sync.push" {
                if let Some(op_str) = cmd.payload.get("operation").and_then(Value::as_str)
                    && matches!(
                        op_str,
                        "FiscalNumbering" | "PostDocument" | "ReverseEntry" | "ClosePeriod"
                    )
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.sync.offline_authority_required",
                        format!(
                            "operation `{op_str}` requires online server authority and is forbidden via sync push"
                        ),
                    ));
                }
                let item: OfflineOutboxPushItem = serde_json::from_value(cmd.payload.clone())
                    .map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            format!("invalid OfflineOutboxPushItem JSON: {e}"),
                        )
                    })?;
                assert_offline_push_command_admissible(&item.command_type)?;
                let route = self
                    .router
                    .resolve(ctx.org_id.as_str())
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let _permit = if route.tier_kind == crate::control_plane::PodTierKind::SharedPod
                    && !self.pre_admitted_shared
                {
                    Some(
                        self.admission
                            .acquire_shared_pod_slot(
                                ctx.org_id.as_str(),
                                crate::token_bucket::HARD_MAX_WAIT_MS_PER_ORG,
                            )
                            .await
                            .map_err(|e| e.to_problem_details())?,
                    )
                } else {
                    None
                };
                let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
                    ctx,
                    route.placement_epoch,
                    current_pg_sandbox_mode(),
                )
                .map_err(|e| e.to_problem_details())?;
                let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
                    .await
                    .map_err(|e| e.to_problem_details())?;
                tx.assert_write_admission()
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let now_ts = jiff::Timestamp::now();
                let now_ms = now_ts.as_millisecond();
                let now_secs = now_ms / 1000;
                if let Some(ref lic_store) = self.entitlement_store {
                    let item_payload = serde_json::from_str(&item.command_payload_jcs)
                        .unwrap_or_else(|_| Value::Object(Default::default()));
                    if let Err(err) = lic_store
                        .enforce_command_in_tx(
                            &mut tx,
                            ctx,
                            &item.command_type,
                            &item_payload,
                            now_secs,
                        )
                        .await
                    {
                        let _ = tx.rollback().await;
                        if let crate::pool_factory::PgStoreError::LicenseTamperDetected {
                            account_id,
                            scope_key,
                            hwm,
                            reason,
                            problem,
                        } = err
                        {
                            lic_store
                                .persist_tamper_for_org(
                                    ctx.org_id.as_str(),
                                    &account_id,
                                    &scope_key,
                                    hwm,
                                    &reason,
                                    now_secs,
                                )
                                .await;
                            return Err(problem);
                        }
                        return Err(err.to_problem_details());
                    }
                }
                let outcome = push_outbox_t14_idempotent(tx, &item, now_secs, now_ms).await?;
                let receipt_id = CommandReceiptId::parse(&outcome.cmd_receipt_id)
                    .unwrap_or_else(|_| CommandReceiptId::generate());
                let data = serde_json::to_value(&outcome).unwrap_or_else(|_| json!({}));
                return Ok(CommandReceipt {
                    cmd_receipt_id: receipt_id,
                    status_code: u16::try_from(outcome.status_code).unwrap_or(200),
                    data,
                    idempotency_replayed: outcome.replayed,
                });
            }

            // Major 7: Disaster Recovery writer failover routed strictly through CommandBus!
            if cmd.command_key == "authority.claim_dr_writer" {
                let dr_cmd: ClaimDisasterRecoveryWriterCommand =
                    serde_json::from_value(cmd.payload.clone()).map_err(|e| {
                        ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            format!("invalid ClaimDisasterRecoveryWriterCommand JSON: {e}"),
                        )
                    })?;
                let dr_ctx = self.router.authority_dr_context().ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "authority anchor/gateway/owner recovery key not configured",
                    )
                })?;
                let route = self
                    .router
                    .resolve(ctx.org_id.as_str())
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let authority_pool = self
                    .router
                    .migrator_pool_for_pod(&route.pod_id)
                    .or(dr_ctx.authority_pool.clone())
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.infra.upstream_unavailable",
                            "privileged authority/migrator pool not configured for DR promotion",
                        )
                    })?;
                let now_ms = jiff::Timestamp::now().as_millisecond();
                let rep = RuntimeAuthorityGuard::claim_disaster_recovery_writer(
                    &route.rw_pool,
                    &authority_pool,
                    ctx,
                    route.placement_epoch,
                    dr_ctx.anchor.as_ref(),
                    dr_ctx.gateway.as_ref(),
                    &dr_ctx.owner_recovery_pubkey,
                    &dr_cmd,
                    now_ms,
                )
                .await
                .map_err(|e| e.to_problem_details())?;
                return Ok(CommandReceipt {
                    cmd_receipt_id: CommandReceiptId::generate(),
                    status_code: 200,
                    data: json!({
                        "originLineageId": rep.origin_lineage_id,
                        "activeLineageId": rep.active_lineage_id,
                        "promotedWriterEpoch": rep.promoted_writer_epoch.to_string(),
                        "reconciledCount": rep.reconciled_count,
                        "quarantinedCount": rep.quarantined_count,
                    }),
                    idempotency_replayed: false,
                });
            }

            let payload_jcs = canonicalize_jcs_string(&cmd.payload).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("failed to canonicalize command payload as RFC 8785 JCS: {e}"),
                )
            })?;
            let fingerprint_val = json!({
                "commandKey": &cmd.command_key,
                "orgId": ctx.org_id.as_str(),
                "payload": &cmd.payload,
            });
            let payload_sha256 = jcs_sha256_hex(&fingerprint_val).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("failed to hash command payload as RFC 8785 JCS: {e}"),
                )
            })?;

            let now_ts = jiff::Timestamp::now();
            let now_ms = now_ts.as_millisecond();
            let now_secs = now_ts.as_second();
            let org_id = ctx.org_id.as_str().to_owned();
            let (safe_event_jcs, dispatch_payload) =
                crate::adapters::month_close::prepare_command_before_tx(
                    &self.router,
                    self.payroll_handler.as_deref(),
                    ctx,
                    &cmd.command_key,
                    &cmd.idempotency_key,
                    &cmd.payload,
                    &payload_jcs,
                    now_ms,
                )
                .await?;
            let event_id = CommandReceiptId::generate();
            let event = OutboxEvent {
                event_id: event_id.clone().into(),
                org_id: ctx.org_id.clone(),
                topic: cmd.command_key.clone(),
                payload_jcs: safe_event_jcs.clone(),
                occurred_at_utc_ms: now_ms,
            };
            let command_key = cmd.command_key.clone();
            let idemp_key = cmd.idempotency_key.clone();
            let result_jcs_to_store = safe_event_jcs;
            let is_metadata =
                crate::adapters::metadata::command_ability(&command_key, current_pg_sandbox_mode())
                    .is_some();

            let extra_hook = EXTRA_PG_TX_HOOK.try_with(Arc::clone).ok();

            // When invoked from the HTTP 9-barrier pipeline (where Barrier 8 already claimed TX1),
            // co-commit `sys_outbox` + `cmd_receipt` CAS (`lease_token`) in ONE atomic PG TX2
            // using the exact canonical HTTP response JCS and Barrier-5e permit state.
            if let Ok(bridge) = HTTP_TX2_BRIDGE.try_with(Clone::clone)
                && let Some((
                    lease_token,
                    status_code,
                    cached_response_jcs,
                    held_shared_pod_permit,
                    tx_hook,
                )) = bridge.match_claim(&org_id, &idemp_key)
            {
                let idempotency_for_bridge = idemp_key.clone();
                let extra_for_bridge = extra_hook.clone();
                let lic_for_bridge = self.entitlement_store.clone();
                let pay_for_bridge = self.payroll_handler.clone();
                let cp_for_bridge = self.router.cp_pool().cloned();
                let ctx_for_bridge = ctx.clone();
                let cmd_key_for_bridge = command_key.clone();
                let payload_for_bridge = dispatch_payload.clone();
                let envelope = cached_response_jcs.clone();
                let tx2_res = self
                    .router
                    .execute_atomic_idempotent_write_with_result(
                        ctx,
                        &self.admission,
                        held_shared_pod_permit,
                        &idemp_key,
                        &lease_token,
                        status_code,
                        &cached_response_jcs,
                        event,
                        move |tx| {
                            let idempotency = idempotency_for_bridge.clone();
                            let envelope = envelope.clone();
                            let hook = tx_hook.clone();
                            let extra = extra_for_bridge.clone();
                            let lic = lic_for_bridge.clone();
                            let pay_h = pay_for_bridge.clone();
                            let cp_opt = cp_for_bridge.clone();
                            let ctx_inner = ctx_for_bridge.clone();
                            let ck_inner = cmd_key_for_bridge.clone();
                            let pl_inner = payload_for_bridge.clone();
                            Box::pin(async move {
                                enforce_partner_tx2_tokens_in_tx(
                                    tx,
                                    cp_opt.as_ref(),
                                    ctx_inner.org_id.as_str(),
                                    &pl_inner,
                                )
                                .await?;
                                let admitted_lic_epoch = match lic {
                                    Some(s) => {
                                        s.enforce_command_in_tx(
                                            tx, &ctx_inner, &ck_inner, &pl_inner, now_secs,
                                        )
                                        .await?
                                    }
                                    None => None,
                                };
                                let journal = crate::adapters::journal::dispatch(
                                    tx.conn(),
                                    &ctx_inner,
                                    &ck_inner,
                                    &pl_inner,
                                    &idempotency,
                                    now_ms,
                                )
                                .await
                                .map_err(PgStoreError::Metadata)?;
                                let settlement = if journal.is_none() {
                                    crate::adapters::settlement::dispatch(
                                        tx.conn(),
                                        &ctx_inner,
                                        &ck_inner,
                                        &pl_inner,
                                        &idempotency,
                                        now_ms,
                                    )
                                    .await
                                    .map_err(PgStoreError::Metadata)?
                                } else {
                                    None
                                };
                                let period_routing = if journal.is_none() && settlement.is_none() {
                                    crate::adapters::periods::dispatch(
                                        tx.conn(),
                                        &ctx_inner,
                                        &ck_inner,
                                        &pl_inner,
                                        &idempotency,
                                        now_ms,
                                    )
                                    .await
                                    .map_err(PgStoreError::Metadata)?
                                } else {
                                    None
                                };
                                let extra_domain = if journal.is_none()
                                    && settlement.is_none()
                                    && period_routing.is_none()
                                {
                                    crate::adapters::month_close::dispatch_or_payroll(
                                        pay_h.as_deref(),
                                        tx.conn(),
                                        &ctx_inner,
                                        &ck_inner,
                                        &pl_inner,
                                        &idempotency,
                                        now_ms,
                                        admitted_lic_epoch,
                                    )
                                    .await
                                    .map_err(PgStoreError::Metadata)?
                                } else {
                                    None
                                };
                                let domain_result =
                                    journal.or(settlement).or(period_routing).or(extra_domain);
                                if domain_result.is_none()
                                    && crate::adapters::coa::dispatch(
                                        tx.conn(),
                                        &ctx_inner,
                                        &ck_inner,
                                        &pl_inner,
                                        now_ms,
                                    )
                                    .await
                                    .map_err(PgStoreError::Metadata)?
                                    .is_none()
                                {
                                    crate::adapters::metadata::dispatch(
                                        tx.conn(),
                                        &ctx_inner,
                                        &ck_inner,
                                        &pl_inner,
                                        &idempotency,
                                        now_ms,
                                        current_pg_sandbox_mode(),
                                    )
                                    .await
                                    .map_err(PgStoreError::Metadata)?;
                                }
                                if let Some(h) = hook {
                                    h(tx).await?;
                                }
                                if let Some(eh) = extra {
                                    eh(tx).await?;
                                }
                                domain_result
                                    .map(|s| {
                                        crate::adapters::journal::receipt_envelope(&envelope, &s)
                                    })
                                    .transpose()
                            })
                        },
                    )
                    .await;
                let (receipt_id_str, post_lsn, cached_response_jcs) = match tx2_res {
                    Ok(v) => v,
                    Err(crate::pool_factory::PgStoreError::LicenseTamperDetected {
                        account_id,
                        scope_key,
                        hwm,
                        reason,
                        problem,
                    }) => {
                        if let Some(ref lic_store) = self.entitlement_store {
                            lic_store
                                .persist_tamper_for_org(
                                    &org_id,
                                    &account_id,
                                    &scope_key,
                                    hwm,
                                    &reason,
                                    now_secs,
                                )
                                .await;
                        }
                        return Err(problem);
                    }
                    Err(e) => return Err(e.to_problem_details()),
                };

                bridge.record_committed(receipt_id_str.clone(), post_lsn.clone());
                crate::adapters::tax::check_response(&cmd.command_key, &cached_response_jcs)?;
                let receipt_id =
                    CommandReceiptId::parse(&receipt_id_str).unwrap_or_else(|_| event_id.clone());
                let mut data: Value = serde_json::from_str(&cached_response_jcs)
                    .unwrap_or_else(|_| cmd.payload.clone());
                if !is_metadata && let Value::Object(ref mut map) = data {
                    map.insert("walLsn".to_owned(), Value::String(post_lsn));
                }
                return Ok(CommandReceipt {
                    cmd_receipt_id: receipt_id,
                    status_code: u16::try_from(status_code).unwrap_or(201),
                    data,
                    idempotency_replayed: false,
                });
            }

            let extra_for_direct = extra_hook;
            let lic_for_direct = self.entitlement_store.clone();
            let pay_for_direct = self.payroll_handler.clone();
            let cp_for_direct = self.router.cp_pool().cloned();
            let ctx_for_direct = ctx.clone();
            let payload_for_direct = dispatch_payload;
            let direct_res = self
                .router
                .execute_fenced_write_with_admission(
                    ctx,
                    &self.admission,
                    self.pre_admitted_shared,
                    ctx.visible_direction_ids.as_str(),
                    ctx.read_sensitive,
                    move |tx| {
                        let ev = event.clone();
                        let oid = org_id.clone();
                        let ck = command_key.clone();
                        let ik = idemp_key.clone();
                        let sha = payload_sha256.clone();
                        let rjcs = result_jcs_to_store.clone();
                        let extra = extra_for_direct.clone();
                        let lic = lic_for_direct.clone();
                        let pay_direct = pay_for_direct.clone();
                        let cp_opt = cp_for_direct.clone();
                        let ctx_inner = ctx_for_direct.clone();
                        let pl_inner = payload_for_direct.clone();
                        Box::pin(async move {
                            if crate::adapters::tax::command_ability(&ck).is_some()
                                || crate::adapters::ru_vat::command_ability(&ck).is_some()
                            {
                                crate::adapters::tax::verify_org(tx.conn(), &ctx_inner).await?;
                            }
                            let claim = claim_idempotency_lease_pg19(
                                tx.conn(),
                                &oid,
                                &ck,
                                &ik,
                                &sha,
                                now_secs,
                                30,
                            )
                            .await?;

                            match claim {
                                IdempotentClaimOutcome::AlreadyCompleted {
                                    cmd_receipt_id,
                                    status_code,
                                    cached_response_jcs,
                                    commit_wal_lsn: _,
                                } => Ok((cmd_receipt_id, status_code, cached_response_jcs, true)),
                                IdempotentClaimOutcome::AlreadyInProgress => {
                                    Err(PgStoreError::IdempotencyInProgress(format!(
                                        "command ({oid}, {ik}) is already in progress"
                                    )))
                                }
                                IdempotentClaimOutcome::ClaimedFresh {
                                    cmd_receipt_id: _,
                                    lease_token,
                                }
                                | IdempotentClaimOutcome::StolenExpired {
                                    cmd_receipt_id: _,
                                    lease_token,
                                } => {
                                    enforce_partner_tx2_tokens_in_tx(
                                        tx,
                                        cp_opt.as_ref(),
                                        &oid,
                                        &pl_inner,
                                    )
                                    .await?;
                                    let admitted_lic_epoch = match lic {
                                        Some(s) => {
                                            s.enforce_command_in_tx(
                                                tx, &ctx_inner, &ck, &pl_inner, now_secs,
                                            )
                                            .await?
                                        }
                                        None => None,
                                    };
                                    let stored_result_jcs = if let Some(result) =
                                        crate::adapters::journal::dispatch(
                                            tx.conn(),
                                            &ctx_inner,
                                            &ck,
                                            &pl_inner,
                                            &ik,
                                            now_ms,
                                        )
                                        .await
                                        .map_err(PgStoreError::Metadata)?
                                    {
                                        result
                                    } else if let Some(result) =
                                        crate::adapters::settlement::dispatch(
                                            tx.conn(),
                                            &ctx_inner,
                                            &ck,
                                            &pl_inner,
                                            &ik,
                                            now_ms,
                                        )
                                        .await
                                        .map_err(PgStoreError::Metadata)?
                                    {
                                        result
                                    } else if let Some(result) = crate::adapters::periods::dispatch(
                                        tx.conn(),
                                        &ctx_inner,
                                        &ck,
                                        &pl_inner,
                                        &ik,
                                        now_ms,
                                    )
                                    .await
                                    .map_err(PgStoreError::Metadata)?
                                    {
                                        result
                                    } else if let Some(result) =
                                        crate::adapters::month_close::dispatch_or_payroll(
                                            pay_direct.as_deref(),
                                            tx.conn(),
                                            &ctx_inner,
                                            &ck,
                                            &pl_inner,
                                            &ik,
                                            now_ms,
                                            admitted_lic_epoch,
                                        )
                                        .await
                                        .map_err(PgStoreError::Metadata)?
                                    {
                                        result
                                    } else if let Some(coa_jcs) = crate::adapters::coa::dispatch(
                                        tx.conn(),
                                        &ctx_inner,
                                        &ck,
                                        &pl_inner,
                                        now_ms,
                                    )
                                    .await
                                    .map_err(PgStoreError::Metadata)?
                                    {
                                        coa_jcs
                                    } else {
                                        crate::adapters::metadata::dispatch(
                                            tx.conn(),
                                            &ctx_inner,
                                            &ck,
                                            &pl_inner,
                                            &ik,
                                            now_ms,
                                            current_pg_sandbox_mode(),
                                        )
                                        .await
                                        .map_err(PgStoreError::Metadata)?;
                                        rjcs
                                    };
                                    if let Some(eh) = extra {
                                        eh(tx).await?;
                                    }
                                    enqueue_outbox_event_on_conn(tx.conn(), &ev).await?;
                                    let (status, stored_result_jcs) =
                                        crate::adapters::tax::response(
                                            &ck,
                                            201,
                                            stored_result_jcs,
                                        )?;
                                    let completed_id = complete_cmd_receipt_cas_pg19(
                                        tx.conn(),
                                        &oid,
                                        &ik,
                                        &lease_token,
                                        status,
                                        &stored_result_jcs,
                                    )
                                    .await?;
                                    tx.stage_sync_change(
                                        SyncChangelogDraft {
                                            entity_table: "cmd_receipt".to_owned(),
                                            id: completed_id.clone(),
                                            op_kind: "UPSERT".to_owned(),
                                            row_version: 1,
                                            payload_jcs: ev.payload_jcs.clone(),
                                        },
                                        ev.occurred_at_utc_ms,
                                    );
                                    Ok((completed_id, status, stored_result_jcs, false))
                                }
                            }
                        })
                    },
                )
                .await;
            let (tx_outcome, post_lsn) = match direct_res {
                Ok(v) => v,
                Err(PgStoreError::LicenseTamperDetected {
                    account_id,
                    scope_key,
                    hwm,
                    reason,
                    problem,
                }) => {
                    if let Some(ref lic_store) = self.entitlement_store {
                        lic_store
                            .persist_tamper_for_org(
                                ctx.org_id.as_str(),
                                &account_id,
                                &scope_key,
                                hwm,
                                &reason,
                                now_secs,
                            )
                            .await;
                    }
                    return Err(problem);
                }
                Err(e) => return Err(e.to_problem_details()),
            };

            let (receipt_id_str, status_code, stored_jcs, replayed) = tx_outcome;
            crate::adapters::tax::check_response(&cmd.command_key, &stored_jcs)?;
            if !replayed {
                self.router
                    .persist_cmd_receipt_wal_lsn_best_effort(ctx, &cmd.idempotency_key, &post_lsn)
                    .await;
            }
            let receipt_id =
                CommandReceiptId::parse(&receipt_id_str).unwrap_or_else(|_| event_id.clone());
            let mut data: Value =
                serde_json::from_str(&stored_jcs).unwrap_or_else(|_| cmd.payload.clone());
            if !replayed
                && !is_metadata
                && let Value::Object(ref mut map) = data
            {
                map.insert("walLsn".to_owned(), Value::String(post_lsn));
            }

            Ok(CommandReceipt {
                cmd_receipt_id: receipt_id,
                status_code: u16::try_from(status_code).unwrap_or(201),
                data,
                idempotency_replayed: replayed,
            })
        })
    }
}

/// Production PostgreSQL [`SemanticQuery`] wired through [`PlacementRouter`], verified
/// `TenantCtx` direction/sensitivity permissions, and dedicated RO `WAIT FOR LSN`
/// (`MODE 'standby_replay'`, `TIMEOUT '500ms'`, `NO_THROW`) with transparent primary fallback.
pub struct PgSemanticQuery {
    router: Arc<PlacementRouter>,
    wait_timeout_ms: u32,
}

impl PgSemanticQuery {
    /// Creates a [`PgSemanticQuery`] with the normative `500 ms` `WAIT FOR LSN` timeout.
    #[must_use]
    pub fn new(router: Arc<PlacementRouter>) -> Self {
        Self {
            router,
            wait_timeout_ms: DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS,
        }
    }

    /// Creates a [`PgSemanticQuery`] with an explicit `WAIT FOR LSN` timeout (ms).
    #[must_use]
    pub fn with_timeout_ms(router: Arc<PlacementRouter>, wait_timeout_ms: u32) -> Self {
        Self {
            router,
            wait_timeout_ms,
        }
    }
}

impl SemanticQuery for PgSemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let explicit_lsn = query
                .filters
                .get("minWalLsn")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let org_id_str = ctx.org_id.to_string();

            let route = self
                .router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let filters_json =
                aifina_core::canonicalize_jcs_string(&query.filters).map_err(|e| {
                    ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                })?;
            let metadata_query =
                aifina_ledger::adapters::queries::query(&query.view_key, &filters_json)?;
            if crate::adapters::payroll::reads::query_ability(&query.view_key).is_some()
                || crate::adapters::tax::query_ability(&query.view_key).is_some()
                || crate::adapters::ru_vat::query_ability(&query.view_key).is_some()
            {
                return crate::adapters::payroll::reads::execute_routed_query(
                    &self.router,
                    ctx,
                    &query.view_key,
                    &query.filters,
                    explicit_lsn.as_deref(),
                    self.wait_timeout_ms,
                )
                .await;
            }
            if let Some((db_path, dek)) = self.router.sqlite_pod_for(&route.pod_id) {
                if let Some(selector) = metadata_query {
                    let ctx = ctx.clone();
                    let sandbox = current_pg_sandbox_mode();
                    return tokio::task::spawn_blocking(move || {
                        let conn =
                            crate::migration::snapshot_and_cdc_sqlite::open_sqlite_migrator_ro(
                                &db_path,
                                dek.as_ref(),
                            )
                            .map_err(|e| e.to_problem_details())?;
                        let tx = conn.unchecked_transaction().map_err(|e| {
                            PgStoreError::Backend(e.to_string()).to_problem_details()
                        })?;
                        aifina_store_sqlite::adapters::metadata::query_metadata(
                            &tx, &ctx, sandbox, selector,
                        )
                    })
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()).to_problem_details())?;
                }
                let summary = crate::sqlite_pod_ops::read_sqlite_org_summary(
                    db_path,
                    dek,
                    org_id_str.clone(),
                )
                .await
                .map_err(|e| e.to_problem_details())?;
                if summary.write_fence_state == "MOVED_READ_ONLY" {
                    self.router.invalidate(ctx.org_id.as_str());
                }
                return Ok(QueryPage {
                    data: json!({
                        "orgId": org_id_str,
                        "tenantId": ctx.tenant_id.to_string(),
                        "activeRoleId": ctx.active_role_id,
                        "policyEpoch": ctx.policy_epoch,
                        "viewKey": query.view_key,
                        "orgVisible": summary.org_found,
                        "outboxCount": summary.outbox_count,
                        "docCount": summary.doc_count,
                        "readRoute": "sqlite_standalone",
                        "walLsn": Value::Null,
                    }),
                    next_cursor: None,
                });
            }

            if let Some(selector) = metadata_query {
                let ctx_copy = ctx.clone();
                let (page, _) = self
                    .router
                    .execute_consistent_read(
                        ctx,
                        &ctx.visible_direction_ids,
                        ctx.read_sensitive,
                        explicit_lsn.as_deref(),
                        self.wait_timeout_ms,
                        move |tx| {
                            let selector = selector.clone();
                            let ctx = ctx_copy.clone();
                            Box::pin(async move {
                                crate::adapters::metadata::query_metadata(
                                    tx.conn(),
                                    &ctx,
                                    current_pg_sandbox_mode(),
                                    selector,
                                )
                                .await
                                .map_err(PgStoreError::Metadata)
                            })
                        },
                    )
                    .await
                    .map_err(|e| e.to_problem_details())?;
                return Ok(page);
            }
            let ((org_found, outbox_count), target) = self
                .router
                .execute_consistent_read(
                    ctx,
                    ctx.visible_direction_ids.as_str(),
                    ctx.read_sensitive,
                    explicit_lsn.as_deref(),
                    self.wait_timeout_ms,
                    |tx| {
                        let oid = org_id_str.clone();
                        Box::pin(async move {
                            let org_cnt: i64 = sqlx::query_scalar(
                                "SELECT count(*) FROM public.core_organization WHERE id = $1",
                            )
                            .bind(&oid)
                            .fetch_one(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

                            let outbox_cnt: i64 = sqlx::query_scalar(
                                "SELECT count(*) FROM public.sys_outbox WHERE org_id = $1",
                            )
                            .bind(&oid)
                            .fetch_one(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

                            Ok((org_cnt > 0, outbox_cnt))
                        })
                    },
                )
                .await
                .map_err(|e| e.to_problem_details())?;

            let route_label = match target {
                ReadRouteTarget::StandbyReplica => "standby_replica",
                ReadRouteTarget::PrimaryFallback => "primary_fallback",
            };
            let latest_lsn = self.router.latest_post_commit_lsn(ctx.org_id.as_str());

            Ok(QueryPage {
                data: json!({
                    "orgId": ctx.org_id.to_string(),
                    "tenantId": ctx.tenant_id.to_string(),
                    "activeRoleId": ctx.active_role_id,
                    "policyEpoch": ctx.policy_epoch,
                    "viewKey": query.view_key,
                    "orgVisible": org_found,
                    "outboxCount": outbox_count,
                    "readRoute": route_label,
                    "walLsn": latest_lsn,
                }),
                next_cursor: None,
            })
        })
    }
}

/// Enforces non-disableable Art. 86 NK RF barriers (`SOD-08` cross-INN batch signing ban +
/// `ClientDirectEgressPolicy` + live `cp_partner_client_grant` MChD 003 check) directly on
/// [`CommandEnvelope`] dispatch so direct `CommandBus` callers cannot bypass HTTP middleware.
async fn enforce_command_bus_art86_barriers(
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    router: &PlacementRouter,
) -> Result<(), ProblemDetails> {
    let requires_targets = cmd.command_key == "bank.batch_sign_payment_orders";
    if requires_targets || cmd.payload.get("targets").is_some() {
        let raw_targets = cmd
            .payload
            .get("targets")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "batch signing requires a non-empty `targets` array",
                )
            })?;
        if raw_targets.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "batch signing target list must contain at least one document",
            ));
        }

        let mut distinct_orgs = BTreeSet::new();
        let mut distinct_inns = BTreeSet::new();
        for (idx, item) in raw_targets.iter().enumerate() {
            let inn = item
                .get("inn")
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("targets[{idx}] missing string field `inn`"),
                    )
                })?;
            if !(inn.len() == 10 || inn.len() == 12) || !inn.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("targets[{idx}] has invalid INN `{inn}` (expected 10 or 12 digits)"),
                ));
            }
            let target_org = match item.get("legalEntityId").and_then(Value::as_str) {
                Some(raw_org) => OrgId::parse(raw_org).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("targets[{idx}] invalid legalEntityId: {e}"),
                    )
                })?,
                None => ctx.org_id.clone(),
            };
            distinct_orgs.insert(target_org.as_str().to_owned());
            distinct_inns.insert(inn.to_owned());
        }

        if distinct_orgs.len() > 1
            || distinct_inns.len() > 1
            || !distinct_orgs.contains(ctx.org_id.as_str())
        {
            let inns_csv = distinct_inns.into_iter().collect::<Vec<_>>().join(", ");
            let orgs_csv = distinct_orgs.into_iter().collect::<Vec<_>>().join(", ");
            return Err(ProblemDetails::from_code(
                "aifina.auth.tax_hygiene_cross_inn_ban",
                format!(
                    "SOD-08 (Art. 86 NK RF): batch signing across multiple legal entities/INNs is strictly prohibited (orgs=[{orgs_csv}], inns=[{inns_csv}])"
                ),
            )
            .with_violations(vec![ProblemViolation {
                field: "targets".to_owned(),
                code: "sod.tax_hygiene.no_batch_cross_inn_sign".to_owned(),
                message: "All documents in a single signing batch MUST belong to exactly one (org_id, inn) pair."
                    .to_owned(),
            }]));
        }
    }

    if let Some(mode_str) = cmd.payload.get("egressMode").and_then(Value::as_str) {
        match mode_str {
            "client_direct" => {}
            "dedicated_org_tunnel" | "shared_corporate_tunnel" => {
                let owner = cmd
                    .payload
                    .get("tunnelOwnerEntityId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            format!("{mode_str} requires `tunnelOwnerEntityId`"),
                        )
                    })?;
                let parsed = OrgId::parse(owner).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid tunnelOwnerEntityId: {e}"),
                    )
                })?;
                if parsed != ctx.org_id {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.tax_hygiene_cross_inn_ban",
                        format!(
                            "independent legal entity `{}` cannot route direct bank/TKS session through foreign tunnel `{parsed}` (Art. 86 NK RF)",
                            ctx.org_id
                        ),
                    ));
                }
            }
            "partner_l0_gateway" => {
                let firm_id = cmd
                    .payload
                    .get("partnerFirmId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ProblemDetails::from_code(
                            "aifina.auth.mchd_required",
                            "partner_l0_gateway requires non-empty `partnerFirmId` and active MChD 003",
                        )
                    })?;
                let grant = router
                    .lookup_active_partner_client_grant(firm_id, ctx.org_id.as_str())
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let valid = grant.as_ref().is_some_and(|g| {
                    g.status == "ACTIVE"
                        && g.mchd_registry_guid
                            .as_deref()
                            .map(str::trim)
                            .is_some_and(|m| {
                                m.len() >= 8 && m.bytes().all(|b| b.is_ascii_graphic())
                            })
                });
                if !valid {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.mchd_required",
                        format!(
                            "L0 partner gateway `{firm_id}` lacks an ACTIVE cp_partner_client_grant with valid MChD 003 for org `{}`",
                            ctx.org_id
                        ),
                    ));
                }
            }
            other => {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("unknown egressMode `{other}`"),
                ));
            }
        }
    }

    Ok(())
}
