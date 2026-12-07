//! PostgreSQL 19 integration & restart contract for CoA profiles (94н + MGMT), `000.OB` bridge,
//! expanded settlement balances (FSBU 4/2023 p.12), `BLAKE3` dimension interning, replay,
//! concurrency, tenant isolation, RLS catalog checks, DB guards, upgrade migration, and HTTP lease.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PartyId, PrefixedUlid, SessionId, TenantCtx,
    TenantId, canonicalize_jcs_string,
};
use aifina_ledger::domain::coa::CoaProfile;
use aifina_ports::{CommandBus, CommandEnvelope, QueryRequest, SemanticQuery};
use aifina_store_pg::{
    PerOrgTokenBucket, PgCommandBus, PgPool, PgSemanticQuery, PlacementFreezeState,
    PlacementRouter, PodRoute, PodTierKind,
};
use aifina_testkit::TestPg19;
use serde_json::{Value, json};

#[path = "../../aifina-store-pg/tests/support/metadata_database.rs"]
mod database;
#[path = "coa_pg_restart/rls_and_guards.rs"]
mod rls_and_guards;
#[path = "coa_pg_restart/scenarios.rs"]
mod scenarios;
#[path = "coa_pg_restart/temporal_and_ownership.rs"]
mod temporal_and_ownership;
#[path = "coa_pg_restart/upgrade_and_http.rs"]
mod upgrade_and_http;

pub(crate) const DB: &str = "coa_restart";
pub(crate) const RSBU_94N_JCS: &str =
    include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
pub(crate) const MGMT_JCS: &str =
    include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

