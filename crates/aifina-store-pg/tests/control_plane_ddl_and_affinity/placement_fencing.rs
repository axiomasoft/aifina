use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rls_isolation_fencing_and_reused_pool() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;

    let ctx_a = super::tenant_isolation::verify_reused_roles(pg, &su).await?;
    // 2. PlacementRouter L1 hint -> 55000 AXIOMA_PLACEMENT_FENCED -> rollback + invalidate + reload
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_cp_runtime", "aifina_cp_runtime_dev"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let dp_rw = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ten_f = TenantId::from_parts(1_775_100_003_000, 0, 1).to_string();
    let org_f = OrgId::from_parts(1_775_100_003_000, 0, 1);
    let pod_f = "aifina_pod_fence_01";

    TenantPodRepo::upsert_tenant_account(
        &cp_pool,
        &TenantAccountRecord {
            id: ten_f.clone(),
            owner_identity_id: "usr_01J00000000000000000000001".to_owned(),
            external_flex_account_uuid: None,
            display_name: "Fence Account".to_owned(),
            tier_plan: "STANDARD".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    TenantPodRepo::upsert_pod(
        &cp_pool,
        &PodCatalogEntry {
            pod_id: pod_f.to_owned(),
            tier_kind: PodTierKind::SharedPod,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            odyssey_ro_endpoint: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 4_000,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        },
    )
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement
             (org_id, tenant_account_id, pod_id, db_name, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, $3, 1, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_f.as_str())
    .bind(&ten_f)
    .bind(pod_f)
    .execute(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;

    // Bump CP to epoch 2 & local core_organization to epoch 2 (simulating completed cutover)
    let _ = TenantPodRepo::cas_placement_epoch(&cp_pool, org_f.as_str(), 1, pod_f, pod_f, "ACTIVE")
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
         VALUES ($1, 1000, 'Fenced Org', 'jur_01J00000000000000000000001', 'RUB', 2, 'ACTIVE')
         ON CONFLICT (id) DO UPDATE SET placement_epoch = 2, write_fence_state = 'ACTIVE'",
    )
    .bind(org_f.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let router = PlacementRouter::with_control_plane(cp_pool.clone());
    router.register_pod_pools(pod_f, dp_rw.clone(), dp_rw.clone());
    // Seed stale L1 hint with epoch = 1
    router.seed_l1_route(PodRoute {
        org_id: org_f.to_string(),
        pod_id: pod_f.to_owned(),
        tier_kind: PodTierKind::SharedPod,
        db_name: pod_f.to_owned(),
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: dp_rw.clone(),
        ro_pool: dp_rw.clone(),
    });

    let fence_ctx = TenantCtx {
        tenant_id: TenantId::parse(&ten_f).map_err(|e| e.to_string())?,
        org_id: org_f.clone(),
        actor_id: ActorId::from_parts(1_775_100_003_000, 0, 1),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1_775_100_003_000, 0, 1),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let bucket = PerOrgTokenBucket::new();

    // First attempt sees stale epoch 1 -> 55000 AXIOMA_PLACEMENT_FENCED -> reloads epoch 2 -> succeeds!
    let (wrote, lsn) = router
        .execute_fenced_write(&fence_ctx, &bucket, "", false, |tx| {
            let oid = org_f.to_string();
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('fence_ok', $1, 'epoch2')",
                )
                .bind(&oid)
                .execute(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(true)
            })
        })
        .await
        .map_err(|e| e.to_string())?;
    assert!(wrote);
    assert!(!lsn.is_empty(), "post-commit WAL LSN must be captured");

    // Major 5: Dedicated -> Shared retry MUST acquire a PerOrgTokenBucket permit!
    // Seed stale L1 route as DedicatedDb (epoch 1) while CP holds SharedPod (epoch 2).
    router.seed_l1_route(PodRoute {
        org_id: org_f.to_string(),
        pod_id: "aifina_acc_stale_ded".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        db_name: "aifina_acc_stale_ded".to_owned(),
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: dp_rw.clone(),
        ro_pool: dp_rw.clone(),
    });
    // Saturate all 4 Shared-Pod permits for org_f
    let mut held_permits = Vec::new();
    for _ in 0..4 {
        held_permits.push(
            bucket
                .acquire_shared_pod_slot(org_f.as_str(), 100)
                .await
                .map_err(|e| e.to_string())?,
        );
    }
    let retry_rate_limited = router
        .execute_fenced_write_with_admission(&fence_ctx, &bucket, false, "", false, |tx| {
            let oid = org_f.to_string();
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('retry_should_not_write', $1, 'bad')",
                )
                .bind(&oid)
                .execute(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(())
            })
        })
        .await;
    drop(held_permits);
    assert!(
        matches!(retry_rate_limited, Err(PgStoreError::OrgRateLimited)),
        "Dedicated->Shared retry MUST acquire PerOrgTokenBucket permit and rate-limit when saturated, got: {retry_rate_limited:?}"
    );

    // Major 4: Post-commit LSN capture error MUST NOT be swallowed and MUST invalidate watermark to ForcePrimary!
    {
        let _fn_write_guard = wal_lsn_fn_lock().write().await;
        sqlx::query(
            "REVOKE EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() FROM PUBLIC, aifina_runtime, axioma_app",
        )
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
        let lsn_err_res = router
            .execute_fenced_write(&fence_ctx, &bucket, "", false, |tx| {
                let oid = org_f.to_string();
                Box::pin(async move {
                    sqlx::query(
                        "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('lsn_err_write', $1, 'ok')
                         ON CONFLICT (id) DO NOTHING",
                    )
                    .bind(&oid)
                    .execute(tx.conn())
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                    Ok(())
                })
            })
            .await;
        sqlx::query(
            "GRANT EXECUTE ON FUNCTION axioma.wal_insert_end_lsn() TO axioma_app, aifina_runtime, aifina_worker",
        )
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
        assert!(
            lsn_err_res.is_err(),
            "post-commit WAL LSN capture error must propagate, not be swallowed"
        );
    }
    assert_eq!(
        router.latest_post_commit_lsn(org_f.as_str()),
        None,
        "cached watermark must be invalidated after LSN capture failure"
    );
    let (_cnt, target) = router
        .execute_consistent_read(&fence_ctx, "", false, Some(&lsn), 500, |tx| {
            Box::pin(async move {
                let c: i64 = sqlx::query_scalar("SELECT count(*) FROM public.dp_rls_probe")
                    .fetch_one(tx.conn())
                    .await
                    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(c)
            })
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        target,
        ReadRouteTarget::PrimaryFallback,
        "reads after LSN capture failure must force PrimaryFallback"
    );

    // Blocker 3: Concurrent local fence freeze MUST block until in-flight writer commits,
    // and any subsequent writer MUST fail with 55000 AXIOMA_PLACEMENT_FENCED (0 writes after fence closes!).
    let p_fence = TenantPrologueCtx::from_verified_tenant_ctx(&fence_ctx, 2, false)
        .map_err(|e| e.to_string())?;
    let mut active_writer_tx = aifina_store_pg::begin_write_tx(&dp_rw, &p_fence)
        .await
        .map_err(|e| e.to_string())?;

    let su_for_freeze = su.clone();
    let org_f_for_freeze = org_f.to_string();
    let freeze_committed_at = Arc::new(tokio::sync::Notify::new());
    let freeze_done_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let freeze_done_c = Arc::clone(&freeze_done_flag);
    let freeze_notify_c = Arc::clone(&freeze_committed_at);
    let freeze_handle = tokio::spawn(async move {
        sqlx::query(
            "UPDATE public.core_organization
             SET write_fence_state = 'DRAINING_FREEZE', placement_epoch = 3
             WHERE id = $1",
        )
        .bind(&org_f_for_freeze)
        .execute(&su_for_freeze)
        .await
        .map_err(|e| e.to_string())?;
        freeze_done_c.store(true, std::sync::atomic::Ordering::SeqCst);
        freeze_notify_c.notify_one();
        Ok::<(), String>(())
    });

    // Give the freeze UPDATE time to hit PG: it MUST still be blocked by active_writer_tx's FOR SHARE + shared lock!
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert!(
        !freeze_done_flag.load(std::sync::atomic::Ordering::SeqCst),
        "concurrent fence freeze MUST NOT commit while an admitted writer transaction is open"
    );

    // Writer completes its outbox write and commits BEFORE freeze can finish
    sqlx::query(
        "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('before_freeze_ok', $1, 'ok')",
    )
    .bind(org_f.as_str())
    .execute(active_writer_tx.conn())
    .await
    .map_err(|e| e.to_string())?;
    active_writer_tx.commit().await.map_err(|e| e.to_string())?;

    // Now the freeze transaction unblocks and commits!
    freeze_handle.await.map_err(|e| e.to_string())??;
    assert!(freeze_done_flag.load(std::sync::atomic::Ordering::SeqCst));

    // Any writer attempted AFTER the local fence closed MUST fail with 55000 AXIOMA_PLACEMENT_FENCED!
    let post_freeze_writer = aifina_store_pg::begin_write_tx(&dp_rw, &p_fence).await;
    assert!(
        matches!(post_freeze_writer, Err(PgStoreError::PlacementFenced(_))),
        "writer after local fence freeze must fail with PlacementFenced"
    );

    // Now freeze org_f in CP via CAS (MIGRATING_FENCED) and verify ZERO writes occur
    let next_ep = TenantPodRepo::cas_placement_epoch(
        &cp_pool,
        org_f.as_str(),
        2,
        pod_f,
        pod_f,
        "MIGRATING_FENCED",
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(next_ep, 3);
    router.invalidate(org_f.as_str());

    let fenced_res = router
        .execute_fenced_write(&fence_ctx, &bucket, "", false, |tx| {
            let oid = org_f.to_string();
            Box::pin(async move {
                sqlx::query(
                    "INSERT INTO public.dp_rls_probe (id, org_id, note) VALUES ('fence_blocked', $1, 'bad')",
                )
                .bind(&oid)
                .execute(tx.conn())
                .await
                .map_err(|e| PgStoreError::Backend(e.to_string()))?;
                Ok(())
            })
        })
        .await;
    assert!(matches!(fenced_res, Err(PgStoreError::PlacementFenced(_))));

    let blocked_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.dp_rls_probe WHERE id = 'fence_blocked'")
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(blocked_count, 0, "fenced route must produce zero writes");

    // Major 1: Restricted persona scope propagation (direction_id + is_sensitive)
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.dp_scoped_probe (
             id TEXT COLLATE \"C\" PRIMARY KEY,
             org_id TEXT COLLATE \"C\" NOT NULL,
             direction_id TEXT COLLATE \"C\",
             is_sensitive BOOLEAN NOT NULL DEFAULT FALSE
         );
         CALL axioma.install_paired_force_rls('public', 'dp_scoped_probe', 'org_id', 'direction_id', 'is_sensitive', FALSE, FALSE, FALSE);",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let dir_allowed =
        PrefixedUlid::from_parts("dir", 1_775_100_004_000, 0, 1).map_err(|e| e.to_string())?;
    let dir_hidden =
        PrefixedUlid::from_parts("dir", 1_775_100_004_000, 0, 2).map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.dp_scoped_probe (id, org_id, direction_id, is_sensitive) VALUES
            ('row_ok', $1, $2, FALSE),
            ('row_other_dir', $1, $3, FALSE),
            ('row_sensitive', $1, $2, TRUE)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(ctx_a.org_id.as_str())
    .bind(dir_allowed.as_str())
    .bind(dir_hidden.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let mut restricted_ctx = ctx_a.clone();
    restricted_ctx.visible_direction_ids = dir_allowed.to_string();
    restricted_ctx.read_sensitive = false;
    let restricted_prologue =
        TenantPrologueCtx::from_verified_tenant_ctx(&restricted_ctx, 1, false)
            .map_err(|e| e.to_string())?;
    let mut rtx = aifina_store_pg::begin_read_tx(&dp_rw, &restricted_prologue)
        .await
        .map_err(|e| e.to_string())?;
    let visible_ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM public.dp_scoped_probe ORDER BY id")
            .fetch_all(rtx.conn())
            .await
            .map_err(|e| e.to_string())?;
    let live_can_sens: bool = sqlx::query_scalar("SELECT axioma.can_read_sensitive()")
        .fetch_one(rtx.conn())
        .await
        .map_err(|e| e.to_string())?;
    let live_scope_all: bool = sqlx::query_scalar("SELECT axioma.scope_all_directions()")
        .fetch_one(rtx.conn())
        .await
        .map_err(|e| e.to_string())?;
    rtx.commit().await.map_err(|e| e.to_string())?;
    assert!(
        !live_can_sens,
        "restricted persona must have read_sensitive=false in SQL"
    );
    assert!(
        !live_scope_all,
        "restricted persona must NOT have visible_direction_ids='*' in SQL"
    );
    assert_eq!(
        visible_ids,
        vec!["row_ok"],
        "restricted persona must see ONLY its permitted non-sensitive direction row"
    );

    Ok(())
}
