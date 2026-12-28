use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_plane_tables_owners_and_epoch_checks() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;

    // Check the installed control-plane table inventory and owner for each table.
    let cp_tables: Vec<(String, String)> = sqlx::query_as(
        "SELECT t.table_name::text, pt.tableowner::text
         FROM information_schema.tables t
         JOIN pg_tables pt ON pt.schemaname = t.table_schema AND pt.tablename = t.table_name
         WHERE t.table_schema = 'aifina_cp' AND t.table_type = 'BASE TABLE'
         ORDER BY t.table_name",
    )
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?;

    let expected_names: BTreeSet<&str> = [
        "auth_jti_seen",
        "auth_policy_epochs",
        "bff_session",
        "org_placement",
        "cp_account_ai_credit_budget",
        "cp_account_ai_credit_reservation",
        "cp_account_entitlement",
        "cp_entitlement_instance_seq",
        "cp_entitlement_outbox",
        "cp_handover_tariffler_snapshot",
        "cp_org_eio_verification",
        "cp_partner_delegation",
        "cp_partner_handover",
        "cp_partner_handover_outbox",
        "cp_partner_staff_revocation_log",
        "cp_mode_migration_job",
        "cp_partner_client_grant",
        "cp_partner_client_radar",
        "cp_partner_firm",
        "cp_partner_pool_assignment",
        "cp_partner_staff",
        "cp_pod_catalog",
        "cp_runtime_authority_ledger",
        "cp_tenant_account",
        "cp_tenant_placement",
    ]
    .into_iter()
    .collect();
    assert_eq!(cp_tables.len(), expected_names.len());
    for (tbl, owner) in &cp_tables {
        assert!(
            expected_names.contains(tbl.as_str()),
            "unexpected table {tbl}"
        );
        assert_eq!(owner, "aifina_cp_owner", "table {tbl} owner mismatch");
    }

    // Verify cp_org_placement & cp_entitlement_cache are views, and receipts/outbox are NOT in aifina_cp
    let cp_views: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'aifina_cp' AND table_type = 'VIEW'
         ORDER BY table_name",
    )
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(cp_views, vec!["cp_entitlement_cache", "cp_org_placement"]);

    // Verify cmd_receipt & sys_outbox exist in data-plane `public`
    let dp_tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = 'public' AND table_name IN ('cmd_receipt', 'sys_outbox')
         ORDER BY table_name",
    )
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(dp_tables, vec!["cmd_receipt", "sys_outbox"]);

    // 2. Connect as actual `aifina_cp_runtime` role and test effective privileges + constraints
    let cp_rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_runtime_dev"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ten_id = TenantId::from_parts(1_775_100_001_000, 0, 1).to_string();
    let org_id = OrgId::from_parts(1_775_100_001_000, 0, 1).to_string();
    let pod_id = "aifina_pod_cp_test_01";
    let pod2_id = "aifina_pod_cp_test_02";
    let firm_id = PrefixedUlid::from_parts("prt", 1_775_100_001_000, 0, 1)
        .map_err(|e| e.to_string())?
        .to_string();
    let grant1_id = PrefixedUlid::from_parts("grn", 1_775_100_001_000, 0, 1)
        .map_err(|e| e.to_string())?
        .to_string();
    let grant2_id = PrefixedUlid::from_parts("grn", 1_775_100_001_000, 0, 2)
        .map_err(|e| e.to_string())?
        .to_string();
    let mig_bad_id = PrefixedUlid::from_parts("mig", 1_775_100_001_000, 0, 1)
        .map_err(|e| e.to_string())?
        .to_string();

    TenantPodRepo::upsert_tenant_account(
        &cp_rt_pool,
        &TenantAccountRecord {
            id: ten_id.clone(),
            owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
            external_flex_account_uuid: None,
            display_name: "CP Test Account".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    for pid in [pod_id, pod2_id] {
        TenantPodRepo::upsert_pod(
            &cp_rt_pool,
            &PodCatalogEntry {
                pod_id: pid.to_owned(),
                tier_kind: PodTierKind::SharedPod,
                region_code: "ru-msk".to_owned(),
                odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
                odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
                direct_pg_migrator_dsn_ref: "vault://direct".to_owned(),
                capacity_max_orgs: 4_000,
                active_orgs_count: 0,
                approx_journal_lines: 0,
                status: PodStatus::OnlineAccepting,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement
             (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, $3, 12, 1, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(&org_id)
    .bind(&ten_id)
    .bind(pod_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    // Blocker 2: Direct UPDATE on placement_epoch, pod_id, db_name, AND freeze_state MUST BE DENIED under aifina_cp_runtime!
    for bad_sql in [
        "UPDATE aifina_cp.cp_tenant_placement SET placement_epoch = 99 WHERE org_id = $1",
        "UPDATE aifina_cp.cp_tenant_placement SET pod_id = 'aifina_pod_cp_test_02' WHERE org_id = $1",
        "UPDATE aifina_cp.cp_tenant_placement SET db_name = 'aifina_pod_cp_test_02' WHERE org_id = $1",
        "UPDATE aifina_cp.cp_tenant_placement SET freeze_state = 'MIGRATING_FENCED' WHERE org_id = $1",
    ] {
        let res = sqlx::query(bad_sql)
            .bind(&org_id)
            .execute(&cp_rt_pool)
            .await;
        assert!(
            res.is_err(),
            "aifina_cp_runtime MUST NOT be able to execute `{bad_sql}` directly without CAS"
        );
    }

    // Blocker 2 (defense-in-depth trigger): Even as owner/superuser, changing pod_id/db_name/freeze_state
    // without incrementing placement_epoch MUST fail with 55000 ERR_CP_PLACEMENT_CAS_REQUIRED!
    let owner_bypass = sqlx::query(
        "UPDATE aifina_cp.cp_tenant_placement SET pod_id = $2, db_name = $2 WHERE org_id = $1",
    )
    .bind(&org_id)
    .bind(pod2_id)
    .execute(&su)
    .await;
    assert!(
        owner_bypass.is_err(),
        "changing pod_id/db_name without bumping placement_epoch must be blocked by trigger"
    );

    // Direct UPDATE on permitted non-routing telemetry column approx_fin_lines MUST SUCCEED
    sqlx::query(
        "UPDATE aifina_cp.cp_tenant_placement SET approx_fin_lines = 42, updated_at = now() WHERE org_id = $1",
    )
    .bind(&org_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    // Hardened CAS function cp_cas_placement advances epoch 1 -> 2, and rejects stale expected epoch 1
    let new_epoch =
        TenantPodRepo::cas_placement_epoch(&cp_rt_pool, &org_id, 1, pod2_id, pod2_id, "ACTIVE")
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(new_epoch, 2);
    assert!(
        TenantPodRepo::cas_placement_epoch(&cp_rt_pool, &org_id, 1, pod_id, pod_id, "ACTIVE")
            .await
            .is_err(),
        "stale expected_epoch=1 CAS must fail"
    );

    // Partner firm staff_epoch direct UPDATE denied; cp_bump_partner_staff_epoch succeeds
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_firm
             (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status)
         VALUES ($1, 'usr_01J00000000000000000000001', 'slug-cp-test', 'Firm', 5, 1, 'ACTIVE')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(&firm_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    assert!(
        sqlx::query("UPDATE aifina_cp.cp_partner_firm SET staff_epoch = 50 WHERE id = $1")
            .bind(&firm_id)
            .execute(&cp_rt_pool)
            .await
            .is_err(),
        "direct UPDATE of cp_partner_firm.staff_epoch must be denied"
    );
    let next_staff = TenantPodRepo::bump_partner_staff_epoch(&cp_rt_pool, &firm_id, 1)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(next_staff, 2);

    // cp_runtime_authority_ledger & cp_account_entitlement have zero direct UPDATE/DELETE
    sqlx::query(
        "INSERT INTO aifina_cp.cp_runtime_authority_ledger
             (org_id, pod_id, placement_epoch, active_writer_lineage_id, expected_writer_epoch, high_water_hlc)
         VALUES ($1, $2, 2, 'lin_1', 1, 'hlc_1')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(&org_id)
    .bind(pod2_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    assert!(
        sqlx::query(
            "UPDATE aifina_cp.cp_runtime_authority_ledger SET expected_writer_epoch = 99 WHERE org_id = $1",
        )
        .bind(&org_id)
        .execute(&cp_rt_pool)
        .await
        .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM aifina_cp.cp_runtime_authority_ledger WHERE org_id = $1")
            .bind(&org_id)
            .execute(&cp_rt_pool)
            .await
            .is_err()
    );

    // CHECK (target_epoch = source_epoch + 1) on cp_mode_migration_job
    let bad_mig = sqlx::query(
        "INSERT INTO aifina_cp.cp_mode_migration_job
             (id, org_id, migration_kind, source_pod_id, target_pod_id, source_epoch, target_epoch, state)
         VALUES ($1, $2, 'SHARED_TO_DEDICATED', $3, $4, 2, 4, 'SEEDING')",
    )
    .bind(&mig_bad_id)
    .bind(&org_id)
    .bind(pod_id)
    .bind(pod2_id)
    .execute(&cp_rt_pool)
    .await;
    assert!(
        bad_mig.is_err(),
        "CHECK (target_epoch = source_epoch + 1) must reject 2 -> 4"
    );

    // UNIQUE single ACTIVE partner grant per org_id
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_grant
             (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, status)
         VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 'ACTIVE')",
    )
    .bind(&grant1_id)
    .bind(&firm_id)
    .bind(&ten_id)
    .bind(&org_id)
    .execute(&cp_rt_pool)
    .await
    .map_err(|e| e.to_string())?;

    let second_active = sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_grant
             (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, status)
         VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', 'ACTIVE')",
    )
    .bind(&grant2_id)
    .bind(&firm_id)
    .bind(&ten_id)
    .bind(&org_id)
    .execute(&cp_rt_pool)
    .await;
    assert!(
        second_active.is_err(),
        "duplicate ACTIVE grant for same org_id must fail"
    );

    Ok(())
}
