//! Shared PG journal host for restart contracts.
use super::{DB, database};
use aifina_core::TenantCtx;
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_store_pg::{PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementRouter};
use aifina_testkit::TestPg19;
use serde_json::Value;
use std::sync::Arc;

pub(super) fn ctx() -> TenantCtx {
    aifina_testkit::human_ctx("chief_accountant")
}
pub(super) async fn open(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
) -> Result<(PgPool, PgCommandBus, PgSemanticQuery), String> {
    open_in(pg, contexts, DB).await
}
pub(super) async fn open_in(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
    db: &str,
) -> Result<(PgPool, PgCommandBus, PgSemanticQuery), String> {
    let pool = PgPool::connect(&pg.dsn(db, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = if db == DB {
        placement(&pool, contexts)
    } else {
        placement_in(&pool, contexts, db)
    };
    Ok((
        pool,
        PgCommandBus::new(router.clone(), Arc::new(PerOrgTokenBucket::new())),
        PgSemanticQuery::new(router),
    ))
}
pub(super) fn placement(pool: &PgPool, contexts: &[&TenantCtx]) -> Arc<PlacementRouter> {
    placement_in(pool, contexts, DB)
}
#[path = "placement.rs"]
mod placement;
pub(super) fn placement_in(
    pool: &PgPool,
    contexts: &[&TenantCtx],
    db: &str,
) -> Arc<PlacementRouter> {
    placement::placement_in(pool, contexts, db)
}
include!("journal_command.rs");
pub(super) async fn query(
    q: &PgSemanticQuery,
    c: &TenantCtx,
    key: &str,
    v: Value,
) -> Result<Value, String> {
    q.execute(
        c,
        QueryRequest {
            view_key: key.into(),
            filters: v,
            cursor: None,
            limit: 1,
        },
    )
    .await
    .map(|p| p.data)
    .map_err(|e| e.to_string())
}
pub(super) async fn initialize(pg: &TestPg19, contexts: &[&TenantCtx]) -> Result<PgPool, String> {
    initialize_in(pg, contexts, DB).await
}
pub(super) async fn initialize_in(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
    db: &str,
) -> Result<PgPool, String> {
    let admin = PgPool::connect(&pg.dsn(db, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(include_str!(
        "../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&admin)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql("ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime'")
        .execute(&admin)
        .await
        .map_err(|e| e.to_string())?;
    database::apply_dp_ddl(&admin).await?;
    for context in contexts {
        database::seed_pg_org_and_accounts(
            &admin,
            context.tenant_id.as_str(),
            context.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    Ok(admin)
}