fn new_ctx() -> TenantCtx {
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

async fn open(
    pg: &TestPg19,
    contexts: &[&TenantCtx],
) -> Result<(PgPool, PgCommandBus, PgSemanticQuery), String> {
    let pool = PgPool::connect(&pg.dsn(DB, "aifina_runtime", "coa_runtime_pw"))
        .await
        .map_err(|e| e.to_string())?;
    let router = placement(&pool, contexts);
    Ok((
        pool,
        PgCommandBus::new(router.clone(), Arc::new(PerOrgTokenBucket::new())),
        PgSemanticQuery::new(router),
    ))
}

pub(crate) async fn dispatch(
    bus: &PgCommandBus,
    ctx: &TenantCtx,
    key: &str,
    idem: &str,
    payload: Value,
) -> Result<(String, bool, Value), String> {
    let r = bus
        .dispatch(
            ctx,
            CommandEnvelope {
                command_key: key.to_owned(),
                idempotency_key: idem.to_owned(),
                payload,
            },
        )
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    Ok((r.cmd_receipt_id.to_string(), r.idempotency_replayed, r.data))
}

pub(crate) async fn query(
    reads: &PgSemanticQuery,
    ctx: &TenantCtx,
    view: &str,
    filters: Value,
) -> Result<Value, String> {
    reads
        .execute(
            ctx,
            QueryRequest {
                view_key: view.to_owned(),
                filters,
                cursor: None,
                limit: 500,
            },
        )
        .await
        .map(|p| p.data)
        .map_err(|e| format!("{}: {}", e.code, e.detail))
}

#[tokio::test]
async fn coa_94n_blake3_dimensions_rls_upgrade_and_restart_contract() -> Result<(), String> {
    static PG: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let pg = PG
        .get_or_init(|| TestPg19::start("coa_pg", DB, "coa_admin_pw"))
        .as_ref()
        .map_err(Clone::clone)?;

    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "coa_admin_pw"))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(include_str!(
        "../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&admin)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql("ALTER ROLE aifina_runtime PASSWORD 'coa_runtime_pw'")
        .execute(&admin)
        .await
        .map_err(|e| e.to_string())?;
    database::apply_dp_ddl(&admin).await?;

    let ctx_a = new_ctx();
    let ctx_b = new_ctx();
    for c in [&ctx_a, &ctx_b] {
        database::seed_pg_org_and_accounts(
            &admin,
            c.tenant_id.as_str(),
            c.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let party_a = PartyId::generate();
    let contract_a = PrefixedUlid::generate("cnt").map_err(|e| e.to_string())?;
    let party_b = PartyId::generate();
    let contract_b = PrefixedUlid::generate("cnt").map_err(|e| e.to_string())?;
    scenarios::seed_settlement_refs(&admin, &ctx_a, &party_a, &contract_a).await?;
    scenarios::seed_settlement_refs(&admin, &ctx_b, &party_b, &contract_b).await?;

    let validated_94n = CoaProfile::parse_strict_jcs(RSBU_94N_JCS)
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    assert_eq!(validated_94n.profile.profile_id, "rsbu_94n_baseline");

    let (pool, bus, reads) = open(pg, &[&ctx_a, &ctx_b]).await?;

    // 1. Concurrent bootstrap of 94n profile + universal MGMT profile through ONE universal loader.
    let boot_94n_body = json!({
        "profileJcs": RSBU_94N_JCS,
        "currency": "RUB",
        "effectiveOn": "2026-01-01"
    });
    let (r1, r2) = tokio::join!(
        dispatch(
            &bus,
            &ctx_a,
            "coa.profile.bootstrap",
            "coa-boot-94n-key-0001",
            boot_94n_body.clone()
        ),
        dispatch(
            &bus,
            &ctx_a,
            "coa.profile.bootstrap",
            "coa-boot-94n-key-0002",
            boot_94n_body.clone()
        ),
    );
    let (boot_rcpt, boot_replayed, boot_data) = r1?;
    let (_, _, boot_data_2) = r2?;
    assert!(!boot_replayed);
    assert_eq!(
        boot_data["accountIds"], boot_data_2["accountIds"],
        "concurrent bootstrap must preserve AccountIds"
    );

    let (_, _, mgmt_data) = dispatch(
        &bus,
        &ctx_a,
        "coa.profile.bootstrap",
        "coa-boot-mgmt-key-0001",
        json!({"profileJcs": MGMT_JCS, "currency": "USD", "effectiveOn": "2026-01-01"}),
    )
    .await?;
    assert_eq!(mgmt_data["bookScope"], "MGMT");

    // 2. Verify 94n completeness, 000.OB hidden, expanded balance, supersede, and negative port checks.
    let active_51 = scenarios::verify_94n_and_negative_ports(
        &admin,
        &bus,
        &reads,
        &ctx_a,
        &party_a,
        &contract_a,
        &contract_b,
    )
    .await?;

    // 3. Register tenant-owned ITEM + WAREHOUSE, test BLAKE3 interning, empty -> NULL & isolation.
    let itm = PrefixedUlid::generate("itm").map_err(|e| e.to_string())?;
    let whs = PrefixedUlid::generate("whs").map_err(|e| e.to_string())?;
    let itm_b = PrefixedUlid::generate("itm").map_err(|e| e.to_string())?;
    let whs_b = PrefixedUlid::generate("whs").map_err(|e| e.to_string())?;
    temporal_and_ownership::seed_dim_targets(&bus, &ctx_a, &ctx_b, &itm, &whs, &itm_b, &whs_b)
        .await?;
    let p_fwd = json!({"dimensions": [{"dimTypeCode": "ITEM", "targetUlid": itm}, {"dimTypeCode": "WAREHOUSE", "targetUlid": whs}]});
    let p_rev = json!({"dimensions": [{"dimTypeCode": "WAREHOUSE", "targetUlid": whs}, {"dimTypeCode": "ITEM", "targetUlid": itm}]});
    let p_b = json!({"dimensions": [{"dimTypeCode": "ITEM", "targetUlid": itm_b}, {"dimTypeCode": "WAREHOUSE", "targetUlid": whs_b}]});
    let (d1, d2) = tokio::join!(
        dispatch(
            &bus,
            &ctx_a,
            "coa.dimension_set.intern",
            "coa-dim-intern-fwd-01",
            p_fwd.clone()
        ),
        dispatch(
            &bus,
            &ctx_a,
            "coa.dimension_set.intern",
            "coa-dim-intern-rev-01",
            p_rev.clone()
        ),
    );
    let (dim_rcpt, _, dim_data_1) = d1?;
    let (_, _, dim_data_2) = d2?;
    let dim_id = dim_data_1["dimensionSet"]["dimensionSetId"]
        .as_str()
        .ok_or("missing dimensionSetId")?
        .to_owned();
    assert_eq!(dim_data_2["dimensionSet"]["dimensionSetId"], dim_id);
    let dim_rows_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.fin_dimension_set WHERE org_id = $1")
            .bind(ctx_a.org_id.as_str())
            .fetch_one(&admin)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        dim_rows_count, 1,
        "deduplicated pool must contain exactly 1 row"
    );

    let (_, _, empty_dim) = dispatch(
        &bus,
        &ctx_a,
        "coa.dimension_set.intern",
        "coa-dim-intern-empty-01",
        json!({"dimensions": []}),
    )
    .await?;
    assert_eq!(empty_dim["dimensionSet"], Value::Null);

    let (_, _, dim_b) = dispatch(
        &bus,
        &ctx_b,
        "coa.dimension_set.intern",
        "coa-dim-intern-tenantb-01",
        p_b,
    )
    .await?;
    assert_ne!(dim_b["dimensionSet"]["dimensionSetId"], dim_id);
    temporal_and_ownership::exercise(&bus, &reads, &ctx_a, &itm, &whs, &itm_b, &active_51).await?;

    let outbox_before_restart: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx_a.org_id.as_str())
            .fetch_one(&admin)
            .await
            .map_err(|e| e.to_string())?;
    let pre_restart_dim_jcs = canonicalize_jcs_string(&dim_data_1).map_err(|e| e.to_string())?;

    // 4. Close host & pool, reopen brand-new pool, verify replay, conflict rejection, reads & isolation!
    drop((bus, reads));
    pool.close().await;
    let (pool, bus, reads) = open(pg, &[&ctx_a, &ctx_b]).await?;

    let (replay_boot_rcpt, is_replayed_boot, replay_boot_data) = dispatch(
        &bus,
        &ctx_a,
        "coa.profile.bootstrap",
        "coa-boot-94n-key-0001",
        boot_94n_body,
    )
    .await?;
    assert!(is_replayed_boot);
    assert_eq!(replay_boot_rcpt, boot_rcpt);
    assert_eq!(replay_boot_data, boot_data);

    let (replay_dim_rcpt, is_replayed_dim, replay_dim_data) = dispatch(
        &bus,
        &ctx_a,
        "coa.dimension_set.intern",
        "coa-dim-intern-fwd-01",
        p_fwd,
    )
    .await?;
    assert!(is_replayed_dim);
    assert_eq!(replay_dim_rcpt, dim_rcpt);
    assert_eq!(
        canonicalize_jcs_string(&replay_dim_data).map_err(|e| e.to_string())?,
        pre_restart_dim_jcs
    );

    let outbox_after_replay: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(ctx_a.org_id.as_str())
            .fetch_one(&admin)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        outbox_before_restart, outbox_after_replay,
        "replay must not emit duplicate outbox effects"
    );

    assert!(
        dispatch(
            &bus,
            &ctx_a,
            "coa.dimension_set.intern",
            "coa-dim-intern-fwd-01",
            json!({"dimensions": []})
        )
        .await
        .is_err()
    );

    let by_target = query(
        &reads,
        &ctx_a,
        "coa.dimension_set.by_target",
        json!({"dimTypeCode": "ITEM", "targetUlid": itm}),
    )
    .await?;
    assert_eq!(by_target, json!([dim_id]));
    assert_eq!(
        query(
            &reads,
            &ctx_b,
            "coa.dimension_set.get",
            json!({"dimensionSetId": dim_id})
        )
        .await?,
        Value::Null
    );
    let unique_books: BTreeSet<&str> = [active_51.book_scope.as_str(), "MGMT"]
        .into_iter()
        .collect();
    assert_eq!(unique_books.len(), 2);

    // 5. Run RLS/guard verification, pre-P3.2 upgrade migration + conflict rollback, and live HTTP lease tests.
    rls_and_guards::exercise(
        &admin,
        &pool,
        &ctx_a,
        &ctx_b,
        &active_51,
        &dim_id,
        &party_b,
        &contract_b,
    )
    .await?;
    upgrade_and_http::exercise(pg, &ctx_a).await?;

    drop((bus, reads));
    pool.close().await;
    admin.close().await;
    Ok(())
}
