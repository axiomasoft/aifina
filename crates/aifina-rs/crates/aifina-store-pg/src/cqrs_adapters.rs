//! Production PostgreSQL 19 [`CommandBus`] and [`SemanticQuery`] adapters wired through
//! [`PlacementRouter`], [`PerOrgTokenBucket`], [`TenantTx`], atomic PG 19 T14 `cmd_receipt` +
//! `sys_outbox` co-commit, verified persona scope propagation, and `WAIT FOR LSN`.

use std::future::Future;
use std::sync::{Arc, Mutex};

use aifina_core::{
    CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, OutboxEvent, QueryPage, QueryRequest,
    SemanticQuery,
};
use serde_json::{Value, json};

use crate::outbox::{
    IdempotentClaimOutcome, claim_idempotency_lease_pg19, complete_cmd_receipt_cas_pg19,
    enqueue_outbox_event_on_conn,
};
use crate::placement_router::{DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS, PlacementRouter, ReadRouteTarget};
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantTx, begin_write_tx_with_timeout};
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
}

/// Runs `fut` with an active HTTP Barrier-9 [`HttpTx2Bridge`] scoped to the current task.
pub async fn with_http_tx2_bridge<F: Future>(bridge: HttpTx2Bridge, fut: F) -> F::Output {
    HTTP_TX2_BRIDGE.scope(bridge, fut).await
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
}

impl PgCommandBus {
    /// Creates a [`PgCommandBus`] bound to `router` and `admission`.
    #[must_use]
    pub fn new(router: Arc<PlacementRouter>, admission: Arc<PerOrgTokenBucket>) -> Self {
        Self {
            router,
            admission,
            pre_admitted_shared: false,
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
        }
    }
}

