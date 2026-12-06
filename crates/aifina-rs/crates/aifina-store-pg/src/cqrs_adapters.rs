//! Production PostgreSQL 19 [`CommandBus`] and [`SemanticQuery`] adapters wired through
//! [`PlacementRouter`], [`PerOrgTokenBucket`], [`TenantTx`], [`OutboxPort`], and `WAIT FOR LSN`.

use std::sync::Arc;

use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, OutboxEvent, QueryPage, QueryRequest,
    SemanticQuery,
};
use serde_json::{Value, json};

use crate::outbox::enqueue_outbox_event_on_conn;
use crate::placement_router::{DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS, PlacementRouter, ReadRouteTarget};
use crate::pool_factory::PgStoreError;
use crate::token_bucket::PerOrgTokenBucket;

/// Production PostgreSQL [`CommandBus`] wired through [`PlacementRouter`] (L1 hint +
/// `55000 AXIOMA_PLACEMENT_FENCED` reload), [`PerOrgTokenBucket`] admission control,
/// `TenantTx` 8-GUC prologue, `sys_outbox` JCS event persistence, and post-commit WAL LSN capture.
pub struct PgCommandBus {
    router: Arc<PlacementRouter>,
    admission: Option<Arc<PerOrgTokenBucket>>,
}

impl PgCommandBus {
    /// Creates a [`PgCommandBus`] bound to `router` and `admission`.
    #[must_use]
    pub fn new(router: Arc<PlacementRouter>, admission: Arc<PerOrgTokenBucket>) -> Self {
        Self {
            router,
            admission: Some(admission),
        }
    }

    /// Creates a [`PgCommandBus`] for use inside HTTP admission middleware that already holds
    /// the per-org [`PerOrgTokenBucket`] permit for the full request/transaction lifecycle.
    #[must_use]
    pub fn new_pre_admitted(router: Arc<PlacementRouter>) -> Self {
        Self {
            router,
            admission: None,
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
            let event_id = CommandReceiptId::generate();
            let now_ms = jiff::Timestamp::now().as_millisecond();
            let event = OutboxEvent {
                event_id: event_id.clone().into(),
                org_id: ctx.org_id.clone(),
                topic: cmd.command_key.clone(),
                payload_jcs,
                occurred_at_utc_ms: now_ms,
            };

            let (_written, post_lsn) = match &self.admission {
                Some(bucket) => self
                    .router
                    .execute_fenced_write(ctx, bucket, "*", true, |tx| {
                        let ev = event.clone();
                        Box::pin(async move {
                            enqueue_outbox_event_on_conn(tx.conn(), &ev).await?;
                            Ok(())
                        })
                    })
                    .await
                    .map_err(|e| e.to_problem_details())?,
                None => self
                    .router
                    .execute_fenced_write_pre_admitted(ctx, "*", true, |tx| {
                        let ev = event.clone();
                        Box::pin(async move {
                            enqueue_outbox_event_on_conn(tx.conn(), &ev).await?;
                            Ok(())
                        })
                    })
                    .await
                    .map_err(|e| e.to_problem_details())?,
            };

            let mut data = cmd.payload;
            if let Value::Object(ref mut map) = data
                && let Some(lsn) = post_lsn
            {
                map.insert("walLsn".to_owned(), Value::String(lsn));
            }

            Ok(CommandReceipt {
                cmd_receipt_id: event_id,
                status_code: 201,
                data,
                idempotency_replayed: false,
            })
        })
    }
}

/// Production PostgreSQL [`SemanticQuery`] wired through [`PlacementRouter`] and
/// dedicated RO `WAIT FOR LSN` (`MODE 'standby_replay'`, `TIMEOUT '500ms'`, `NO_THROW`)
/// with transparent fallback to primary.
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

            let ((org_found, outbox_count), target) = self
                .router
                .execute_consistent_read(
                    ctx,
                    "*",
                    true,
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
