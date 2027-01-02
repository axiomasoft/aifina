use super::*;

pub(super) async fn start() -> Result<VaultFixture, String> {
    let pg = IsolatedPg19WithOdyssey::start("aifina_p25_e2e", "aifina_su_pw", "aifina_rt_pw")?;
    let su = connect_raw(&pg.direct_dsn("postgres", &pg.super_pw)).await?;
    let pws = "ALTER ROLE aifina_migrator WITH PASSWORD 'aifina_mig_pw'; \
               ALTER ROLE aifina_runtime WITH PASSWORD 'aifina_rt_pw'; \
               ALTER ROLE aifina_worker WITH PASSWORD 'aifina_wrk_pw'; \
               ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
               ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";
    for ddl in [CLUSTER_INIT_SQL, pws, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;
    }
    apply_data_plane_p26_licensing_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
    apply_control_plane_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("ALTER ROLE cp_entitlement_applier WITH PASSWORD 'aifina_ap_pw'")
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    for ddl in [
        PG19_SDK_BASELINE_TABLES_RLS_SQL,
        aifina_store_pg::sdk_adapters::SDK_PG19_SCHEMA_SQL,
        DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
        ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
        PG19_PII_VAULT_DDL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;
    }
    apply_data_plane_p26_licensing_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;

    let ten_id = TenantId::parse("ten_01J00000000000000000000601").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000601").map_err(|e| e.to_string())?;
    let acct_actor = ActorId::parse("usr_01J00000000000000000000601").map_err(|e| e.to_string())?;
    let admin_actor =
        ActorId::parse("usr_01J00000000000000000000602").map_err(|e| e.to_string())?;
    let acct_ses = SessionId::parse("ses_01J00000000000000000000601").map_err(|e| e.to_string())?;
    let admin_ses =
        SessionId::parse("ses_01J00000000000000000000602").map_err(|e| e.to_string())?;
    let pod_id = "pod_p25_prod_1";

    sqlx::query(
        "INSERT INTO public.ref_currency
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ($1, 1000, 'PG19 Restart Org', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(org_id.as_str())
    .bind(ten_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.sys_org_local_epoch
         (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at)
         VALUES ($1, 1, FALSE, FALSE, TRUE, 1000)
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.sys_runtime_lineage
         (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
         VALUES ($1, 'lin_p25_e2e_1', 'lin_p25_e2e_1', 1, 0, 'hlc_init', FALSE, 'CLEAN', 1000)
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    let pod = PodCatalogEntry {
        pod_id: pod_id.to_owned(),
        tier_kind: PodTierKind::SharedPod,
        region_code: "ru-msk-1".to_owned(),
        odyssey_rw_endpoint: pg.odyssey_runtime_dsn(),
        odyssey_ro_endpoint: pg.odyssey_runtime_dsn(),
        direct_pg_migrator_dsn_ref: "sec://pod_p25_prod_1/migrator".to_owned(),
        capacity_max_orgs: 150,
        active_orgs_count: 1,
        approx_journal_lines: 0,
        status: PodStatus::OnlineAccepting,
    };
    TenantPodRepo::upsert_pod(&su, &pod)
        .await
        .map_err(|e| e.to_string())?;
    let acct = TenantAccountRecord {
        id: ten_id.to_string(),
        owner_identity_id: acct_actor.to_string(),
        external_flex_account_uuid: None,
        display_name: "P2.5 PG19 Tenant".to_owned(),
        tier_plan: "START".to_owned(),
        holding_affinity_hex: None,
    };
    TenantPodRepo::upsert_tenant_account(&su, &acct)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement
         (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, 'aifina_p25_e2e', 1, 100, 1, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id.as_str())
    .bind(ten_id.as_str())
    .bind(pod_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_runtime_authority_ledger
         (org_id, pod_id, placement_epoch, origin_lineage_id, active_writer_lineage_id, expected_writer_epoch, high_water_hlc)
         VALUES ($1, $2, 1, 'lin_p25_e2e_1', 'lin_p25_e2e_1', 1, 'hlc_init')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id.as_str())
    .bind(pod_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let files = tempfile::tempdir().map_err(|e| e.to_string())?;
    let base_dir = files.path();
    let ext_kr = base_dir.join("external_custody/retention.jcs");
    let worm_path = base_dir.join("external_worm/destruction_history.jcs");
    let worm_key_path = base_dir.join("external_worm/worm_signing.key");
    let signers_dir = base_dir.join("external_signers");
    let officer_key_path = signers_dir.join("officer_volkov.key");
    let signers_cfg_path = signers_dir.join("rkn179_signers.json");
    let mandates_path = base_dir.join("external_mandates/retention_mandates.jcs");
    let pg_data_dir = base_dir.join("pg_data");
    std::fs::create_dir_all(&pg_data_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&signers_dir).map_err(|e| e.to_string())?;

    // Blocker 7: Write real production officer Ed25519 key & RKN-179 signers config JSON on disk
    // so production `ApiState::new_production_pg` loads responsible signers WITHOUT test hooks!
    let officer_sk = SigningKey::from_bytes(&[0xC3u8; 32]);
    std::fs::write(&officer_key_path, hex::encode(officer_sk.to_bytes()))
        .map_err(|e| e.to_string())?;
    let signers_cfg = vec![Rkn179SignerConfigEntry {
        actor_id: admin_actor.to_string(),
        full_name: "Волков Дмитрий Олегович".to_owned(),
        position: "Ответственный за организацию обработки ПДн".to_owned(),
        signing_key_path: officer_key_path.clone(),
    }];
    std::fs::write(
        &signers_cfg_path,
        canonicalize_jcs_string(&signers_cfg).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    let cp_auth_key_path = base_dir.join("cp_authority.key");
    std::fs::write(&cp_auth_key_path, "01".repeat(32)).map_err(|e| e.to_string())?;
    let partner_assertion_key_path = base_dir.join("partner_assertion.key");
    std::fs::write(&partner_assertion_key_path, "02".repeat(32)).map_err(|e| e.to_string())?;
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

    // Blocker 1: `ApiState::new_production_pg` MUST FAIL CLOSED when no persistent keyring path is given!
    let missing_kr_res = ApiState::new_production_pg(
        ApiConfig::default(),
        PgServerConfig {
            payroll_egress_config_path: None,
            cp_dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
            cp_entitlement_applier_dsn: Some(
                pg.direct_dsn("cp_entitlement_applier", "aifina_ap_pw"),
            ),
            oidc: Default::default(),
            default_pod_id: Some(pod_id.to_owned()),
            default_pod_rw_dsn: Some(pg.odyssey_runtime_dsn()),
            default_pod_ro_dsn: Some(pg.odyssey_runtime_dsn()),
            default_pod_worker_dsn: None,
            default_pod_migrator_dsn: None,
            pii_retention_keyring_path: None,
            pii_db_data_dir: Some(pg_data_dir.clone()),
            pii_worm_history_path: None,
            pii_worm_signing_key_path: None,
            pii_operator: None,
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: Some(cp_auth_key_path.clone()),
            cp_authority_key_id: None,
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: Some(axlic_keys_json.clone()),
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: None,
            axlic_issuer_key_id: None,
            tariffler_verifying_keys_path: None,
            partner_assertion_signing_key_path: Some(partner_assertion_key_path.clone()),
            partner_assertion_key_id: None,
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        missing_kr_res.is_err(),
        "Blocker 1: new_production_pg MUST reject missing persistent external keyring"
    );

    // Blocker 7: `ApiState::new_production_pg` MUST FAIL CLOSED when operator is set without signers config!
    let missing_signers_res = ApiState::new_production_pg(
        ApiConfig::default(),
        PgServerConfig {
            payroll_egress_config_path: None,
            cp_dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
            cp_entitlement_applier_dsn: Some(
                pg.direct_dsn("cp_entitlement_applier", "aifina_ap_pw"),
            ),
            oidc: Default::default(),
            default_pod_id: Some(pod_id.to_owned()),
            default_pod_rw_dsn: Some(pg.odyssey_runtime_dsn()),
            default_pod_ro_dsn: Some(pg.odyssey_runtime_dsn()),
            default_pod_worker_dsn: None,
            default_pod_migrator_dsn: None,
            pii_retention_keyring_path: Some(ext_kr.clone()),
            pii_db_data_dir: Some(pg_data_dir.clone()),
            pii_worm_history_path: Some(worm_path.clone()),
            pii_worm_signing_key_path: Some(worm_key_path.clone()),
            pii_operator: Some(deployment_operator()),
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: Some(cp_auth_key_path.clone()),
            cp_authority_key_id: None,
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: Some(axlic_keys_json.clone()),
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: None,
            axlic_issuer_key_id: None,
            tariffler_verifying_keys_path: None,
            partner_assertion_signing_key_path: Some(partner_assertion_key_path.clone()),
            partner_assertion_key_id: None,
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        missing_signers_res.is_err(),
        "Blocker 7: new_production_pg MUST reject operator configured without responsible signers config"
    );

    let pg_cfg = PgServerConfig {
        payroll_egress_config_path: None,
        cp_dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
        cp_entitlement_applier_dsn: Some(pg.direct_dsn("cp_entitlement_applier", "aifina_ap_pw")),
        oidc: Default::default(),
        default_pod_id: Some(pod_id.to_owned()),
        default_pod_rw_dsn: Some(pg.odyssey_runtime_dsn()),
        default_pod_ro_dsn: Some(pg.odyssey_runtime_dsn()),
        default_pod_worker_dsn: None,
        default_pod_migrator_dsn: None,
        pii_retention_keyring_path: Some(ext_kr.clone()),
        pii_db_data_dir: Some(pg_data_dir.clone()),
        pii_worm_history_path: Some(worm_path.clone()),
        pii_worm_signing_key_path: Some(worm_key_path.clone()),
        pii_operator: Some(deployment_operator()),
        pii_signers_config_path: Some(signers_cfg_path.clone()),
        pii_retention_mandates_path: Some(mandates_path.clone()),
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

    Ok(VaultFixture {
        su,
        ten_id,
        org_id,
        acct_actor,
        admin_actor,
        acct_ses,
        admin_ses,
        pod_id,
        worm_path,
        worm_key_path,
        mandates_path,
        pg_cfg,
        now_secs: now_utc_secs(),
        _files: files,
        _cluster: pg,
    })
}
