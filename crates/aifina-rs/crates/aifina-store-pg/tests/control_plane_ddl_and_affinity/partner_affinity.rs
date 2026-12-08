use super::*;

#[test]
fn affinity_allocator_enforces_dedicated_isolation_and_partner_two_pod_cap() -> Result<(), String> {
    let make_pod = |id: &str, tier: PodTierKind, active: i32, cap: i32| PodCatalogEntry {
        pod_id: id.to_owned(),
        tier_kind: tier,
        region_code: "ru-msk".to_owned(),
        odyssey_rw_endpoint: "postgres://aifina_runtime:pw@127.0.0.1:6432/db".to_owned(),
        odyssey_ro_endpoint: "postgres://aifina_runtime:pw@127.0.0.1:6432/db_ro".to_owned(),
        direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
        capacity_max_orgs: cap,
        active_orgs_count: active,
        approx_journal_lines: 0,
        status: PodStatus::OnlineAccepting,
    };

    // Major 3a: Two new PRO accounts without holding_affinity_hex MUST NOT share a Dedicated DB!
    let mut pods = vec![
        make_pod("aifina_acc_pool_01", PodTierKind::DedicatedDb, 0, 100),
        make_pod("aifina_acc_pool_02", PodTierKind::DedicatedDb, 0, 100),
    ];
    let pro_req_1 = PlacementAllocationRequest {
        org_id: OrgId::from_parts(1_775_100_005_000, 0, 1).to_string(),
        tenant_account_id: TenantId::from_parts(1_775_100_005_000, 0, 1).to_string(),
        tier_plan: TierPlan::Pro,
        holding_affinity_hex: None,
        partner_firm_id: None,
        partner_affinity_bucket: None,
        existing_holding_pod_id: None,
        existing_partner_pod_ids: Vec::new(),
    };
    let d1 = AffinityAllocator::plan_placement(&pro_req_1, &pods).map_err(|e| e.to_string())?;
    // Mark chosen pod as occupied (active_orgs_count = 1)
    for p in &mut pods {
        if p.pod_id == d1.pod_id {
            p.active_orgs_count = 1;
        }
    }
    let pro_req_2 = PlacementAllocationRequest {
        org_id: OrgId::from_parts(1_775_100_005_000, 0, 2).to_string(),
        tenant_account_id: TenantId::from_parts(1_775_100_005_000, 0, 2).to_string(),
        tier_plan: TierPlan::Pro,
        holding_affinity_hex: None,
        partner_firm_id: None,
        partner_affinity_bucket: None,
        existing_holding_pod_id: None,
        existing_partner_pod_ids: Vec::new(),
    };
    let d2 = AffinityAllocator::plan_placement(&pro_req_2, &pods).map_err(|e| e.to_string())?;
    assert_ne!(
        d1.pod_id, d2.pod_id,
        "two distinct PRO accounts without affinity hex must NEVER share a Dedicated DB"
    );
    // Mark second pod occupied -> a 3rd PRO account with no empty DedicatedDb MUST fail closed!
    for p in &mut pods {
        if p.pod_id == d2.pod_id {
            p.active_orgs_count = 1;
        }
    }
    let pro_req_3 = PlacementAllocationRequest {
        org_id: OrgId::from_parts(1_775_100_005_000, 0, 3).to_string(),
        tenant_account_id: TenantId::from_parts(1_775_100_005_000, 0, 3).to_string(),
        tier_plan: TierPlan::Pro,
        holding_affinity_hex: None,
        partner_firm_id: None,
        partner_affinity_bucket: None,
        existing_holding_pod_id: None,
        existing_partner_pod_ids: Vec::new(),
    };
    assert!(
        AffinityAllocator::plan_placement(&pro_req_3, &pods).is_err(),
        "3rd PRO account must fail closed rather than reusing an occupied Dedicated DB"
    );

    // Major 3b: A partner whose 2 existing SHARED_PODs are full MUST NOT receive a 3rd pod!
    let shared_pods = vec![
        make_pod("aifina_pod_0001", PodTierKind::SharedPod, 4_000, 4_000),
        make_pod("aifina_pod_0002", PodTierKind::SharedPod, 4_000, 4_000),
        make_pod("aifina_pod_0003", PodTierKind::SharedPod, 0, 4_000),
    ];
    let partner_req_full = PlacementAllocationRequest {
        org_id: OrgId::from_parts(1_775_100_006_000, 0, 1).to_string(),
        tenant_account_id: TenantId::from_parts(1_775_100_006_000, 0, 1).to_string(),
        tier_plan: TierPlan::Standard,
        holding_affinity_hex: None,
        partner_firm_id: Some("prt_01J00000000000000000000001".to_owned()),
        partner_affinity_bucket: Some(7),
        existing_holding_pod_id: None,
        existing_partner_pod_ids: vec!["aifina_pod_0001".to_owned(), "aifina_pod_0002".to_owned()],
    };
    assert!(
        AffinityAllocator::plan_placement(&partner_req_full, &shared_pods).is_err(),
        "partner with 2 full existing shared pods must fail closed rather than receiving a 3rd pod"
    );

    // With only 1 full existing shared pod, expanding to a 2nd shared pod IS allowed!
    let partner_req_one = PlacementAllocationRequest {
        existing_partner_pod_ids: vec!["aifina_pod_0001".to_owned()],
        ..partner_req_full
    };
    let expanded = AffinityAllocator::plan_placement(&partner_req_one, &shared_pods)
        .map_err(|e| e.to_string())?;
    assert_eq!(expanded.pod_id, "aifina_pod_0003");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m3_stale_partner_hint_cannot_defeat_two_pod_cap() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_runtime_dev"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let firm_id = PrefixedUlid::from_parts("prt", 1_775_100_020_000, 0, 1)
        .map_err(|e| e.to_string())?
        .to_string();
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_firm
             (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status)
         VALUES ($1, 'usr_01J00000000000000000000001', 'slug-m3-stale-hint', 'M3 Firm', 9, 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&firm_id)
    .execute(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;

    let p1 = "aifina_pod_m3_full_01";
    let p2 = "aifina_pod_m3_full_02";
    let p3 = "aifina_pod_m3_open_03";
    for (pid, active) in [(p1, 4_000i32), (p2, 4_000i32), (p3, 0i32)] {
        TenantPodRepo::upsert_pod(
            &cp_pool,
            &PodCatalogEntry {
                pod_id: pid.to_owned(),
                tier_kind: PodTierKind::SharedPod,
                region_code: "ru-msk".to_owned(),
                odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
                odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
                direct_pg_migrator_dsn_ref: "vault://direct".to_owned(),
                capacity_max_orgs: 4_000,
                active_orgs_count: active,
                approx_journal_lines: 0,
                status: PodStatus::OnlineAccepting,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    // Seed 2 active client orgs for this partner on BOTH full pods (p1 and p2)
    for (seq, pod_id) in [(1u64, p1), (2u64, p2)] {
        let ten = TenantId::from_parts(1_775_100_020_000, 0, seq).to_string();
        let org = OrgId::from_parts(1_775_100_020_000, 0, seq).to_string();
        let grant = PrefixedUlid::from_parts("grn", 1_775_100_020_000, 0, seq)
            .map_err(|e| e.to_string())?
            .to_string();
        TenantPodRepo::upsert_tenant_account(
            &cp_pool,
            &TenantAccountRecord {
                id: ten.clone(),
                owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
                external_flex_account_uuid: None,
                display_name: format!("M3 Client {seq}"),
                tier_plan: "STANDARD".to_owned(),
                holding_affinity_hex: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_placement
                 (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, placement_epoch, freeze_state)
             VALUES ($1, $2, $3, $3, 9, 1, 'ACTIVE')
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(&org)
        .bind(&ten)
        .bind(pod_id)
        .execute(&cp_pool)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO aifina_cp.cp_partner_client_grant
                 (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, status)
             VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&grant)
        .bind(&firm_id)
        .bind(&ten)
        .bind(&org)
        .execute(&cp_pool)
        .await
        .map_err(|e| e.to_string())?;
    }

    // Now request allocation for a 3rd org of the same partner passing a STALE hint
    // naming ONLY ONE of the two full pods (`vec![p1]`) while `p3` has open capacity!
    let ten3 = TenantId::from_parts(1_775_100_020_000, 0, 3).to_string();
    let org3 = OrgId::from_parts(1_775_100_020_000, 0, 3).to_string();
    TenantPodRepo::upsert_tenant_account(
        &cp_pool,
        &TenantAccountRecord {
            id: ten3.clone(),
            owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
            external_flex_account_uuid: None,
            display_name: "M3 Client 3".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    let res = allocate_and_persist_placement(
        &cp_pool,
        &PlacementAllocationRequest {
            org_id: org3.clone(),
            tenant_account_id: ten3,
            tier_plan: TierPlan::Standard,
            holding_affinity_hex: None,
            partner_firm_id: Some(firm_id),
            partner_affinity_bucket: Some(9),
            existing_holding_pod_id: None,
            existing_partner_pod_ids: vec![p1.to_owned()],
        },
    )
    .await;
    assert!(
        res.is_err(),
        "stale 1-pod partner hint MUST NOT defeat the authoritative 2-pod cap in allocate_and_persist_placement"
    );

    let p3_count: i32 = sqlx::query_scalar(
        "SELECT active_orgs_count FROM aifina_cp.cp_pod_catalog WHERE pod_id = $1",
    )
    .bind(p3)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(p3_count, 0, "third pod must remain untouched (0 reserved)");

    Ok(())
}