impl CommandBus for PgCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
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
            let event_id = CommandReceiptId::generate();
            let event = OutboxEvent {
                event_id: event_id.clone().into(),
                org_id: ctx.org_id.clone(),
                topic: cmd.command_key.clone(),
                payload_jcs: payload_jcs.clone(),
                occurred_at_utc_ms: now_ms,
            };
            let org_id = ctx.org_id.as_str().to_owned();
            let command_key = cmd.command_key.clone();
            let idemp_key = cmd.idempotency_key.clone();
            let result_jcs_to_store = payload_jcs.clone();

            let is_rls_probe_write = cmd.command_key == "tenancy.rls_probe.write";
            let probe_payload = cmd.payload.clone();
            let probe_org_id = ctx.org_id.as_str().to_owned();
            let probe_ctx_for_timeout = ctx.clone();

            if is_rls_probe_write
                && let Some(timeout_ms) = probe_payload
                    .get("simulateTimeoutMs")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
            {
                let route = self
                    .router
                    .resolve(probe_ctx_for_timeout.org_id.as_str())
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let prologue = crate::tenant_tx::TenantPrologueCtx::from_verified_tenant_ctx(
                    &probe_ctx_for_timeout,
                    route.placement_epoch,
                    current_pg_sandbox_mode(),
                )
                .map_err(|e| e.to_problem_details())?;
                let mut tx = begin_write_tx_with_timeout(&route.rw_pool, &prologue, timeout_ms)
                    .await
                    .map_err(|e| e.to_problem_details())?;
                let sleep_ms = timeout_ms.saturating_add(150);
                let sleep_res = tx.sleep_ms_in_tx(sleep_ms).await;
                let _ = tx.rollback().await;
                return match sleep_res {
                    Err(err) => Err(err.to_problem_details()),
                    Ok(()) => Err(ProblemDetails::from_code(
                        "aifina.http.request_timeout",
                        "simulated statement_timeout did not fire",
                    )),
                };
            }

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
                let (receipt_id_str, post_lsn) = self
                    .router
                    .execute_atomic_idempotent_write(
                        ctx,
                        &self.admission,
                        held_shared_pod_permit,
                        &idemp_key,
                        &lease_token,
                        status_code,
                        &cached_response_jcs,
                        event,
                        move |tx| {
                            let hook = tx_hook.clone();
                            let probe_p = probe_payload.clone();
                            let p_org = probe_org_id.clone();
                            Box::pin(async move {
                                if is_rls_probe_write {
                                    execute_rls_probe_write_in_tx(tx, &p_org, &probe_p).await?;
                                }
                                if let Some(h) = hook {
                                    h(tx).await?;
                                }
                                Ok(())
                            })
                        },
                    )
                    .await
                    .map_err(|e| e.to_problem_details())?;

                bridge.record_committed(receipt_id_str.clone(), post_lsn.clone());
                let receipt_id =
                    CommandReceiptId::parse(&receipt_id_str).unwrap_or_else(|_| event_id.clone());
                let mut data: Value = serde_json::from_str(&cached_response_jcs)
                    .unwrap_or_else(|_| cmd.payload.clone());
                if let Value::Object(ref mut map) = data {
                    map.insert("walLsn".to_owned(), Value::String(post_lsn));
                }
                return Ok(CommandReceipt {
                    cmd_receipt_id: receipt_id,
                    status_code: u16::try_from(status_code).unwrap_or(201),
                    data,
                    idempotency_replayed: false,
                });
            }

            let (tx_outcome, post_lsn) = self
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
                        Box::pin(async move {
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
                                    enqueue_outbox_event_on_conn(tx.conn(), &ev).await?;
                                    let completed_id = complete_cmd_receipt_cas_pg19(
                                        tx.conn(),
                                        &oid,
                                        &ik,
                                        &lease_token,
                                        201,
                                        &rjcs,
                                    )
                                    .await?;
                                    Ok((completed_id, 201, rjcs, false))
                                }
                            }
                        })
                    },
                )
                .await
                .map_err(|e| e.to_problem_details())?;

            let (receipt_id_str, status_code, stored_jcs, replayed) = tx_outcome;
            if !replayed {
                self.router
                    .persist_cmd_receipt_wal_lsn_best_effort(ctx, &cmd.idempotency_key, &post_lsn)
                    .await;
            }
            let receipt_id =
                CommandReceiptId::parse(&receipt_id_str).unwrap_or_else(|_| event_id.clone());
            let mut data: Value =
                serde_json::from_str(&stored_jcs).unwrap_or_else(|_| cmd.payload.clone());
            if !replayed && let Value::Object(ref mut map) = data {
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

            if query.view_key == "tenancy.rls_probe" {
                let ((observed_org, dirs, articles), target) = self
                    .router
                    .execute_consistent_read(
                        ctx,
                        ctx.visible_direction_ids.as_str(),
                        ctx.read_sensitive,
                        explicit_lsn.as_deref(),
                        self.wait_timeout_ms,
                        |tx| {
                            Box::pin(async move {
                                let guc_org: Option<String> =
                                    sqlx::query_scalar("SELECT public.app_org_id()")
                                        .fetch_one(tx.conn())
                                        .await
                                        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                                let dir_rows: Vec<(String, String)> = sqlx::query_as(
                                    "SELECT id, org_id FROM public.ref_direction ORDER BY id ASC",
                                )
                                .fetch_all(tx.conn())
                                .await
                                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                                let art_rows: Vec<(String, String, bool)> = sqlx::query_as(
                                    "SELECT id, org_id, is_sensitive FROM public.ref_article ORDER BY id ASC",
                                )
                                .fetch_all(tx.conn())
                                .await
                                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                                Ok((guc_org, dir_rows, art_rows))
                            })
                        },
                    )
                    .await
                    .map_err(|e| e.to_problem_details())?;

                let route_label = match target {
                    ReadRouteTarget::StandbyReplica => "standby_replica",
                    ReadRouteTarget::PrimaryFallback => "primary_fallback",
                };
                let dirs_json: Vec<Value> = dirs
                    .into_iter()
                    .map(|(id, oid)| json!({ "id": id, "orgId": oid }))
                    .collect();
                let arts_json: Vec<Value> = articles
                    .into_iter()
                    .map(|(id, oid, sens)| json!({ "id": id, "orgId": oid, "isSensitive": sens }))
                    .collect();
                return Ok(QueryPage {
                    data: json!({
                        "orgId": ctx.org_id.to_string(),
                        "observedGucOrgId": observed_org,
                        "directions": dirs_json,
                        "articles": arts_json,
                        "readRoute": route_label,
                    }),
                    next_cursor: None,
                });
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

async fn execute_rls_probe_write_in_tx(
    tx: &mut TenantTx<'_>,
    default_org_id: &str,
    payload: &Value,
) -> Result<(), PgStoreError> {
    if payload
        .get("simulateRollback")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(PgStoreError::Backend(
            "simulated_client_rollback".to_owned(),
        ));
    }
    let target_org = payload
        .get("targetEntityId")
        .and_then(Value::as_str)
        .unwrap_or(default_org_id);
    let art_id = match payload.get("articleId").and_then(Value::as_str) {
        Some(id) => id.to_owned(),
        None => aifina_core::PrefixedUlid::generate("art")
            .map_err(|e| PgStoreError::Backend(e.to_string()))?
            .to_string(),
    };
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Probe Article");
    let is_sensitive = payload
        .get("isSensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let now_ms = jiff::Timestamp::now().as_millisecond();

    sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) \
         VALUES ($1, $2, $3, $4, $5, TRUE, '/', $6, 'PNL_EXP', 'FULL')",
    )
    .bind(&art_id)
    .bind(target_org)
    .bind(now_ms)
    .bind(name)
    .bind(name.to_ascii_lowercase())
    .bind(is_sensitive)
    .execute(tx.conn())
    .await
    .map_err(|e| crate::tenant_tx::map_sqlx_error(e, default_org_id))?;

    Ok(())
}
