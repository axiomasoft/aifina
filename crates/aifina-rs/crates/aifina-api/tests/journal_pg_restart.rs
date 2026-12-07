//! PostgreSQL 19 contract using the tenant transaction and a new connection pool on reopen.
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
    PlacementRouter, PodRoute, PodTierKind,
};
use aifina_testkit::{TestPg19, document_scenario::Call, journal_scenario::exercise};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};

#[path = "../../aifina-store-pg/tests/support/metadata_database.rs"]
mod database;
#[path = "journal_pg_restart/direct.rs"]
mod direct;
#[path = "journal_pg_restart/guards.rs"]
mod guards;
#[path = "journal_pg_restart/history.rs"]
mod history;
#[path = "journal_pg_restart/http.rs"]
mod http;
#[path = "metadata_restart/http_host.rs"]
mod http_host;
#[path = "journal_pg_restart/projections.rs"]
mod projections;
const DB: &str = "journal_restart";
fn ctx() -> TenantCtx {
    TenantCtx {
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    }
}
async fn open(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
) -> Result<(PgPool, PgCommandBus, PgSemanticQuery), String> {
    let pool = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = placement(&pool, contexts);
    Ok((
        pool,
        PgCommandBus::new(router.clone(), Arc::new(PerOrgTokenBucket::new())),
        PgSemanticQuery::new(router),
    ))
}
fn placement(pool: &PgPool, contexts: &[&TenantCtx]) -> Arc<PlacementRouter> {
    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools(DB, pool.clone(), pool.clone());
    for c in contexts {
        router.seed_l1_route(PodRoute {
            org_id: c.org_id.to_string(),
            pod_id: DB.into(),
            db_name: DB.into(),
            tier_kind: PodTierKind::DedicatedDb,
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: pool.clone(),
            ro_pool: pool.clone(),
        });
    }
    router
}
async fn command(bus: &PgCommandBus, c: &TenantCtx, call: Call) -> Result<(String, bool), String> {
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
            .and_then(Value::as_str)
            .unwrap_or(result.cmd_receipt_id.as_str())
            .to_owned(),
        result.idempotency_replayed,
    ))
}
async fn query(q: &PgSemanticQuery, c: &TenantCtx, key: &str, v: Value) -> Result<Value, String> {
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
#[tokio::test]
async fn journal_replay_isolation_and_concurrent_reversal() -> Result<(), String> {
    let instance = OnceLock::new();
    let pg = instance
        .get_or_init(|| TestPg19::start("metadata", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    let c = ctx();
    let other = ctx();
    sqlx::raw_sql(include_str!(
        "../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&admin)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql("ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime'")
        .execute(&admin)
        .await
        .map_err(|e| e.to_string())?;
    database::apply_dp_ddl(&admin).await?;
    for context in [&c, &other] {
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
    history::exercise(pg, &admin)
        .await
        .map_err(|e| e.to_string())?;
    let (pool, bus, reads) = open(pg, &[&c, &other]).await?;
    let scenario = exercise(
        async |call| command(&bus, &c, call).await,
        async |key: &str, v| query(&reads, &c, key, v).await,
    )
    .await?;
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&c, &other]).await?;
    scenario
        .verify_restart(
            async |call| command(&bus, &c, call).await,
            async |key: &str, v| query(&reads, &c, key, v).await,
        )
        .await?;
    assert_eq!(
        query(
            &reads,
            &other,
            "fin.journal_entry",
            json!({"entryId":scenario.original})
        )
        .await?,
        Value::Null
    );
    let original = query(
        &reads,
        &c,
        "fin.journal_entry",
        json!({"entryId":scenario.original}),
    )
    .await?;
    direct::exercise(&pool, &c, &original)
        .await
        .map_err(|e| e.to_string())?;
    guards::exercise(&admin, &pool, &bus, &reads, &c, &other, &scenario)
        .await
        .map_err(|e| e.to_string())?;
    admin.close().await;
    http::exercise(pg, &c, &scenario.manual).await?;
    let mut tasks = tokio::task::JoinSet::new();
    let bus = Arc::new(bus);
    for n in 0..10 {
        let bus = bus.clone();
        let ctx = c.clone();
        let entry = scenario.race_target.clone();
        tasks.spawn(async move {
            command(
                &bus,
                &ctx,
                Call::new(
                    "ledger.red_storno",
                    &format!("race-{n}"),
                    json!({"entryId":entry,"occurredOn":"2026-03-06","reason":"duplicate"}),
                ),
            )
            .await
        });
    }
    let mut successes = 0;
    let mut conflicts = 0;
    while let Some(r) = tasks.join_next().await {
        match r.map_err(|e| e.to_string())? {
            Ok(_) => successes += 1,
            Err(e) if e.contains("storno_overflow") => conflicts += 1,
            Err(e) => return Err(e),
        }
    }
    assert_eq!((successes, conflicts), (1, 9));
    projections::exercise(pg, &pool, &c, &original)
        .await
        .map_err(|e| e.to_string())?;
    drop((bus, reads));
    pool.close().await;
    Ok(())
}
