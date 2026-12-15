use super::*;

#[tokio::test]
async fn concurrent_64_http_flows_with_rollbacks_timeouts_and_initplan() -> Result<(), String> {
    // 0. Pre-checkout validation & t07_safe_chunk_rows guardrails (no DB needed)
    assert!(t07_safe_chunk_rows(40) <= 500 && t07_safe_chunk_rows(40) * 40 <= 16_000);
    let invalid_prologue = TenantPrologueCtx {
        tenant_id: "bad_id".to_owned(),
        org_id: "org_01J00000000000000000000001".to_owned(),
        actor_id: "usr_01J00000000000000000000001".to_owned(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };
    assert!(matches!(
        invalid_prologue.validate(),
        Err(PgStoreError::InvalidPrologue(_))
    ));
    let invalid_persona = TenantPrologueCtx {
        tenant_id: "ten_01J00000000000000000000001".to_owned(),
        org_id: "org_01J00000000000000000000001".to_owned(),
        actor_id: "usr_01J00000000000000000000001".to_owned(),
        active_persona: "bad persona; DROP TABLE".to_owned(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        sandbox: false,
        placement_epoch: 1,
    };
    assert!(matches!(
        invalid_persona.validate(),
        Err(PgStoreError::InvalidPrologue(_))
    ));

    // 1. Boot live PG 19 + Control Plane + Data Plane + real Axum 0.8 server on 127.0.0.1:0
    let pg = isolation_database("http_isolation").await?;
    let su = bootstrap_db(&pg).await?;

    let ten_id = TenantId::parse("ten_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let org_alpha = OrgId::parse("org_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let org_beta = OrgId::parse("org_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let act_alpha = ActorId::parse("usr_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let act_beta = ActorId::parse("usr_01J00000000000000000000012").map_err(|e| e.to_string())?;
    let dir_1 = "dir_01J00000000000000000000011";
    let dir_2 = "dir_01J00000000000000000000012";
    let dir_beta = "dir_01J00000000000000000000013";

    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000643', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES \
         ($1, 1000, 'Org Alpha', 'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}'), \
         ($2, 1000, 'Org Beta',  'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}')",
    )
    .bind(org_alpha.as_str())
    .bind(org_beta.as_str())
    .bind(ten_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.ref_direction (id, org_id, created_at, name, name_sort_key, is_active, hierarchy_path) VALUES \
         ($1, $4, 1000, 'Dir 1', 'dir 1', TRUE, '/1'), \
         ($2, $4, 1000, 'Dir 2', 'dir 2', TRUE, '/2'), \
         ($3, $5, 1000, 'Dir Beta', 'dir beta', TRUE, '/1')",
    )
    .bind(dir_1)
    .bind(dir_2)
    .bind(dir_beta)
    .bind(org_alpha.as_str())
    .bind(org_beta.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "INSERT INTO public.ref_article \
         (id, org_id, created_at, name, name_sort_key, is_active, parent_path, is_sensitive, article_kind, nu_deductible_mode) VALUES \
         ('art_01J00000000000000000000011', $1, 1000, 'Alpha Plain', 'alpha plain', TRUE, '/', FALSE, 'PNL_EXP', 'DEDUCTIBLE_100'), \
         ('art_01J00000000000000000000012', $1, 1000, 'Alpha Secret', 'alpha secret', TRUE, '/', TRUE,  'PNL_EXP', 'DEDUCTIBLE_100'), \
         ('art_01J00000000000000000000013', $2, 1000, 'Beta Plain',  'beta plain',  TRUE, '/', FALSE, 'PNL_EXP', 'DEDUCTIBLE_100')",
    )
    .bind(org_alpha.as_str())
    .bind(org_beta.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // Sandbox receipt claims require the placement admission function as well
    // as licensing. Upgrade the seeded rows and initialize each writer epoch.
    aifina_store_pg::apply_data_plane_p23_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
    for org in [&org_alpha, &org_beta] {
        crate::support::metadata_database::seed_pg_org_and_accounts(
            &su,
            ten_id.as_str(),
            org.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }

    // Register CP placement rows (DEDICATED_DB so 64 concurrent HTTP flows exercise full PG pool concurrency without 4-slot shared cap 429)
    let rt_dsn = pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw");
    let cp_dsn = pg.dsn(pg.src_db, "aifina_cp_runtime", "aifina_cp_pw");
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::HttpOltp,
        max_connections: 32,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 32,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: cp_dsn,
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    // Activation verifies the account against the CP, independently of the L1 route.
    sqlx::query(
        "WITH account AS (
            INSERT INTO aifina_cp.cp_tenant_account(id, owner_identity_id, display_name, tier_plan)
            VALUES ($1, $2, 'Isolation', 'PRO')
        ), pod AS (
            INSERT INTO aifina_cp.cp_pod_catalog(pod_id, tier_kind, odyssey_rw_endpoint,
                odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status)
            VALUES ('pod_p22_live', 'DEDICATED_DB', '127.0.0.1:6432', '127.0.0.1:6433', $3, 100, 'ONLINE_ACCEPTING')
        )
        INSERT INTO aifina_cp.cp_tenant_placement(org_id, tenant_account_id, pod_id, db_name, quota_rank)
        VALUES ($4, $1, 'pod_p22_live', $3, 1), ($5, $1, 'pod_p22_live', $3, 2)",
    )
    .bind(ten_id.as_str())
    .bind(act_alpha.as_str())
    .bind(pg.src_db)
    .bind(org_alpha.as_str())
    .bind(org_beta.as_str())
    .execute(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;
    let router_pg = Arc::new(PlacementRouter::with_control_plane(cp_pool));
    router_pg.register_pod_pools("pod_p22_live", rt_pool.clone(), ro_pool);

    let admission = Arc::new(PerOrgTokenBucket::new());
    let cmd_bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router_pg),
        Arc::clone(&admission),
    ));
    let sem_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router_pg)));

    let shutdown = CancellationToken::new();
    let api_state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&router_pg),
        Arc::clone(&admission),
        cmd_bus,
        sem_query,
        shutdown.clone(),
    ));

    let now_s = jiff::Timestamp::now().as_second();
    for (org, uid, role_id, valid_to) in [
        (&org_alpha, &act_alpha, "builtin.accountant", None),
        (&org_alpha, &act_alpha, "builtin.chief_accountant", None),
        (
            &org_alpha,
            &act_alpha,
            "builtin.auditor",
            Some(now_s + 30 * 86_400),
        ),
        (&org_beta, &act_beta, "builtin.chief_accountant", None),
    ] {
        api_state
            .authz
            .grant_role(
                aifina_authz::UserRoleAssignment {
                    id: format!("asn_prls_{uid}_{role_id}"),
                    org_id: org.clone(),
                    user_id: uid.to_string(),
                    role_id: role_id.to_owned(),
                    valid_from_secs: now_s - 60,
                    valid_to_secs: valid_to,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "paired_rls_e2e".to_owned(),
                },
                aifina_authz::SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
    }

    crate::jwt_harness::on(&api_state).reg(
        "tok_alpha_dir1_plain",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: act_alpha.clone(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "primary_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: dir_1.to_owned(),
            read_sensitive: false,
        },
    );
    crate::jwt_harness::on(&api_state).reg(
        "tok_beta_full",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_beta.clone(),
            actor_id: act_beta.clone(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );

    let auditor_session_id = SessionId::generate();
    crate::jwt_harness::on(&api_state).reg(
        "tok_alpha_auditor",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: act_alpha.clone(),
            actor_kind: ActorKind::Human,
            session_id: auditor_session_id,
            active_role_id: "builtin.auditor".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    let sandbox_session_id = SessionId::generate();
    api_state.set_session_sandbox(&sandbox_session_id, true);
    crate::jwt_harness::on(&api_state).reg(
        "tok_alpha_sandbox",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: act_alpha.clone(),
            actor_kind: ActorKind::Human,
            session_id: sandbox_session_id,
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = crate::seated_http::router(Arc::clone(&api_state), router_pg);
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    super::http_sessions::verify_restricted_sessions(addr, &org_alpha, &su).await?;
    super::concurrent_requests::exercise_concurrent_requests(
        addr,
        &rt_pool,
        &ten_id,
        (&org_alpha, &act_alpha),
        (&org_beta, &act_beta),
        dir_1,
    )
    .await?;
    // 3. Direct pool checkout WITHOUT TenantTx MUST return 0 rows and axioma.current_org_id() IS NULL
    let bare_org: Option<String> = sqlx::query_scalar("SELECT axioma.current_org_id()")
        .fetch_one(&rt_pool)
        .await
        .map_err(|e| e.to_string())?;
    let bare_cnt: i64 = sqlx::query_scalar("SELECT count(*) FROM public.ref_article")
        .fetch_one(&rt_pool)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        bare_org, None,
        "bare pool connection must have NULL axioma.current_org_id()"
    );
    assert_eq!(
        bare_cnt, 0,
        "bare pool connection without TenantTx must see 0 rows"
    );

    // 4. UPDATE visible own row to foreign org_beta -> SQLSTATE 42501 (`PgStoreError::RlsViolation`)
    let mut tx_upd = TenantTx::begin(
        &rt_pool,
        TenantTxPrologue::write(TenantPrologueCtx {
            tenant_id: ten_id.to_string(),
            org_id: org_alpha.to_string(),
            actor_id: act_alpha.to_string(),
            active_persona: "builtin.owner".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        })
        .with_statement_timeout_ms(MAX_OLTP_STATEMENT_TIMEOUT_MS + 50_000),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        tx_upd.prologue().effective_statement_timeout_ms(),
        MAX_OLTP_STATEMENT_TIMEOUT_MS
    );
    let upd_err = sqlx::query(
        "UPDATE public.ref_article SET org_id = $1 WHERE id = 'art_01J00000000000000000000011'",
    )
    .bind(org_beta.as_str())
    .execute(tx_upd.conn())
    .await;
    assert!(
        matches!(upd_err, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("42501")),
        "cross-org UPDATE of own row must fail with SQLSTATE 42501, got {upd_err:?}"
    );
    let _ = tx_upd.rollback().await;

    // 5. Indexed EXPLAIN (FORMAT JSON) confirms InitPlan node on `(org_id, ...)`
    let mut tx_exp = TenantTx::begin(
        &rt_pool,
        TenantTxPrologue::read(TenantPrologueCtx {
            tenant_id: ten_id.to_string(),
            org_id: org_alpha.to_string(),
            actor_id: act_alpha.to_string(),
            active_persona: "builtin.owner".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(tx_exp.conn())
        .await
        .map_err(|e| e.to_string())?;
    let row = sqlx::query(
        "EXPLAIN (FORMAT JSON) SELECT id FROM public.ref_article \
         WHERE org_id = (SELECT axioma.current_org_id()) AND name_sort_key = 'alpha plain'",
    )
    .fetch_one(tx_exp.conn())
    .await
    .map_err(|e| e.to_string())?;
    let plan_txt = row
        .try_get_raw(0)
        .map_err(|e| e.to_string())?
        .as_str()
        .map_err(|e| e.to_string())?
        .to_owned();
    tx_exp.commit().await.map_err(|e| e.to_string())?;
    assert!(
        plan_txt.contains("InitPlan"),
        "EXPLAIN (FORMAT JSON) must contain InitPlan node: {plan_txt}"
    );

    server_handle.abort();
    su.close().await;
    Ok(())
}
