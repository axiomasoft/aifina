use super::current_pg_sandbox_mode;
use crate::placement_router::{DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS, PlacementRouter, ReadRouteTarget};
use crate::pool_factory::PgStoreError;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use serde_json::{Value, json};
use std::sync::Arc;

fn random_holding_hmac_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    if let Err(err) = getrandom::fill(&mut key) {
        tracing::error!(error = %err, "CSPRNG failed for holding cursor HMAC key");
    }
    key
}

/// Production PostgreSQL [`SemanticQuery`] wired through [`PlacementRouter`], verified
/// `TenantCtx` direction/sensitivity permissions, and dedicated RO `WAIT FOR LSN`
/// (`MODE 'standby_replay'`, `TIMEOUT '500ms'`, `NO_THROW`) with transparent primary fallback.
pub struct PgSemanticQuery {
    router: Arc<PlacementRouter>,
    wait_timeout_ms: u32,
    holding_hmac_key: [u8; 32],
}

impl PgSemanticQuery {
    /// Creates a [`PgSemanticQuery`] with the normative `500 ms` `WAIT FOR LSN` timeout.
    #[must_use]
    pub fn new(router: Arc<PlacementRouter>) -> Self {
        Self {
            router,
            wait_timeout_ms: DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS,
            holding_hmac_key: random_holding_hmac_key(),
        }
    }

    /// Creates a [`PgSemanticQuery`] with an explicit `WAIT FOR LSN` timeout (ms).
    #[must_use]
    pub fn with_timeout_ms(router: Arc<PlacementRouter>, wait_timeout_ms: u32) -> Self {
        Self {
            router,
            wait_timeout_ms,
            holding_hmac_key: random_holding_hmac_key(),
        }
    }

    /// Sets an explicit HMAC-SHA256 key authenticating `holding.consolidated` cursors and links.
    #[must_use]
    pub fn with_holding_hmac_key(mut self, holding_hmac_key: [u8; 32]) -> Self {
        self.holding_hmac_key = holding_hmac_key;
        self
    }
}

