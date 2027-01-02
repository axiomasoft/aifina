//! SDK transaction boundary for standalone pools and placement-routed pods.
#![forbid(unsafe_code)]

use std::future::Future;
use std::sync::Arc;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::BoxFuture;
use sqlx::{PgConnection, PgPool};

use super::ops::begin_tenant_tx;
use crate::placement_router::DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS;
use crate::{PerOrgTokenBucket, PgStoreError, PlacementRouter};

tokio::task_local! {
    static SDK_HELD_SHARED_PERMIT: bool;
}

/// Scope to a request that already holds the shared-pod permit for this organization.
pub async fn with_sdk_held_shared_permit<F: Future>(held: bool, f: F) -> F::Output {
    SDK_HELD_SHARED_PERMIT.scope(held, f).await
}

/// Placement and admission strategy shared by all PostgreSQL SDK ports.
#[derive(Clone)]
pub enum PgSdkBackend {
    /// One explicitly selected application, admin or relay pool.
    SinglePool(PgPool),
    /// Resolve the organization for each tenant operation.
    Routed {
        /// Placement, fencing and read-your-writes watermarks.
        router: Arc<PlacementRouter>,
        /// Shared-pod concurrency budget.
        admission: Arc<PerOrgTokenBucket>,
    },
}

fn unavailable() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        "PostgreSQL unavailable",
    )
    .with_status(503)
}

fn schema_missing() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.storage.schema_missing",
        "No ready PostgreSQL SDK domain storage. Check pod registration and migration 0018.",
    )
    .with_status(503)
}

fn map_pg_store_err(err: PgStoreError) -> ProblemDetails {
    match err {
        PgStoreError::Metadata(problem) => problem,
        PgStoreError::Backend(_) => unavailable(),
        PgStoreError::PlacementFenced(_) => err.to_problem_details().with_status(503),
        _ => err.to_problem_details(),
    }
}

/// Preserve the driver's placement classification across SDK helpers returning ProblemDetails.
pub(super) fn sql_error(err: sqlx::Error) -> ProblemDetails {
    map_pg_store_err(crate::tenant_tx::map_sqlx_error(err, "sdk"))
}

fn operation_error(problem: ProblemDetails) -> PgStoreError {
    if problem.code == "axioma.sys.placement_fenced" {
        PgStoreError::PlacementFenced(problem.detail)
    } else {
        // An outer Err makes the router roll back and skip the placement retry.
        PgStoreError::Metadata(problem)
    }
}

type Operation<'a, T> = BoxFuture<'a, Result<T, ProblemDetails>>;

async fn execute_single<T, F>(pool: &PgPool, ctx: &TenantCtx, op: F) -> Result<T, ProblemDetails>
where
    F: for<'tx> FnOnce(&'tx mut PgConnection) -> Operation<'tx, T>,
{
    let mut tx = begin_tenant_tx(pool, ctx).await?;
    let value = op(&mut tx).await?;
    tx.commit().await.map_err(sql_error)?;
    Ok(value)
}

impl PgSdkBackend {
    /// Returns the explicitly configured pool, never an arbitrary pod.
    #[must_use]
    pub fn single_pool(&self) -> Option<&PgPool> {
        match self {
            Self::SinglePool(pool) => Some(pool),
            Self::Routed { .. } => None,
        }
    }

    /// Context-free administrative and legacy worker calls need an explicit pool.
    pub fn require_single_pool(&self) -> Result<&PgPool, ProblemDetails> {
        self.single_pool().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.storage.single_pool_required",
                "This operation requires an explicitly selected PostgreSQL pool",
            )
            .with_status(503)
        })
    }

    /// Execute a replayable operation. Each fenced attempt owns its inputs.
    pub fn exec_write<'a, T, F>(
        &'a self,
        ctx: &'a TenantCtx,
        op: F,
    ) -> BoxFuture<'a, Result<T, ProblemDetails>>
    where
        T: Send + 'static,
        F: for<'tx> FnOnce(&'tx mut PgConnection) -> Operation<'tx, T> + Clone + Send + 'static,
    {
        Box::pin(async move {
            match self {
                Self::SinglePool(pool) => execute_single(pool, ctx, op).await,
                Self::Routed { router, admission } => {
                    let held = SDK_HELD_SHARED_PERMIT
                        .try_with(|held| *held)
                        .unwrap_or(false);
                    router
                        .execute_fenced_write_with_admission(
                            ctx,
                            admission,
                            held,
                            &ctx.visible_direction_ids,
                            ctx.read_sensitive,
                            move |tx| {
                                let attempt = op.clone()(tx.conn());
                                Box::pin(async move { attempt.await.map_err(operation_error) })
                            },
                        )
                        .await
                        .map(|(value, _)| value)
                        .map_err(map_pg_store_err)
                }
            }
        })
    }

    /// Read with the router's WAL watermark and transparent primary fallback.
    pub fn exec_read<'a, T, F>(
        &'a self,
        ctx: &'a TenantCtx,
        op: F,
    ) -> BoxFuture<'a, Result<T, ProblemDetails>>
    where
        T: Send + 'static,
        F: for<'tx> FnOnce(&'tx mut PgConnection) -> Operation<'tx, T> + Send + 'static,
    {
        Box::pin(async move {
            match self {
                Self::SinglePool(pool) => execute_single(pool, ctx, op).await,
                Self::Routed { router, .. } => router
                    .execute_consistent_read(
                        ctx,
                        &ctx.visible_direction_ids,
                        ctx.read_sensitive,
                        None,
                        DEFAULT_WAIT_FOR_LSN_TIMEOUT_MS,
                        move |tx| {
                            let read = op(tx.conn());
                            Box::pin(async move { read.await.map_err(PgStoreError::Metadata) })
                        },
                    )
                    .await
                    .map(|(value, _)| value)
                    .map_err(map_pg_store_err),
            }
        })
    }

    /// Probe every registered primary without applying DDL.
    pub async fn verify_schema_ready(&self) -> Result<(), ProblemDetails> {
        match self {
            Self::SinglePool(pool) => verify_pool(pool).await,
            Self::Routed { router, .. } => {
                let pools = router.registered_pod_rw_pools();
                if pools.is_empty() {
                    return Err(schema_missing());
                }
                for (_, pool) in pools {
                    verify_pool(&pool).await?;
                }
                Ok(())
            }
        }
    }
}

