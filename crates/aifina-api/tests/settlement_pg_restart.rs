//! PostgreSQL 19 settlement restart E2E, paired FORCE RLS, P3.3 upgrade, HTTP pre-admitted route,
//! and `PROP-P3.4-02` (F01 concurrent double-clearing race — 20 concurrent tasks).

use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
    PlacementRouter, PodRoute, PodTierKind,
};
use aifina_testkit::{
    TestPg19, document_scenario::Call, settlement_scenario::exercise_before_restart,
};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};

use aifina_store_pg::metadata_database as database;
#[path = "settlement_pg_restart/direct_rls_and_upgrade.rs"]
mod direct_rls_and_upgrade;
#[path = "settlement_pg_restart/fx.rs"]
mod fx;
#[path = "settlement_pg_restart/fx_atomicity.rs"]
mod fx_atomicity;
#[path = "settlement_pg_restart/http_and_race.rs"]
mod http_and_race;
#[path = "metadata_restart/http_host.rs"]
mod http_host;

const DB: &str = "settlement_restart";

fn ctx() -> TenantCtx {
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

pub(crate) fn placement(pool: &PgPool, contexts: &[&TenantCtx]) -> Arc<PlacementRouter> {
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

pub(crate) async fn open(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
) -> Result<(PgPool, PgCommandBus, PgSemanticQuery), String> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .connect(&pg.dsn(DB, "aifina_runtime", "metadata_runtime"))
        .await
        .map_err(|e| e.to_string())?;
    let router = placement(&pool, contexts);
    Ok((
        pool,
        PgCommandBus::new(router.clone(), Arc::new(PerOrgTokenBucket::new())),
        PgSemanticQuery::new(router),
    ))
}

pub(crate) async fn command(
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
            .and_then(Value::as_str)
            .unwrap_or(result.cmd_receipt_id.as_str())
            .to_owned(),
        result.idempotency_replayed,
    ))
}

pub(crate) async fn query(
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

/// `QueryPage.next_cursor` carries the keyset position of the last row until the final page.
async fn assert_next_cursor(q: &PgSemanticQuery, c: &TenantCtx) -> Result<(), String> {
    let page = |filters: Value| {
        q.execute(
            c,
            QueryRequest {
                view_key: "fin.open_items".into(),
                filters,
                cursor: None,
                limit: 1,
            },
        )
    };
    let all = page(json!({})).await.map_err(|e| e.to_string())?.data;
    let rows = all.as_array().ok_or("open items")?;
    let first = page(json!({"pageSize": 2}))
        .await
        .map_err(|e| e.to_string())?;
    let expected = format!(
        "{}|{}",
        rows[1]["economicDate"].as_str().ok_or("economicDate")?,
        rows[1]["id"].as_str().ok_or("id")?
    );
    if first.next_cursor.as_deref() != Some(expected.as_str()) {
        return Err(format!(
            "nextCursor {:?}, expected {expected}",
            first.next_cursor
        ));
    }
    let last = page(json!({"pageSize": rows.len()}))
        .await
        .map_err(|e| e.to_string())?;
    if last.next_cursor.is_some() {
        return Err("a page holding every row must not return a cursor".to_owned());
    }
    Ok(())
}

#[tokio::test]
async fn settlement_pg19_restart_rls_upgrade_http_and_concurrent_race() -> Result<(), String> {
    static INSTANCE: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = INSTANCE
        .get_or_init(|| TestPg19::start("settlement", DB, "metadata_admin"))
        .as_ref()
        .map_err(Clone::clone)?;
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;

    let c = ctx();
    let other = ctx();
    sqlx::raw_sql(include_str!(
        "../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&admin)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(
        "ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime';
         ALTER ROLE aifina_runtime SET lock_timeout = '15s';",
    )
    .execute(&admin)
    .await
    .map_err(|e| e.to_string())?;

    // 1. Apply DP DDL (including P3.4 settlement guards + paired FORCE RLS) and verify TRUE P3.3 upgrade.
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
    fx::seed_pg_fx_reference(&admin, &c).await?;
    direct_rls_and_upgrade::verify_p33_upgrade_preserves_legacy_seal(pg, &admin).await?;
    sqlx::raw_sql(
        "ALTER ROLE aifina_runtime PASSWORD 'metadata_runtime';
         ALTER ROLE aifina_runtime SET lock_timeout = '15s';",
    )
    .execute(&admin)
    .await
    .map_err(|e| e.to_string())?;

    // 2. Shared settlement_scenario Part 1 BEFORE pool restart.
    let (pool, bus, reads) = open(pg, &[&c, &other]).await?;
    let scenario = exercise_before_restart(
        async |call| command(&bus, &c, call).await,
        async |key: &str, v| query(&reads, &c, key, v).await,
    )
    .await?;
    fx::verify_p34_fx_upgrade(&admin, &c).await?;
    let fx_state = aifina_testkit::settlement_scenario::fx::exercise_fx_before_restart(
        async |call| command(&bus, &c, call).await,
        async |key: &str, v| query(&reads, &c, key, v).await,
        &scenario.dir,
        &scenario.art,
    )
    .await?;

    // Mid-tranche pool shutdown & reopen!
    drop((bus, reads));
    pool.close().await;

    let (pool, bus, reads) = open(pg, &[&c, &other]).await?;
    scenario
        .exercise_after_restart(
            async |call| command(&bus, &c, call).await,
            async |key: &str, v| query(&reads, &c, key, v).await,
        )
        .await?;
    assert_next_cursor(&reads, &c).await?;
    fx_state
        .exercise_fx_after_restart(
            async |call| command(&bus, &c, call).await,
            async |key: &str, v| query(&reads, &c, key, v).await,
        )
        .await?;

    // 3. Cross-tenant isolation check via SemanticQuery.
    let foreign_items = query(
        &reads,
        &other,
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": scenario.rc_party, "contractId": scenario.rc_contract}),
    )
    .await?;
    assert_eq!(
        foreign_items,
        json!([]),
        "foreign tenant must see 0 open items"
    );

    // 4. Direct PG 19 FORCE RLS, WORM, trigger-only UPDATE, 4-component CHECK, deferred seal FK, view checks.
    direct_rls_and_upgrade::verify_direct_pg_guards(&admin, &pool, &c, &other, &scenario).await?;
    fx::verify_contract_rule_lock(&pool, &c, &fx_state.ue_fix_contract).await?;
    fx::verify_pg_fx_guards(&admin, &pool, &c, &other, &fx_state).await?;

    // 5. PROP-P3.4-02 (F01 Concurrent Double-Clearing Race): 20 concurrent tasks vs 12_200_000 advance.
    let bus = Arc::new(bus);
    http_and_race::verify_concurrent_double_clearing_race(bus.clone(), &reads, &c, &scenario)
        .await?;

    // 6. Real Axum HTTP pre-admitted route + replay after restart + view read + FX HTTP/RBAC.
    http_and_race::verify_http_pre_admitted_route(pg, &c, &scenario).await?;
    fx_atomicity::verify_pg_fx_atomicity_and_race(pg, &admin, &c, &other, &fx_state).await?;
    fx::verify_http_fx_revalue_and_rbac(pg, &c, &fx_state).await?;

    drop((bus, reads));
    pool.close().await;
    admin.close().await;
    Ok(())
}
