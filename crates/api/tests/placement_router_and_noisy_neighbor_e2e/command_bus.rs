use super::*;

pub(super) async fn verify(
    db: &Database,
    server: &Server,
    tenants: &Tenants,
    grant: &str,
) -> Result<(), String> {
    struct RejectingCommandBus {
        calls: Arc<AtomicU64>,
    }
    impl CommandBus for RejectingCommandBus {
        fn dispatch<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            _cmd: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            let calls = Arc::clone(&self.calls);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "domain CommandBus rejected command",
                )
                .with_status(422))
            })
        }
    }

    struct CountingPgBusWrapper {
        calls: Arc<AtomicU64>,
        inner: PgCommandBus,
    }
    impl CommandBus for CountingPgBusWrapper {
        fn dispatch<'a>(
            &'a self,
            ctx: &'a TenantCtx,
            cmd: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.inner.dispatch(ctx, cmd)
        }
    }

    let bus_cp = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: db.pg.primary_dsn("aifina_cp_runtime", "aifina_cprt_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let bus_router = Arc::new(PlacementRouter::with_control_plane(bus_cp));
    bus_router.register_pod_pools(POD_ID, server.rw_pool.clone(), server.ro_pool.clone());
    let bus_bucket = Arc::new(PerOrgTokenBucket::new());
    let bus_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&bus_router)));

    // Case 1: Rejecting CommandBus MUST reject PG HTTP write with 422 & commit 0 outbox events!
    let rej_calls = Arc::new(AtomicU64::new(0));
    let rej_state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&bus_router),
        Arc::clone(&bus_bucket),
        Arc::new(RejectingCommandBus {
            calls: Arc::clone(&rej_calls),
        }),
        Arc::clone(&bus_query),
        CancellationToken::new(),
    ));
    rej_state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_rej_c".to_owned(),
                org_id: tenants.c.org.clone(),
                user_id: tenants.c.actor.to_string(),
                role_id: "builtin.chief_accountant".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "placement_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    crate::jwt_harness::on(&rej_state).reg(
        "tok_bus_rej",
        BearerSession {
            tenant_id: tenants.c.tenant.clone(),
            org_id: tenants.c.org.clone(),
            actor_id: tenants.c.actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: tenants.c.session.clone(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    let rej_listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let rej_addr = rej_listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(rej_listener, crate::jwt_harness::router(rej_state)).await;
    });

    let outbox_before_rej: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(tenants.c.org.as_str())
            .fetch_one(&db.primary)
            .await
            .map_err(|e| e.to_string())?;

    let (st_rej, _, body_rej) = send_http(
        rej_addr,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_bus_rej"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-bus-reject-001"),
        ],
        Some(article_body(103, "must-be-rejected-by-bus")?),
    )
    .await?;
    assert_eq!(
        st_rej,
        StatusCode::UNPROCESSABLE_ENTITY,
        "PG HTTP write MUST propagate CommandBus rejection (got {} {})",
        st_rej,
        String::from_utf8_lossy(&body_rej)
    );
    assert_eq!(rej_calls.load(Ordering::SeqCst), 1);

    let outbox_after_rej: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(tenants.c.org.as_str())
            .fetch_one(&db.primary)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        outbox_after_rej, outbox_before_rej,
        "rejected CommandBus write must commit ZERO outbox events in PG"
    );

    // Case 2: Wrapping PgCommandBus MUST invoke wrapper + commit strictly 1 outbox event!
    // Reusing the SAME Idempotency-Key also verifies the rejected TX1 lease was cleanly released!
    let wrap_calls = Arc::new(AtomicU64::new(0));
    let wrap_state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&bus_router),
        Arc::clone(&bus_bucket),
        Arc::new(CountingPgBusWrapper {
            calls: Arc::clone(&wrap_calls),
            inner: PgCommandBus::new_pre_admitted(Arc::clone(&bus_router), Arc::clone(&bus_bucket)),
        }),
        bus_query,
        CancellationToken::new(),
    ));
    wrap_state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_wrap_c".to_owned(),
                org_id: tenants.c.org.clone(),
                user_id: tenants.c.actor.to_string(),
                role_id: "builtin.chief_accountant".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "placement_e2e".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    crate::jwt_harness::on(&wrap_state).reg(
        "tok_bus_wrap",
        BearerSession {
            tenant_id: tenants.c.tenant.clone(),
            org_id: tenants.c.org.clone(),
            actor_id: tenants.c.actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: tenants.c.session.clone(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    let wrap_listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let wrap_addr = wrap_listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(wrap_listener, crate::jwt_harness::router(wrap_state)).await;
    });

    let (st_wrap, hdr_wrap, body_wrap) = send_http(
        wrap_addr,
        Method::POST,
        "/api/v1/metadata/commands/org.article.create",
        vec![
            ("Authorization", "Bearer tok_bus_wrap"),
            ("Content-Type", "application/json"),
            ("X-Seat-Grant", grant),
            ("Idempotency-Key", "idem-e2e-bus-reject-001"),
        ],
        Some(article_body(103, "must-be-rejected-by-bus")?),
    )
    .await?;
    assert_eq!(
        st_wrap,
        StatusCode::CREATED,
        "wrapped PgCommandBus retry after released rejection failed: {}",
        String::from_utf8_lossy(&body_wrap)
    );
    assert!(header_val(&hdr_wrap, "x-wal-lsn").is_some());
    assert_eq!(wrap_calls.load(Ordering::SeqCst), 1);

    let outbox_after_wrap: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(tenants.c.org.as_str())
            .fetch_one(&db.primary)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        outbox_after_wrap,
        outbox_before_rej + 1,
        "wrapped PgCommandBus must commit strictly 1 outbox event in PG"
    );
    Ok(())
}
