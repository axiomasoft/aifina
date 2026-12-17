#[path = "grant_expiry/journal_seed.rs"]
mod journal_seed;
#[path = "grant_expiry/resource_grants.rs"]
mod resource_grants;
#[path = "grant_expiry/treasury_fixture.rs"]
mod treasury_fixture;

use super::*;
use aifina_store_sqlite::engines::bank::treasury_requests::{APPROVE, CREATE};
use treasury_fixture::TreasuryFixture;

#[tokio::test]
async fn grant_expiry_concurrent_role_updates_and_payment_replay() -> Result<(), String> {
    let (pg, su) = TestDatabase::create("aifina_api_p24_r3", true).await?;

    aifina_store_pg::apply_data_plane_p26_licensing_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
    let ten_id = TenantId::parse("ten_01J00000000000000000000078").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000078").map_err(|e| e.to_string())?;
    let actor_owner =
        ActorId::parse("usr_01J00000000000000000000073").map_err(|e| e.to_string())?;
    let actor_cfo = ActorId::parse("usr_01J00000000000000000000074").map_err(|e| e.to_string())?;
    let ses_owner =
        SessionId::parse("ses_01J00000000000000000000073").map_err(|e| e.to_string())?;
    let ses_cfo = SessionId::parse("ses_01J00000000000000000000074").map_err(|e| e.to_string())?;
    let org_s = org_id.to_string();

    let pg_now_ms: i64 = sqlx::query("SELECT (FLOOR(EXTRACT(EPOCH FROM NOW()) * 1000))::BIGINT")
        .fetch_one(&su)
        .await
        .map_err(|e| e.to_string())?
        .try_get(0)
        .map_err(|e| e.to_string())?;
    let pg_now_secs = pg_now_ms / 1000;

    journal_seed::seed_journal(&su, &org_s, &ten_id, &actor_owner, &actor_cfo).await?;

    let rt_dsn = pg.dsn("aifina_runtime", "aifina_rt_pw");
    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn,
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 2,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools("pod_p24_r3", rw_pool.clone(), ro_pool.clone());
    router.seed_l1_route(PodRoute {
        org_id: org_s.clone(),
        pod_id: "pod_p24_r3".to_owned(),
        db_name: "aifina_api_p24_r3".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: rw_pool.clone(),
        ro_pool,
    });

    let admission = Arc::new(PerOrgTokenBucket::new());
    let pg_bus = Arc::new(actor_seats::ActorSeats(licensed_bus::licensed_bus(
        PgCommandBus::new_pre_admitted(Arc::clone(&router), Arc::clone(&admission)),
        router.clone(),
    )?));
    let pg_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router)));
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&router),
        admission,
        pg_bus.clone(),
        pg_query,
        shutdown.clone(),
    ));

    // Seed roles starting well before `t_past` so both past and live clock checks work.
    let t_past = pg_now_secs - 3_600;
    state.set_clock_override_epoch_secs(Some(t_past));
    state
        .authz
        .set_governance_mode(&org_id, SodGovernanceMode::ControlledMatrix);
    for (uid, role, mode) in [
        (
            &actor_owner,
            "builtin.owner",
            SodGovernanceMode::SoloFasttrack,
        ),
        (
            &actor_owner,
            "builtin.chief_accountant",
            SodGovernanceMode::SoloFasttrack,
        ),
        (
            &actor_cfo,
            "builtin.cfo",
            SodGovernanceMode::ControlledMatrix,
        ),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_r3_{uid}_{role}"),
                    org_id: org_id.clone(),
                    user_id: uid.to_string(),
                    role_id: role.to_owned(),
                    valid_from_secs: t_past - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "r3_seed".to_owned(),
                },
                mode,
            )
            .map_err(|e| e.to_string())?;
    }
    crate::jwt_harness::on(&state).reg(
        "tok_r3_pg_owner",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_id.clone(),
            actor_id: actor_owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: ses_owner.clone(),
            active_role_id: "owner".to_owned(),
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
    let app = crate::jwt_harness::router(Arc::clone(&state));
    let tok_srv = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { tok_srv.cancelled().await })
            .await;
    });

    resource_grants::assert_grant_expiry(
        &state,
        addr,
        &su,
        &org_s,
        &actor_owner,
        t_past,
        pg_now_secs,
    )
    .await?;

    // --- M1 (1): 4 concurrent HTTP role grants against live PG19 serialize cleanly with exact version parity ---
    state.set_clock_override_epoch_secs(Some(pg_now_secs));
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: actor_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_r3_pg_grant".to_owned(),
        issued_at_epoch_seconds: pg_now_secs - 5,
        max_age_seconds: 300,
    });
    let rv_start = state
        .authz
        .with_lock(|st| Ok(st.registry.rules_version(&org_id)))
        .map_err(|e| e.to_string())?;

    let (g1, g2, g3, g4) = tokio::join!(
        http_call(
            addr,
            Method::POST,
            "/api/v1/authz/roles/grant",
            &[
                ("Authorization", "Bearer tok_r3_pg_owner"),
                ("Idempotency-Key", "idem-r3-m1-conc-grant-01"),
                ("X-Human-Actor-Proof", "mfa_r3_pg_grant"),
            ],
            Some(json!({
                "userId": "usr_01J00000000000000000000101",
                "roleId": "builtin.warehouse_manager"
            })),
        ),
        http_call(
            addr,
            Method::POST,
            "/api/v1/authz/roles/grant",
            &[
                ("Authorization", "Bearer tok_r3_pg_owner"),
                ("Idempotency-Key", "idem-r3-m1-conc-grant-02"),
                ("X-Human-Actor-Proof", "mfa_r3_pg_grant"),
            ],
            Some(json!({
                "userId": "usr_01J00000000000000000000102",
                "roleId": "builtin.warehouse_manager"
            })),
        ),
        http_call(
            addr,
            Method::POST,
            "/api/v1/authz/roles/grant",
            &[
                ("Authorization", "Bearer tok_r3_pg_owner"),
                ("Idempotency-Key", "idem-r3-m1-conc-grant-03"),
                ("X-Human-Actor-Proof", "mfa_r3_pg_grant"),
            ],
            Some(json!({
                "userId": "usr_01J00000000000000000000103",
                "roleId": "builtin.warehouse_manager"
            })),
        ),
        http_call(
            addr,
            Method::POST,
            "/api/v1/authz/roles/grant",
            &[
                ("Authorization", "Bearer tok_r3_pg_owner"),
                ("Idempotency-Key", "idem-r3-m1-conc-grant-04"),
                ("X-Human-Actor-Proof", "mfa_r3_pg_grant"),
            ],
            Some(json!({
                "userId": "usr_01J00000000000000000000104",
                "roleId": "builtin.warehouse_manager"
            })),
        ),
    );
    for (idx, res) in [g1, g2, g3, g4].into_iter().enumerate() {
        let (st, raw, _) = res?;
        assert_eq!(
            st,
            StatusCode::CREATED,
            "concurrent grant {idx} failed: {raw}"
        );
    }

    let pg_versions: Vec<i64> = sqlx::query(
        "SELECT version FROM public.authz_rules_version WHERE org_id = $1 ORDER BY version",
    )
    .bind(&org_s)
    .fetch_all(&su)
    .await
    .map_err(|e| e.to_string())?
    .into_iter()
    .map(|r| r.try_get::<i64, _>(0).map_err(|e| e.to_string()))
    .collect::<Result<Vec<_>, _>>()?;
    let expected_versions: Vec<i64> = (1..=4)
        .map(|d| i64::try_from(rv_start + d).unwrap_or(i64::MAX))
        .collect();
    assert_eq!(
        pg_versions, expected_versions,
        "M1: persisted PG authz_rules_version must be strictly sequential with zero duplicates"
    );
    let live_rv = state
        .authz
        .with_lock(|st| Ok(st.registry.rules_version(&org_id)))
        .map_err(|e| e.to_string())?;
    assert_eq!(
        i64::try_from(live_rv).unwrap_or(i64::MAX),
        *pg_versions.last().ok_or("missing persisted version")?,
        "M1: live registry rules_version must match PG max persisted rules_version"
    );

    // --- M1 (2): Direct PG CAS blocks two concurrent writers racing on the SAME rules_version ---
    let race_ver = i64::try_from(live_rv + 1).unwrap_or(i64::MAX);
    let make_ctx = || TenantCtx {
        tenant_id: ten_id.clone(),
        org_id: org_id.clone(),
        actor_id: actor_owner.clone(),
        actor_kind: ActorKind::Human,
        session_id: ses_owner.clone(),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let attempt_bump = |pool: sqlx::PgPool, ctx: TenantCtx, ver: i64, ts_ms: i64| async move {
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(&ctx, 1, false)?;
        let mut tx = TenantTx::begin(&pool, TenantTxPrologue::write(prologue)).await?;
        bump_authz_rules_version_in_tx(&mut tx, ctx.org_id.as_str(), None, ver, ts_ms, "cas_race")
            .await?;
        tx.commit().await
    };
    let (r_cas_a, r_cas_b) = tokio::join!(
        attempt_bump(rw_pool.clone(), make_ctx(), race_ver, pg_now_ms + 1),
        attempt_bump(rw_pool.clone(), make_ctx(), race_ver, pg_now_ms + 2),
    );
    let ok_count = usize::from(r_cas_a.is_ok()) + usize::from(r_cas_b.is_ok());
    let conflict_count = usize::from(matches!(
        r_cas_a,
        Err(PgStoreError::IdempotencyRevisionMismatch(_))
    )) + usize::from(matches!(
        r_cas_b,
        Err(PgStoreError::IdempotencyRevisionMismatch(_))
    ));
    assert_eq!(ok_count, 1, "exactly one concurrent CAS bump must succeed");
    assert_eq!(
        conflict_count, 1,
        "competing same-version bump must fail closed with IdempotencyRevisionMismatch"
    );

    // --- M3 on live PG19 PgCommandBus: T14 idempotent replay MUST NOT re-arm cleared SOD-01 latch ---
    let ctx_owner_chief = TenantCtx {
        active_role_id: "chief_accountant".to_owned(),
        ..make_ctx()
    };
    let ctx_owner = make_ctx();
    licensed_bus::activate_license(&pg_bus.0, &ctx_owner, 1).await?;
    let ctx_cfo = TenantCtx {
        actor_id: actor_cfo.clone(),
        session_id: ses_cfo.clone(),
        active_role_id: "cfo".to_owned(),
        ..make_ctx()
    };
    let proof_own = HumanActorProof {
        actor_user_id: actor_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_r3_pg_m3_own".to_owned(),
        issued_at_epoch_seconds: pg_now_secs - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_own.clone());
    let proof_cfo = HumanActorProof {
        actor_user_id: actor_cfo.clone(),
        session_id: ses_cfo.clone(),
        proof_token: "mfa_r3_pg_m3_cfo".to_owned(),
        issued_at_epoch_seconds: pg_now_secs - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_cfo.clone());

    // Two stored payment requests with different creators: the CFO approves the owner's request
    // and the owner approves the CFO's, so the real handler never sees creator == approver.
    let (treasury, [pay_by_owner, pay_by_cfo]) =
        TreasuryFixture::seed(&su, &org_id, pg_now_ms).await?;
    let acct = treasury.payee_account.as_str();
    for (ctx, proof, key, request) in [
        (
            &ctx_owner_chief,
            &proof_own,
            "idem-r3-pg-m3-create-01",
            &pay_by_owner,
        ),
        (&ctx_cfo, &proof_cfo, "idem-r3-pg-m3-create-02", &pay_by_cfo),
    ] {
        treasury
            .with_registry(aifina_api::authz_cqrs::with_human_proof_ctx(
                Some(proof.clone()),
                state.command_bus.dispatch(
                    ctx,
                    CommandEnvelope {
                        command_key: CREATE.to_owned(),
                        idempotency_key: key.to_owned(),
                        payload: request.create_payload.clone(),
                    },
                ),
            ))
            .await
            .map_err(|e| format!("create {}: {e}", request.id))?;
    }

    let upsert_env = CommandEnvelope {
        command_key: "party.bank_account.upsert".to_owned(),
        idempotency_key: "idem-r3-pg-m3-upsert-01".to_owned(),
        payload: json!({ "bankAccount": acct }),
    };
    let rec1 = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own.clone()),
        state
            .command_bus
            .dispatch(&ctx_owner_chief, upsert_env.clone()),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(!rec1.idempotency_replayed);

    // CFO confirms first payment -> clears latch!
    treasury
        .with_registry(aifina_api::authz_cqrs::with_human_proof_ctx(
            Some(proof_cfo),
            state.command_bus.dispatch(
                &ctx_cfo,
                CommandEnvelope {
                    command_key: APPROVE.to_owned(),
                    idempotency_key: "idem-r3-pg-m3-cfo-pay-01".to_owned(),
                    payload: treasury.approve_payload(&pay_by_owner),
                },
            ),
        ))
        .await
        .map_err(|e| e.to_string())?;

    // Replay the original upsert through live PG19 cmd_receipt -> idempotency_replayed == true!
    let rec_replay = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own.clone()),
        state.command_bus.dispatch(&ctx_owner_chief, upsert_env),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        rec_replay.idempotency_replayed,
        "PG19 cmd_receipt must report idempotency_replayed == true"
    );

    // Owner's subsequent approval MUST succeed because replay did NOT re-arm the cleared latch!
    treasury
        .with_registry(aifina_api::authz_cqrs::with_human_proof_ctx(
            Some(proof_own),
            state.command_bus.dispatch(
                &ctx_owner,
                CommandEnvelope {
                    command_key: APPROVE.to_owned(),
                    idempotency_key: "idem-r3-pg-m3-own-pay-02".to_owned(),
                    payload: treasury.approve_payload(&pay_by_cfo),
                },
            ),
        ))
        .await
        .map_err(|e| e.to_string())?;

    // Both approvals went through the real handler and moved the stored requests on.
    for request in [&pay_by_owner, &pay_by_cfo] {
        let state: String = sqlx::query(
            "SELECT state FROM public.trs_payment_request WHERE org_id = $1 AND id = $2",
        )
        .bind(&org_s)
        .bind(request.id.as_str())
        .fetch_one(&su)
        .await
        .map_err(|e| e.to_string())?
        .try_get(0)
        .map_err(|e| e.to_string())?;
        assert_eq!(state, "APPROVED_IN_CALENDAR", "request {}", request.id);
    }

    shutdown.cancel();
    Ok(())
}
