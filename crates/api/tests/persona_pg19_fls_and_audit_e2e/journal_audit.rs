#[path = "journal_audit/sensitive_export.rs"]
mod sensitive_export;

use super::*;

#[tokio::test]
async fn live_pg19_8guc_switch_fls_dual_leg_and_audit_read_delta1_rollback() -> Result<(), String> {
    let (pg, su) = TestDatabase::create("aifina_api_p24", true).await?;

    let ten_id = TenantId::parse("ten_01J00000000000000000000077").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000077").map_err(|e| e.to_string())?;
    let actor_owner =
        ActorId::parse("usr_01J00000000000000000000071").map_err(|e| e.to_string())?;
    let actor_aud = ActorId::parse("usr_01J00000000000000000000072").map_err(|e| e.to_string())?;
    let ses_owner =
        SessionId::parse("ses_01J00000000000000000000071").map_err(|e| e.to_string())?;
    let ses_aud = SessionId::parse("ses_01J00000000000000000000072").map_err(|e| e.to_string())?;
    let org_s = org_id.to_string();

    let seed_sql = format!(
        "INSERT INTO public.ref_currency
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
         ON CONFLICT (code) DO NOTHING;
         INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ('{org_s}', 1000, 'Org P2.4', 'RU', 'RUB', 'LEGAL_ENTITY', '{ten_id}', 1, 'ACTIVE', '{{}}')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.core_membership (id, org_id, created_at, user_id, role, last_active_persona)
         VALUES ('mem_01J00000000000000000000071', '{org_s}', 1000, '{actor_owner}', 'owner', 'owner'),
                ('mem_01J00000000000000000000072', '{org_s}', 1000, '{actor_aud}', 'external_auditor', 'external_auditor')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.fin_account (id, org_id, created_at, code, book_scope, kind, currency, opened_on) VALUES
         ('acc_01J00000000000000000000026', '{org_s}', 1000, '26', 'MGMT','active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000051', '{org_s}', 1000, '51', 'MGMT','active', 'RUB', '2026-01-01'),
         ('acc_01J00000000000000000000070', '{org_s}', 1000, '70', 'MGMT','passive', 'RUB', '2026-01-01')
         ON CONFLICT DO NOTHING;
         INSERT INTO public.fin_account_version
         (id, org_id, created_at, account_id, code, account_class, account_kind, is_postable, name_i18n, parent_path, valid_from, recorded_at) VALUES
         ('acv_01J00000000000000000000026', '{org_s}', 1000, 'acc_01J00000000000000000000026', '26', 'balance', 'active', TRUE, '{{\"en\":\"26\"}}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000051', '{org_s}', 1000, 'acc_01J00000000000000000000051', '51', 'balance', 'active', TRUE, '{{\"en\":\"51\"}}', '/', '2026-01-01', 1000),
         ('acv_01J00000000000000000000070', '{org_s}', 1000, 'acc_01J00000000000000000000070', '70', 'balance', 'passive', TRUE, '{{\"en\":\"70\"}}', '/', '2026-01-01', 1000)
         ON CONFLICT DO NOTHING;"
    );
    sqlx::raw_sql(AssertSqlSafe(seed_sql))
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

    let mut seed_tx = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)",
    )
    .bind(&org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;
    for (entry, credit, amount, description, sensitive) in [
        (
            "jrn_01J00000000000000000000901",
            "acv_01J00000000000000000000070",
            500_000,
            "Sensitive Payroll",
            true,
        ),
        (
            "jrn_01J00000000000000000000902",
            "acv_01J00000000000000000000051",
            120_000,
            "Commercial Rent",
            false,
        ),
        (
            "jrn_01J00000000000000000000903",
            "acv_01J00000000000000000000070",
            900_000,
            "Executive Bonus",
            true,
        ),
    ] {
        let mut fixture = aifina_testkit::journal_fixture::JournalFixture::new(
            &org_s,
            actor_owner.as_str(),
            entry,
            "2026-06-15",
            "acv_01J00000000000000000000026",
            credit,
        );
        fixture.amount = amount;
        fixture.description = description;
        fixture.sensitive = sensitive;
        sqlx::raw_sql(AssertSqlSafe(fixture.sql()?.complete()))
            .execute(&mut *seed_tx)
            .await
            .map_err(|e| e.to_string())?;
    }

    sqlx::query(
        "INSERT INTO public.fin_journal_line_classification
         (org_id, entry_id, is_executive_secret, executive_resource_id)
         VALUES ($1, 'jrn_01J00000000000000000000903', TRUE, 'pay_01J00000000000000000000999')
         ON CONFLICT DO NOTHING",
    )
    .bind(&org_s)
    .execute(&mut *seed_tx)
    .await
    .map_err(|e| e.to_string())?;

    seed_tx.commit().await.map_err(|e| e.to_string())?;

    let rt_dsn = pg.dsn("aifina_runtime", "aifina_rt_pw");
    let rw_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn.clone(),
        profile: PoolProfile::HttpOltp,
        max_connections: 1,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: rt_dsn,
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 1,
        acquire_timeout_ms: 3_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let router = Arc::new(PlacementRouter::new_empty());
    router.register_pod_pools("pod_p24", rw_pool.clone(), ro_pool.clone());
    router.seed_l1_route(PodRoute {
        org_id: org_s.clone(),
        pod_id: "pod_p24".to_owned(),
        db_name: "aifina_api_p24".to_owned(),
        tier_kind: PodTierKind::DedicatedDb,
        placement_epoch: 1,
        freeze_state: PlacementFreezeState::Active,
        rw_pool: rw_pool.clone(),
        ro_pool,
    });

    let admission = Arc::new(PerOrgTokenBucket::new());
    let pg_bus: Arc<dyn CommandBus> = Arc::new(PgCommandBus::new_pre_admitted(
        Arc::clone(&router),
        Arc::clone(&admission),
    ));
    let pg_query: Arc<dyn SemanticQuery> = Arc::new(PgSemanticQuery::new(Arc::clone(&router)));
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::with_pg_components(
        ApiConfig::default(),
        Arc::clone(&router),
        admission,
        pg_bus,
        pg_query,
        shutdown.clone(),
    ));
    let now = 1_775_700_000i64;
    state.set_clock_override_epoch_secs(Some(now));

    for role in ["builtin.owner", "builtin.accountant"] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_own_{role}"),
                    org_id: org_id.clone(),
                    user_id: actor_owner.to_string(),
                    role_id: role.to_owned(),
                    valid_from_secs: now - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "seed".to_owned(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
    }
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_aud_1".to_owned(),
                org_id: org_id.clone(),
                user_id: actor_aud.to_string(),
                role_id: "builtin.auditor".to_owned(),
                valid_from_secs: now - 10,
                valid_to_secs: Some(now + 30 * 86_400),
                granted_by: "usr_root".to_owned(),
                grant_reason: "audit".to_owned(),
            },
            SodGovernanceMode::ControlledMatrix,
        )
        .map_err(|e| e.to_string())?;

    for (tok, act, ses, role, rs) in [
        (
            "tok_pg_owner",
            actor_owner.clone(),
            ses_owner.clone(),
            "owner",
            true,
        ),
        (
            "tok_pg_aud",
            actor_aud.clone(),
            ses_aud.clone(),
            "external_auditor",
            false,
        ),
    ] {
        crate::jwt_harness::on(&state).reg(
            tok,
            BearerSession {
                tenant_id: ten_id.clone(),
                org_id: org_id.clone(),
                actor_id: act,
                actor_kind: ActorKind::Human,
                session_id: ses,
                active_role_id: role.to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".to_owned(),
                read_sensitive: rs,
            },
        );
    }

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

    // 1. Switch Owner -> PrimaryAccountant -> persists in PG19 & updates next pooled 8-GUC transaction!
    let (st_sw, raw_sw, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/personas/activate",
        &[
            ("Authorization", "Bearer tok_pg_owner"),
            ("Idempotency-Key", "idem-p24-pg-switch-acct-01"),
        ],
        Some(json!({ "targetPersona": "primary_accountant" })),
    )
    .await?;
    assert_eq!(st_sw, StatusCode::OK, "activate failed: {raw_sw}");

    let persisted: String = sqlx::query(
        "SELECT last_active_persona FROM public.core_membership WHERE org_id = $1 AND user_id = $2",
    )
    .bind(&org_s)
    .bind(actor_owner.as_str())
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?
    .try_get(0)
    .map_err(|e| e.to_string())?;
    assert_eq!(persisted, "primary_accountant");

    let sess =
        crate::jwt_harness::lookup(&state, "tok_pg_owner").ok_or_else(|| "missing".to_owned())?;
    assert_eq!(sess.active_role_id, "primary_accountant");
    assert!(!sess.read_sensitive);
    let next_ctx = TenantCtx {
        tenant_id: sess.tenant_id,
        org_id: sess.org_id,
        actor_id: sess.actor_id,
        actor_kind: sess.actor_kind,
        session_id: sess.session_id,
        active_role_id: sess.active_role_id,
        policy_epoch: sess.policy_epoch,
        staff_epoch: sess.staff_epoch,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: sess.visible_direction_ids,
        read_sensitive: sess.read_sensitive,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let mut guc_tx = TenantTx::begin(
        &rw_pool,
        TenantTxPrologue::read(
            TenantPrologueCtx::from_verified_tenant_ctx(&next_ctx, 1, false)
                .map_err(|e| e.to_string())?,
        ),
    )
    .await
    .map_err(|e| e.to_string())?;
    let observed = read_current_8guc_context(&mut guc_tx)
        .await
        .map_err(|e| e.to_string())?;
    guc_tx.commit().await.map_err(|e| e.to_string())?;
    assert_eq!(observed.active_persona, "primary_accountant");
    assert!(!observed.read_sensitive);

    // 2. Live PG19 dual-leg FLS query removes BOTH legs of sensitive entry!
    let (st_fls, _, v_fls) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger?sensitivity=commercial",
        &[("Authorization", "Bearer tok_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_fls, StatusCode::OK);
    assert_eq!(
        v_fls["data"]["visibleLines"].as_array().map(Vec::len),
        Some(2),
        "PG19 FORCE RLS must remove both legs of sensitive entry: {v_fls}"
    );
    assert_eq!(v_fls["data"]["totalDebitMinor"], json!("120000"));
    assert_eq!(v_fls["data"]["totalCreditMinor"], json!("120000"));

    let (st_dd, raw_dd, _) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger?drilldownSensitive=true",
        &[("Authorization", "Bearer tok_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_dd, StatusCode::FORBIDDEN);
    assert!(raw_dd.contains("ERR_SENSITIVE_SCOPE_DENIED"));

    // 3. AuditRead Δ1: insert & commit failures leave 0 PG rows and return ProblemDetails with 0 bytes!
    for (ins_fail, cmt_fail, expected_st, expected_cnt) in [
        (true, false, StatusCode::BAD_GATEWAY, 0i64),
        (false, true, StatusCode::BAD_GATEWAY, 0i64),
        (false, false, StatusCode::OK, 1i64),
    ] {
        state.authz.set_read_audit_faults(ins_fail, cmt_fail);
        let (st, raw, val) = http_call(
            addr,
            Method::GET,
            "/api/v1/reports/export/stream?sensitivity=pii_subject",
            &[("Authorization", "Bearer tok_pg_aud")],
            None,
        )
        .await?;
        assert_eq!(st, expected_st, "export response mismatch: {raw}");
        if expected_st == StatusCode::OK {
            assert!(raw.contains("visibleLines"));
        } else {
            assert_eq!(val["code"], json!("aifina.infra.upstream_unavailable"));
            assert!(!raw.contains("visibleLines"));
        }
        let cnt: i64 = sqlx::query(
            "SELECT COUNT(*) FROM public.authz_read_audit WHERE org_id = $1 AND user_id = $2",
        )
        .bind(&org_s)
        .bind(actor_aud.as_str())
        .fetch_one(&su)
        .await
        .map_err(|e| e.to_string())?
        .try_get(0)
        .map_err(|e| e.to_string())?;
        assert_eq!(cnt, expected_cnt);
    }

    sensitive_export::assert_executive_access(&su, &actor_owner, &org_s, addr).await?;

    shutdown.cancel();
    Ok(())
}