async fn verify_pool(pool: &PgPool) -> Result<(), ProblemDetails> {
    use aifina_schema_gen::sdk_domain_tables::{SDK_ALL_TABLES, SDK_TENANT_TABLES};

    let ready: bool = sqlx::query_scalar(
        "WITH policies AS (
            SELECT *, concat_ws(' ', qual, with_check) AS predicate
            FROM pg_policies
            WHERE schemaname = 'public' AND tablename = ANY($2::text[])
        ),
        app_roles AS (
            SELECT rolname::text AS role_name
            FROM pg_roles
            WHERE rolname IN ('axioma_app', 'aifina_app')
        )
        SELECT (SELECT count(*) FROM pg_tables
                WHERE schemaname = 'public' AND tablename = ANY($1::text[])) = cardinality($1)
           AND (SELECT count(*) FROM pg_class
                WHERE relnamespace = 'public'::regnamespace AND relname = ANY($2)
                  AND relrowsecurity AND relforcerowsecurity) = cardinality($2)
           AND NOT EXISTS (SELECT FROM policies
                WHERE 'public' = ANY(roles) OR strpos(predicate, 'app.org_id') > 0)
           AND EXISTS (SELECT 1 FROM app_roles)
           AND (SELECT count(*) FROM (
                SELECT r.role_name, t.tablename
                FROM app_roles r
                CROSS JOIN unnest($2::text[]) AS t(tablename)
                WHERE EXISTS (
                    SELECT 1 FROM policies p
                    WHERE p.tablename = t.tablename
                      AND p.cmd = 'ALL'
                      AND p.permissive = 'RESTRICTIVE'
                      AND r.role_name = ANY(p.roles)
                      AND regexp_replace(coalesce(p.qual, ''), '::text', '', 'g')
                          = '(org_id = NULLIF(current_setting(''axioma.org_id'', true), ''''))'
                      AND regexp_replace(coalesce(p.with_check, ''), '::text', '', 'g')
                          = '(org_id = NULLIF(current_setting(''axioma.org_id'', true), ''''))'
                )
                AND EXISTS (
                    SELECT 1 FROM policies p
                    WHERE p.tablename = t.tablename
                      AND p.cmd = 'ALL'
                      AND p.permissive = 'PERMISSIVE'
                      AND r.role_name = ANY(p.roles)
                      AND regexp_replace(coalesce(p.qual, ''), '::text', '', 'g')
                          = '(NULLIF(current_setting(''axioma.org_id'', true), '''') IS NOT NULL)'
                      AND regexp_replace(coalesce(p.with_check, ''), '::text', '', 'g')
                          = '(org_id = NULLIF(current_setting(''axioma.org_id'', true), ''''))'
                )
           ) paired) = (SELECT count(*) FROM app_roles) * cardinality($2)
           AND EXISTS (SELECT FROM pg_roles WHERE rolname = 'aifina_sdk_outbox_relay'
                AND NOT rolcanlogin AND NOT rolbypassrls AND NOT rolsuper)
           AND (SELECT count(*) FROM policies WHERE tablename = 'sdk_outbox'
                AND 'aifina_sdk_outbox_relay' = ANY(roles)
                AND ((policyname = 'sdk_outbox_relay_select' AND cmd = 'SELECT')
                  OR (policyname = 'sdk_outbox_relay_update' AND cmd = 'UPDATE'))) = 2",
    )
    .bind(SDK_ALL_TABLES)
    .bind(SDK_TENANT_TABLES)
    .fetch_one(pool)
    .await
    .map_err(|_| unavailable())?;
    if !ready {
        return Err(schema_missing());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_failures_preserve_status_and_skip_placement_retry() {
        for status in [404, 409, 422] {
            let problem = ProblemDetails::from_code("aifina.document.not_found", "domain error")
                .with_status(status);
            let error = operation_error(problem.clone());
            assert!(matches!(error, PgStoreError::Metadata(_)));
            assert_eq!(map_pg_store_err(error), problem);
        }
    }
}