impl SemanticQuery for PgSemanticQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            if aifina_config_enterprise::query_ability(&query.view_key).is_some() {
                if current_pg_sandbox_mode() {
                    return Err(aifina_docs::adapters::hitl::denied());
                }
                let verified = ctx.clone();
                return self
                    .router
                    .execute_consistent_read(
                        ctx,
                        &ctx.visible_direction_ids,
                        ctx.read_sensitive,
                        None,
                        self.wait_timeout_ms,
                        move |tx| {
                            Box::pin(async move {
                                aifina_config_enterprise::query(tx, &verified, query, true)
                                    .await
                                    .map_err(PgStoreError::Metadata)
                            })
                        },
                    )
                    .await
                    .map(|(page, _)| page)
                    .map_err(|e| e.to_problem_details());
            }
            if query.view_key
                == aifina_bridges::sibling::settlement_v2::SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW
                || query.view_key
                    == aifina_bridges::sibling::settlement_v2::SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW
            {
                let verified = ctx.clone();
                let view = query.view_key;
                let filters = query.filters;
                let now_ms = jiff::Timestamp::now().as_millisecond();
                return self
                    .router
                    .execute_consistent_read(
                        ctx,
                        &ctx.visible_direction_ids,
                        ctx.read_sensitive,
                        None,
                        self.wait_timeout_ms,
                        move |tx| {
                            Box::pin(async move {
                                crate::adapters::settlement::subscription::execute_subscription_query(
                                    tx.conn(),
                                    &verified,
                                    &view,
                                    &filters,
                                    now_ms,
                                )
                                .await
                                .map_err(PgStoreError::Metadata)
                            })
                        },
                    )
                    .await
                    .map(|(page, _)| page)
                    .map_err(|e| e.to_problem_details());
            }
            if query.view_key == aifina_bridges::sibling::settlement_v2::SETTLEMENT_SNAPSHOT_V2_VIEW
                || query.view_key
                    == aifina_bridges::sibling::settlement_v2::SETTLEMENT_HISTORY_V2_VIEW
                || query.view_key
                    == aifina_bridges::sibling::settlement_v2::SETTLEMENT_BATCH_SNAPSHOT_V2_VIEW
            {
                let verified = ctx.clone();
                let view = query.view_key;
                let filters = query.filters;
                let now_ms = jiff::Timestamp::now().as_millisecond();
                return self
                    .router
                    .execute_consistent_read(
                        ctx,
                        &ctx.visible_direction_ids,
                        ctx.read_sensitive,
                        None,
                        self.wait_timeout_ms,
                        move |tx| {
                            Box::pin(async move {
                                crate::adapters::settlement::deal_reads::execute_v2_query(
                                    tx.conn(),
                                    &verified,
                                    &view,
                                    &filters,
                                    now_ms,
                                )
                                .await
                                .map_err(PgStoreError::Metadata)
                            })
                        },
                    )
                    .await
                    .map(|(page, _)| page)
                    .map_err(|e| e.to_problem_details());
            }
            if query.view_key == aifina_store_sqlite::adapters::finbridge::service::LOOKUP {
                return crate::adapters::finbridge::query(
                    &self.router,
                    ctx,
                    query,
                    self.wait_timeout_ms,
                )
                .await;
            }
            if aifina_docs::adapters::legal_evidence::query_ability(&query.view_key).is_some() {
                return crate::adapters::legal_evidence::query(
                    &self.router,
                    ctx,
                    query,
                    self.wait_timeout_ms,
                )
                .await;
            }
            if aifina_store_sqlite::adapters::scenario::sibling::view(&query.view_key) {
                aifina_tax::adapters::dispatch::authorize(
                    ctx,
                    aifina_store_sqlite::adapters::scenario::ability(&query.view_key),
                    false,
                )?;
                let verified = ctx.clone();
                let view = query.view_key;
                let raw = aifina_core::canonicalize_jcs_string(&query.filters)
                    .map_err(aifina_docs::adapters::hitl::invalid)?;
                return self
                    .router
                    .execute_consistent_read(
                        ctx,
                        &ctx.visible_direction_ids,
                        ctx.read_sensitive,
                        None,
                        self.wait_timeout_ms,
                        move |tx| {
                            Box::pin(async move {
                                crate::adapters::scenario::read(tx, &verified, &view, &raw).await
                            })
                        },
                    )
                    .await
                    .map(|(page, _)| page)
                    .map_err(|e| e.to_problem_details());
            }
            if query.view_key == aifina_store_sqlite::adapters::agent_events::LOOKUP {
                aifina_store_sqlite::adapters::agent_events::authorize_lookup()?;
                let verified = ctx.clone();
                return self
                    .router
                    .execute_consistent_read(
                        ctx,
                        &ctx.visible_direction_ids,
                        ctx.read_sensitive,
                        None,
                        self.wait_timeout_ms,
                        move |tx| {
                            Box::pin(async move {
                                crate::adapters::agent_events::lookup(
                                    tx,
                                    &verified,
                                    query.filters["event"].as_str().unwrap_or(""),
                                )
                                .await
                            })
                        },
                    )
                    .await
                    .map(|(page, _)| page)
                    .map_err(|e| e.to_problem_details());
            }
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
            let explicit_lsn = query.filters.get("minWalLsn").and_then(Value::as_str);

            let route = self
                .router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            if query.view_key == "lic.seats.active" {
                let owner = ctx.clone();
                return self
                    .router
                    .execute_consistent_read(
                        ctx,
                        &ctx.visible_direction_ids,
                        ctx.read_sensitive,
                        None,
                        self.wait_timeout_ms,
                        move |tx| {
                            Box::pin(async move {
                                crate::licensing::seat_lease_repo::list(tx, &owner).await
                            })
                        },
                    )
                    .await
                    .map(|(page, _)| page)
                    .map_err(|e| e.to_problem_details());
            }
            if query.view_key == crate::adapters::holding_snapshot::VIEW_KEY
                && self.router.sqlite_pod_for(&route.pod_id).is_none()
            {
                return crate::adapters::holding_snapshot::execute_semantic_query(
                    &self.router,
                    ctx,
                    query,
                    self.wait_timeout_ms,
                    self.holding_hmac_key,
                )
                .await;
            }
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
                    explicit_lsn,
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
                    ctx.org_id.to_string(),
                )
                .await
                .map_err(|e| e.to_problem_details())?;
                if summary.write_fence_state == "MOVED_READ_ONLY" {
                    self.router.invalidate(ctx.org_id.as_str());
                }
                return Ok(QueryPage {
                    data: json!({
                        "orgId": ctx.org_id.as_str(),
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
                        explicit_lsn,
                        self.wait_timeout_ms,
                        move |tx| {
                            Box::pin(async move {
                                crate::adapters::metadata::query_metadata(
                                    tx.conn(),
                                    &ctx_copy,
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
            let org_id = ctx.org_id.to_string();
            let ((org_found, outbox_count), target) = self
                .router
                .execute_consistent_read(
                    ctx,
                    ctx.visible_direction_ids.as_str(),
                    ctx.read_sensitive,
                    explicit_lsn,
                    self.wait_timeout_ms,
                    move |tx| {
                        Box::pin(async move {
                            sqlx::query_as::<_, (bool, i64)>(
                                "SELECT EXISTS(SELECT 1 FROM public.core_organization WHERE id = $1),
                                        (SELECT count(*) FROM public.sys_outbox WHERE org_id = $1)",
                            )
                            .bind(org_id)
                            .fetch_one(tx.conn())
                            .await
                            .map_err(|e| PgStoreError::Backend(e.to_string()))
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
