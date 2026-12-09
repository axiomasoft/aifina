use super::current_pg_sandbox_mode;
use crate::placement_router::{DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS, PlacementRouter, ReadRouteTarget};
use crate::pool_factory::PgStoreError;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use serde_json::{Value, json};
use std::sync::Arc;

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
            if query.view_key == crate::adapters::journal::analytics::VIEW
                || crate::adapters::reports::registered(&query.view_key)
            {
                return crate::adapters::journal::analytics::execute(
                    &self.router,
                    ctx,
                    query,
                    self.wait_timeout_ms,
                )
                .await;
            }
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
            if aifina_migration::opening::view(&query.view_key)
                || crate::adapters::payroll::reads::query_ability(&query.view_key).is_some()
                || crate::adapters::tax::query_ability(&query.view_key).is_some()
                || crate::adapters::ru_vat::query_ability(&query.view_key).is_some()
                || crate::adapters::ru_regimes::query_ability(&query.view_key).is_some()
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
