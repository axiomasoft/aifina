use super::*;

pub(super) async fn verify(db: &Database, tenants: &Tenants, grant: String) -> Result<(), String> {
    // --- 3. Live HTTP Noisy Neighbor Shield: 20 slow Org A vs fast Org B on Shared Pod ---
    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: db.pg.primary_dsn("aifina_cp_runtime", "aifina_cprt_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: db.pg.odyssey_rw_dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 32,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: db.pg.odyssey_ro_dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 16,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let nn_router = Arc::new(PlacementRouter::with_control_plane(cp_pool));
    nn_router.register_pod_pools(POD_ID, rw_pool.clone(), ro_pool.clone());
    for org in [&tenants.a.org, &tenants.b.org] {
        nn_router.seed_l1_route(PodRoute {
            org_id: org.to_string(),
            pod_id: POD_ID.to_owned(),
            tier_kind: PodTierKind::SharedPod,
            db_name: db.pg.db_name.clone(),
            placement_epoch: 1,
            freeze_state: PlacementFreezeState::Active,
            rw_pool: rw_pool.clone(),
            ro_pool: ro_pool.clone(),
        });
    }

    let nn_bucket = Arc::new(PerOrgTokenBucket::new());
    let pg_bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&nn_router),
        Arc::clone(&nn_bucket),
    ));
    let nn_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&nn_router)));

    let nn_state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        nn_router,
        nn_bucket,
        pg_bus,
        nn_query,
        CancellationToken::new(),
    ));
    // Major 5: Hold 2_000 ms INSIDE the open PostgreSQL TX2 (`SELECT pg_sleep(2.0)`) for Org A
    // so Org B's latency is measured with 4 REAL open PG transactions saturating Org A's slots!
    nn_state.set_org_pg_tx_slow_hold(Some((tenants.a.org.to_string(), 2_000)));
    for (tok, ten, org, act, ses) in [
        (
            "tok_nn_a",
            &tenants.a.tenant,
            &tenants.a.org,
            &tenants.a.actor,
            &tenants.a.session,
        ),
        (
            "tok_nn_b",
            &tenants.b.tenant,
            &tenants.b.org,
            &tenants.b.actor,
            &tenants.b.session,
        ),
    ] {
        nn_state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_nn_{tok}"),
                    org_id: org.clone(),
                    user_id: act.to_string(),
                    role_id: "builtin.chief_accountant".to_owned(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "placement_e2e".to_owned(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
        crate::jwt_harness::on(&nn_state).reg(
            tok,
            BearerSession {
                tenant_id: ten.clone(),
                org_id: org.clone(),
                actor_id: act.clone(),
                actor_kind: ActorKind::Human,
                session_id: ses.clone(),
                active_role_id: "chief_accountant".to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: String::new(),
                read_sensitive: false,
            },
        );
    }

    let nn_app = crate::jwt_harness::router(Arc::clone(&nn_state));
    let nn_listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let nn_addr = nn_listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(nn_listener, nn_app).await;
    });

    // Warm Org B pool & route once so Org B latency measurement reflects query/admission latency
    let (warm_st, _, _) = send_http(
        nn_addr,
        Method::GET,
        "/api/v1/org/current",
        vec![("Authorization", "Bearer tok_nn_b")],
        None,
    )
    .await?;
    assert_eq!(warm_st, StatusCode::OK);

    // Fire 20 concurrent slow Org A requests
    let mut handles = Vec::with_capacity(20);
    let seq = Arc::new(AtomicU64::new(0));
    for _ in 0..20usize {
        let idx = seq.fetch_add(1, Ordering::SeqCst);
        let slow_article = article_body(200 + idx, &format!("Slow {idx}"))?;
        let grant = grant.clone();
        handles.push(tokio::spawn(async move {
            let t0 = Instant::now();
            let idem = format!("idem-e2e-noisy-neighbor-a-{idx:02}");
            let res = send_http(
                nn_addr,
                Method::POST,
                "/api/v1/metadata/commands/org.article.create",
                vec![
                    ("Authorization", "Bearer tok_nn_a"),
                    ("X-Seat-Grant", &grant),
                    ("Content-Type", "application/json"),
                    ("Idempotency-Key", &idem),
                ],
                Some(slow_article),
            )
            .await;
            (res, t0.elapsed())
        }));
    }

    // Wait until PostgreSQL `pg_stat_activity` CONFIRMS 4 REAL open PG transactions for Org A
    // executing `pg_sleep` inside TX2 before benchmarking Org B!
    let wait_pg_active_deadline = Instant::now() + Duration::from_secs(3);
    let mut live_pg_sleep_tx = 0i64;
    while Instant::now() < wait_pg_active_deadline {
        live_pg_sleep_tx = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE usename = 'aifina_runtime' AND state = 'active' AND query LIKE '%pg_sleep%'",
        )
        .fetch_one(&db.primary)
        .await
        .map_err(|e| e.to_string())?;
        if live_pg_sleep_tx == 4 && nn_state.active_slow_org_pg_tx() == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        live_pg_sleep_tx, 4,
        "pg_stat_activity must show exactly 4 real active slow PG transactions for Org A"
    );
    assert_eq!(
        nn_state.active_slow_org_pg_tx(),
        HARD_MAX_CONCURRENT_OLTP_PER_ORG,
        "Org A must saturate at exactly 4 active PG transactions"
    );

    let org_b_t0 = Instant::now();
    let (org_b_st, _, org_b_body) = send_http(
        nn_addr,
        Method::GET,
        "/api/v1/org/current",
        vec![("Authorization", "Bearer tok_nn_b")],
        None,
    )
    .await?;
    let org_b_elapsed = org_b_t0.elapsed();
    assert_eq!(
        org_b_st,
        StatusCode::OK,
        "Org B failed during Org A storm: {}",
        String::from_utf8_lossy(&org_b_body)
    );
    assert!(
        org_b_elapsed < Duration::from_millis(30),
        "Org B on same SHARED_POD must return 200 in < 30ms with 4 real Org A PG txs open (actual={org_b_elapsed:?})"
    );

    // Collect all 20 Org A outcomes
    let mut created_cnt = 0usize;
    let mut rate_limited_cnt = 0usize;
    for h in handles {
        let (res, elapsed) = h.await.map_err(|e| e.to_string())?;
        let (st, hdrs, body) = res?;
        if st == StatusCode::CREATED {
            created_cnt += 1;
        } else if st == StatusCode::TOO_MANY_REQUESTS {
            rate_limited_cnt += 1;
            assert!(
                elapsed <= Duration::from_millis(1_500),
                "excess wait MUST fail strictly within <= 1500ms budget (actual={elapsed:?})"
            );
            assert_eq!(header_val(&hdrs, "retry-after"), Some("1"));
            let prob: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
            assert_eq!(prob["code"], json!("axioma.infra.rate_limited"));
            assert_eq!(prob["status"], json!(429));
            let recanon = aifina_core::canonicalize_jcs_bytes(&prob).map_err(|e| e.to_string())?;
            assert_eq!(
                body, recanon,
                "429 response body must be canonical RFC 8785 JCS"
            );
        } else {
            return Err(format!(
                "unexpected Org A status {st}: {}",
                String::from_utf8_lossy(&body)
            ));
        }
    }

    assert_eq!(
        nn_state.peak_slow_org_pg_tx(),
        HARD_MAX_CONCURRENT_OLTP_PER_ORG,
        "peak concurrent open PG transactions for Org A must be strictly 4"
    );
    assert_eq!(created_cnt, 4, "first 4 Org A requests must complete");
    assert_eq!(
        rate_limited_cnt, 16,
        "remaining 16 Org A requests must return 429 aifina.infra.rate_limited"
    );
    Ok(())
}
