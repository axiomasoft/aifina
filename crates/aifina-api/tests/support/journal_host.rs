//! Shared PG journal host for restart contracts.
use super::{DB, database};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
    PlacementRouter, PodRoute, PodTierKind,
};
use aifina_testkit::{TestPg19, document_scenario::Call};
use serde_json::Value;
use std::sync::Arc;

pub(super) fn ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    }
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
pub(super) fn placement_in(
    pool: &PgPool,
    contexts: &[&TenantCtx],
    db: &str,
) -> Arc<PlacementRouter> {
    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools(db, pool.clone(), pool.clone());
    for c in contexts {
        router.seed_l1_route(PodRoute {
            org_id: c.org_id.to_string(),
            pod_id: db.into(),
            db_name: db.into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: pool.clone(),
            ro_pool: pool.clone(),
        });
    }
    router
}
pub(super) async fn command(
    bus: &PgCommandBus,
    c: &TenantCtx,
    call: Call,
) -> Result<(String, bool), String> {
    let result = bus
        .dispatch(
            c,
            CommandEnvelope {
                command_key: call.key.into(),
                idempotency_key: call.idempotency,
                payload: call.body,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok((
        result
            .data
            .get("entryId")
            .or_else(|| result.data.get("aggregateId"))
            .or_else(|| result.data.get("confirmationId"))
            .and_then(Value::as_str)
            .unwrap_or(result.cmd_receipt_id.as_str())
            .to_owned(),
        result.idempotency_replayed,
    ))
}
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
