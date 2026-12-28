use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_cp_allocation_and_retry_on_pg() -> Result<(), String> {
    let pg = shared_pg19()?;
    let _su = bootstrap_pg19(pg).await?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_runtime_dev"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let hold_hex = "abcd1234";
    let hold_pod = format!("aifina_acc_{hold_hex}");
    let shared_pod = "aifina_pod_conc_cap_01";
    let hold_ten = TenantId::from_parts(1_775_100_002_000, 0, 1).to_string();
    let shared_ten = TenantId::from_parts(1_775_100_002_000, 0, 2).to_string();

    TenantPodRepo::upsert_pod(
        &cp_pool,
        &PodCatalogEntry {
            pod_id: hold_pod.clone(),
            tier_kind: PodTierKind::DedicatedDb,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 100,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    // Shared pod with only 2 free slots before cap (capacity_max_orgs = 2)
    TenantPodRepo::upsert_pod(
        &cp_pool,
        &PodCatalogEntry {
            pod_id: shared_pod.to_owned(),
            tier_kind: PodTierKind::SharedPod,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 2,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    TenantPodRepo::upsert_tenant_account(
        &cp_pool,
        &TenantAccountRecord {
            id: hold_ten.clone(),
            owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
            external_flex_account_uuid: None,
            display_name: "Holding".to_owned(),
            tier_plan: "HOLDING".to_owned(),
            holding_affinity_hex: Some(hold_hex.to_owned()),
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    TenantPodRepo::upsert_tenant_account(
        &cp_pool,
        &TenantAccountRecord {
            id: shared_ten.clone(),
            owner_identity_id: "usr_01J00000000000000000000002".to_owned(),
            external_flex_account_uuid: None,
            display_name: "Shared".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    // Concurrent allocation of 3 holding orgs + idempotent retry
    let org_h1 = OrgId::from_parts(1_775_100_002_000, 0, 11).to_string();
    let org_h2 = OrgId::from_parts(1_775_100_002_000, 0, 12).to_string();
    let org_h3 = OrgId::from_parts(1_775_100_002_000, 0, 13).to_string();

    let mk_hold_req = |oid: String| PlacementAllocationRequest {
        org_id: oid,
        tenant_account_id: hold_ten.clone(),
        tier_plan: TierPlan::Holding,
        holding_affinity_hex: Some(hold_hex.to_owned()),
        partner_firm_id: None,
        partner_affinity_bucket: None,
        existing_holding_pod_id: None,
        existing_partner_pod_ids: Vec::new(),
    };

    let req1 = mk_hold_req(org_h1.clone());
    let req2 = mk_hold_req(org_h2);
    let req3 = mk_hold_req(org_h3);
    let (r1, r2, r3) = tokio::join!(
        allocate_and_persist_placement(&cp_pool, &req1),
        allocate_and_persist_placement(&cp_pool, &req2),
        allocate_and_persist_placement(&cp_pool, &req3),
    );
    let p1 = r1.map_err(|e| e.to_string())?;
    let p2 = r2.map_err(|e| e.to_string())?;
    let p3 = r3.map_err(|e| e.to_string())?;
    assert_eq!(p1.pod_id, hold_pod);
    assert_eq!(p2.pod_id, hold_pod);
    assert_eq!(p3.pod_id, hold_pod);

    // Retry for org_h1 returns same placement and does not double-increment active_orgs_count
    let retry_p1 = allocate_and_persist_placement(&cp_pool, &mk_hold_req(org_h1))
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(retry_p1.pod_id, hold_pod);

    let count_hold: i32 = sqlx::query_scalar(
        "SELECT active_orgs_count FROM aifina_cp.cp_pod_catalog WHERE pod_id = $1",
    )
    .bind(&hold_pod)
    .fetch_one(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(count_hold, 3);

    Ok(())
}
