use super::*;

pub(super) async fn open(
    pg: &Pg19PrimaryStandbyDocker,
    tenants: &Tenants,
) -> Result<Server, String> {
    let files = tempfile::tempdir().map_err(|e| e.to_string())?;
    let kr_base = files.path();
    let cp_auth_key_path = kr_base.join("cp_authority.key");
    std::fs::write(&cp_auth_key_path, "01".repeat(32)).map_err(|e| e.to_string())?;
    let partner_assertion_key_path = kr_base.join("partner_assertion.key");
    std::fs::write(&partner_assertion_key_path, "02".repeat(32)).map_err(|e| e.to_string())?;
    // The pods host the PII vault schema, so the server verifies the external WORM destruction
    // history before it opens traffic. A fresh deployment starts with an empty signed history.
    let worm_key_path = kr_base.join("external_worm/worm_signing.key");
    let worm_history_path = kr_base.join("external_worm/destruction_history.jcs");
    std::fs::create_dir_all(kr_base.join("external_worm")).map_err(|e| e.to_string())?;
    std::fs::write(&worm_key_path, "03".repeat(32)).map_err(|e| e.to_string())?;
    aifina_org::pii_vault::SignedWormActHistory::build_signed(
        0,
        &[],
        &ed25519_dalek::SigningKey::from_bytes(&[3; 32]),
    )
    .and_then(|history| history.save_atomic_jcs(&worm_history_path))
    .map_err(|e| e.to_string())?;
    let lic_seed = *b"axioma-lic-ed25519-2026-q4-test1";
    let lic_sk = ed25519_dalek::SigningKey::from_bytes(&lic_seed);
    use base64::Engine as _;
    let lic_pub_b64 =
        base64::engine::general_purpose::STANDARD.encode(lic_sk.verifying_key().to_bytes());
    let axlic_keys_json = serde_json::json!({
        "keys": {
            "axioma-lic-ed25519-2026-q4": lic_pub_b64
        }
    })
    .to_string();
    let pg_cfg = PgServerConfig {
        payroll_egress_config_path: None,
        cp_dsn: pg.primary_dsn("aifina_cp_runtime", "aifina_cprt_pw"),
        cp_entitlement_applier_dsn: Some(pg.primary_dsn("cp_entitlement_applier", "aifina_ap_pw")),
        oidc: Default::default(),
        default_pod_id: Some(POD_ID.to_owned()),
        default_pod_rw_dsn: Some(pg.odyssey_rw_dsn("aifina_runtime", "aifina_rt_pw")),
        default_pod_ro_dsn: Some(pg.odyssey_ro_dsn("aifina_runtime", "aifina_rt_pw")),
        default_pod_worker_dsn: Some(pg.odyssey_rw_dsn("aifina_worker", "aifina_wk_pw")),
        default_pod_migrator_dsn: None,
        pii_retention_keyring_path: Some(kr_base.join("external_custody/retention.jcs")),
        pii_db_data_dir: Some(kr_base.join("pg_data")),
        pii_worm_history_path: Some(worm_history_path),
        pii_worm_signing_key_path: Some(worm_key_path),
        pii_operator: None,
        pii_signers_config_path: None,
        pii_retention_mandates_path: None,
        cp_authority_signing_key_path: Some(cp_auth_key_path),
        cp_authority_key_id: None,
        axlic_verifying_keys_path: None,
        axlic_verifying_keys_json: Some(axlic_keys_json),
        axlic_schema_path: None,
        local_instance_id: None,
        local_hw_traits: None,
        axlic_issuer_signing_key_path: None,
        axlic_issuer_key_id: None,
        tariffler_verifying_keys_path: None,
        partner_assertion_signing_key_path: Some(partner_assertion_key_path),
        partner_assertion_key_id: None,
        partner_assertion_verifying_keys_path: None,
        partner_assertion_verifying_keys_json: None,
    };
    let prod_state = Arc::new(
        ApiState::new_production_pg(
            ApiConfig::default(),
            pg_cfg.clone(),
            CancellationToken::new(),
        )
        .await
        .map_err(|p| format!("new_production_pg failed: {}", p.detail))?,
    );
    // Major 6: Production constructs an isolated BackgroundWorker pool (`aifina_worker`)!
    let worker_pool = prod_state
        .worker_pool
        .clone()
        .ok_or("ApiState::new_production_pg must construct isolated BackgroundWorker pool")?;
    let worker_ctx = TenantCtx {
        tenant_id: tenants.c.tenant.clone(),
        org_id: tenants.c.org.clone(),
        actor_id: tenants.c.actor.clone(),
        actor_kind: ActorKind::Service,
        session_id: tenants.c.session.clone(),
        active_role_id: "system_worker".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let worker_prologue = TenantPrologueCtx::from_verified_tenant_ctx(&worker_ctx, 1, false)
        .map_err(|e| e.to_string())?;
    let worker_chunks = batch_insert_outbox_chunked_on_worker(
        &worker_pool,
        &worker_prologue,
        &[OutboxEvent {
            event_id: CommandReceiptId::generate().into(),
            org_id: tenants.c.org.clone(),
            topic: "worker.bootstrap.check".to_owned(),
            payload_jcs: r#"{"ok":true}"#.to_owned(),
            occurred_at_utc_ms: 1_775_000_000_000,
        }],
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(worker_chunks, 1);

    // Seed L1 route hint for Org A, Org B, Org C (pointing through LIVE Odyssey!)
    let rw_l1_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.odyssey_rw_dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 16,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ro_l1_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.odyssey_ro_dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::ReadOnlyStandby,
        max_connections: 16,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    if let Some(ref router) = prod_state.placement_router {
        for org in [&tenants.a.org, &tenants.b.org, &tenants.c.org] {
            router.seed_l1_route(PodRoute {
                org_id: org.to_string(),
                pod_id: POD_ID.to_owned(),
                tier_kind: PodTierKind::SharedPod,
                db_name: pg.db_name.clone(),
                placement_epoch: 1,
                freeze_state: PlacementFreezeState::Active,
                rw_pool: rw_l1_pool.clone(),
                ro_pool: ro_l1_pool.clone(),
            });
        }
    }
    if let Some(ref es) = prod_state.entitlement_store {
        use base64::Engine as _;
        use ed25519_dalek::Signer as _;
        let now_s = jiff::Timestamp::now().as_second();
        for (idx, (ten, org)) in [
            (&tenants.a.tenant, &tenants.a.org),
            (&tenants.b.tenant, &tenants.b.org),
            (&tenants.c.tenant, &tenants.c.org),
        ]
        .into_iter()
        .enumerate()
        {
            let payload = serde_json::json!({
                "schema": "axioma.entitlement.envelope.v1",
                "productCode": aifina_licensing::PRODUCT_CODE,
                "envelopeId": format!("env_01J0000000000000000000001{idx}"),
                "envelopeSeq": 1,
                "accountId": ten.as_str(),
                "issuedAt": "2026-01-01T00:00:00Z",
                "planeAInstance": {
                    "contour": "smb_team", "instanceId": null, "leaseMode": "perpetual",
                    "expiresAt": null, "paidThroughPeriod": "2029-12", "graceDays": 14,
                    "warnBeforeDays": 14, "monotonicClockAnchorEpochSec": 1_700_000_000i64, "hwBinding": null
                },
                "planeBRegcontent": {
                    "channels": ["stable"], "updatesUntil": "2029-12-31T23:59:59Z",
                    "lawWatchDeltasEnabled": true, "tksSubmissionProvider": "astral_oem_primary",
                    "tksSubmissionOrgsQuota": 10, "stalePackReadWriteAllowed": true
                },
                "planeCTariffler": {
                    "assignmentRevisionId": format!("trf_rev_01J0000000000000000000001{idx}"),
                    "tarifflerPolicyEpoch": 1, "fundingMode": "direct",
                    "activeSlots": ["app:accounting", "addon:ai_autopilot"],
                    "airgapLocalAiEd25519Pub": null,
                    "quotas": { "maxActiveOrgs": 10, "maxConcurrentSeats": 10, "maxStorageBytes": "10737418240", "monthlyAiCreditsMinor": "500000" }
                }
            });
            let p_bytes =
                aifina_core::canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
            let sig =
                base64::engine::general_purpose::STANDARD.encode(lic_sk.sign(&p_bytes).to_bytes());
            let raw_axlic = serde_json::json!({
                "envelopeVersion": 1,
                "keyId": "axioma-lic-ed25519-2026-q4",
                "payload": payload,
                "signatureEd25519": sig
            })
            .to_string();
            let boot_ctx = aifina_core::TenantCtx {
                tenant_id: ten.clone(),
                org_id: org.clone(),
                actor_id: ActorId::parse("usr_01J00000000000000000000099")
                    .map_err(|e| e.to_string())?,
                actor_kind: ActorKind::Human,
                session_id: SessionId::parse("ses_01J00000000000000000000099")
                    .map_err(|e| e.to_string())?,
                active_role_id: "builtin.instance_admin".to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                correlation_id: CommandReceiptId::generate(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: false,
                operational_unit_id: None,
                scope_attrs: Default::default(),
            };
            es.activate_axlic_for_ctx(&boot_ctx, &raw_axlic, now_s)
                .await
                .map_err(|p| format!("activate_axlic_for_ctx failed: {}", p.detail))?;
        }
    }

    for (tok, ten, org, act, ses) in [
        (
            "tok_org_a",
            &tenants.a.tenant,
            &tenants.a.org,
            &tenants.a.actor,
            &tenants.a.session,
        ),
        (
            "tok_org_b",
            &tenants.b.tenant,
            &tenants.b.org,
            &tenants.b.actor,
            &tenants.b.session,
        ),
        (
            "tok_org_c",
            &tenants.c.tenant,
            &tenants.c.org,
            &tenants.c.actor,
            &tenants.c.session,
        ),
    ] {
        prod_state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_prod_{tok}"),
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
        crate::jwt_harness::on(&prod_state).reg(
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

    let app = crate::jwt_harness::router(Arc::clone(&prod_state));
    let listener = TokioTcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let prod_addr = listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Ok(Server {
        config: pg_cfg,
        state: prod_state,
        addr: prod_addr,
        rw_pool: rw_l1_pool,
        ro_pool: ro_l1_pool,
        _files: files,
    })
}
