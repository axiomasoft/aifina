use super::*;

pub(super) async fn prepare(tenants: &Tenants) -> Result<Database, String> {
    let pg = replication_docker::start_primary_and_standby()?;
    let su_primary = connect_su(&pg.primary_dsn("postgres", &pg.super_pw)).await?;
    let su_standby = connect_su(&pg.standby_dsn("postgres", &pg.super_pw)).await?;

    let in_recovery: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
        .fetch_one(&su_standby)
        .await
        .map_err(|e| e.to_string())?;
    assert!(in_recovery, "standby container must be in recovery mode");

    // Major 2: Verify LIVE Odyssey SCRAM-SHA-256 authentication & RW/RO backend routing!
    let bad_odyssey_auth = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.odyssey_rw_dsn("aifina_runtime", "wrong_scram_password"),
        profile: PoolProfile::HttpOltp,
        max_connections: 1,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await;
    assert!(
        bad_odyssey_auth.is_err(),
        "Odyssey SCRAM-SHA-256 must reject invalid password"
    );
    {
        let ody_rw_probe = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: pg.odyssey_rw_dsn("aifina_runtime", "aifina_rt_pw"),
            profile: PoolProfile::HttpOltp,
            max_connections: 2,
            acquire_timeout_ms: 3_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| format!("Odyssey RW connect failed: {e}"))?;
        let rw_in_rec: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
            .fetch_one(&ody_rw_probe)
            .await
            .map_err(|e| e.to_string())?;
        assert!(!rw_in_rec, "Odyssey aifina_pod_0001 must route to primary");

        let ody_ro_probe = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: pg.odyssey_ro_dsn("aifina_runtime", "aifina_rt_pw"),
            profile: PoolProfile::ReadOnlyStandby,
            max_connections: 2,
            acquire_timeout_ms: 3_000,
            enable_migrations: false,
        })
        .await
        .map_err(|e| format!("Odyssey RO connect failed: {e}"))?;
        let ro_in_rec: bool = sqlx::query_scalar("SELECT pg_is_in_recovery()")
            .fetch_one(&ody_ro_probe)
            .await
            .map_err(|e| e.to_string())?;
        assert!(
            ro_in_rec,
            "Odyssey aifina_pod_0001_ro must route via storage_db to hot standby"
        );
    }

    // Apply CP DDL + Data Plane RLS + core_organization + cmd_receipt/sys_outbox on primary
    apply_control_plane_migrations(&su_primary)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("ALTER ROLE cp_entitlement_applier WITH PASSWORD 'aifina_ap_pw'")
        .execute(&su_primary)
        .await
        .map_err(|e| e.to_string())?;
    for (name, ddl) in [
        ("tenant prologue", PG19_8GUC_AND_PAIRED_RLS_DDL_SQL),
        ("SDK baseline", PG19_SDK_BASELINE_TABLES_RLS_SQL),
        (
            "SDK domain",
            aifina_store_pg::sdk_adapters::SDK_PG19_SCHEMA_SQL,
        ),
        ("idempotency", DATA_PLANE_IDEMPOTENCY_DDL_SQL),
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&su_primary)
            .await
            .map_err(|e| format!("{name}: {e}"))?;
    }
    apply_data_plane_p23_migrations(&su_primary)
        .await
        .map_err(|e| format!("apply_data_plane_p23_migrations failed: {e}"))?;
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA public TO aifina_runtime; \
         GRANT SELECT ON TABLE public.ref_currency TO aifina_runtime; \
         GRANT SELECT, INSERT, UPDATE ON TABLE public.core_organization TO aifina_runtime; \
         GRANT SELECT, INSERT, UPDATE ON TABLE public.cmd_receipt, public.sys_outbox TO aifina_runtime; \
         GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE public.custody_blob TO aifina_runtime; \
         GRANT USAGE ON SCHEMA ext TO aifina_runtime; \
         GRANT USAGE ON SCHEMA axioma TO aifina_runtime; \
         GRANT EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() TO aifina_runtime; \
         INSERT INTO public.ref_currency (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1775000000) \
         ON CONFLICT (code) DO NOTHING;",
    )
    .execute(&su_primary)
    .await
    .map_err(|e| format!("runtime data-plane grants failed: {e}"))?;

    let pod = PodCatalogEntry {
        pod_id: POD_ID.to_owned(),
        tier_kind: PodTierKind::SharedPod,
        region_code: "ru-msk-1".to_owned(),
        // Major 2: Route ALL data-plane RW & RO endpoints through LIVE Odyssey :6432!
        odyssey_rw_endpoint: pg.odyssey_rw_dsn("aifina_runtime", "aifina_rt_pw"),
        odyssey_ro_endpoint: pg.odyssey_ro_dsn("aifina_runtime", "aifina_rt_pw"),
        direct_pg_migrator_dsn_ref: "sec://pod_shared_01/migrator".to_owned(),
        capacity_max_orgs: 150,
        active_orgs_count: 3,
        approx_journal_lines: 0,
        status: PodStatus::OnlineAccepting,
    };
    TenantPodRepo::upsert_pod(&su_primary, &pod)
        .await
        .map_err(|e| e.to_string())?;

    for (ten, org, seq) in [
        (&tenants.a.tenant, &tenants.a.org, 1),
        (&tenants.b.tenant, &tenants.b.org, 2),
        (&tenants.c.tenant, &tenants.c.org, 3),
    ] {
        let acct = TenantAccountRecord {
            id: ten.to_string(),
            owner_identity_id: format!("usr_01J0000000000000000000000{seq}"),
            external_flex_account_uuid: None,
            display_name: format!("Tenant {seq}"),
            tier_plan: "START".to_owned(),
            holding_affinity_hex: None,
        };
        TenantPodRepo::upsert_tenant_account(&su_primary, &acct)
            .await
            .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_tenant_placement
                 (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
             VALUES ($1, $2, $3, $4, 1, 100, 1, 'ACTIVE')
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org.as_str())
        .bind(ten.as_str())
        .bind(POD_ID)
        .bind(&pg.db_name)
        .execute(&su_primary)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO aifina_cp.cp_runtime_authority_ledger
                 (org_id, pod_id, placement_epoch, origin_lineage_id, active_writer_lineage_id, expected_writer_epoch, high_water_hlc)
             VALUES ($1, $2, 1, $3, $3, 1, 'hlc_init')
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org.as_str())
        .bind(POD_ID)
        .bind(format!("lin_{seq}"))
        .execute(&su_primary)
        .await
        .map_err(|e| e.to_string())?;

        let mut seed_tx = su_primary.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *seed_tx)
            .await
            .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency, tenant_account_id)
             VALUES ($1, 1775000000, $2, 'RU', 'RUB', $3)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(org.as_str())
        .bind(format!("Org {seq} LLC"))
        .bind(ten.as_str())
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.sys_org_local_epoch
                 (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at)
             VALUES ($1, 1, FALSE, FALSE, TRUE, 1775000000)
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org.as_str())
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.sys_runtime_lineage
                 (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
             VALUES ($1, $2, $2, 1, 0, 'hlc_init', FALSE, 'CLEAN', 1775000000)
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org.as_str())
        .bind(format!("lin_{seq}"))
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq)
             VALUES ($1, 0)
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org.as_str())
        .execute(&mut *seed_tx)
        .await
        .map_err(|e| e.to_string())?;

        seed_tx.commit().await.map_err(|e| e.to_string())?;
    }

    // Wait briefly for standby to catch up initial schema & rows via WAL
    let sync_lsn: String = sqlx::query_scalar("SELECT pg_current_wal_lsn()::text")
        .fetch_one(&su_primary)
        .await
        .map_err(|e| e.to_string())?;
    let wait_init = format!(
        "WAIT FOR LSN '{sync_lsn}' WITH (MODE 'standby_replay', TIMEOUT '5000ms', NO_THROW);"
    );
    let init_wait_res: String = sqlx::query_scalar(AssertSqlSafe(wait_init))
        .fetch_one(&su_standby)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        init_wait_res, "success",
        "standby must replay initial bootstrap DDL cleanly"
    );

    Ok(Database {
        pg,
        primary: su_primary,
        standby: su_standby,
    })
}
