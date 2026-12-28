use super::*;

pub(super) async fn check() -> Result<(), String> {
    // --- 0. Shipped Odyssey & Compose config contract checks (Blocker 4 & Major 2) ---
    assert!(
        ODYSSEY_CONF.contains("database \"aifina_pod_0001_ro\"")
            && ODYSSEY_CONF.contains("storage_db \"aifina_pod_0001\""),
        "odyssey.conf RO route must map virtual aifina_pod_0001_ro to physical storage_db aifina_pod_0001"
    );
    assert!(
        ODYSSEY_CONF.contains("password \"__AIFINA_RUNTIME_PASSWORD__\"")
            && ODYSSEY_CONF.contains("password \"__AIFINA_WORKER_PASSWORD__\""),
        "odyssey.conf must use fail-closed runtime-rendered credential placeholders"
    );
    assert!(
        COMPOSE_YML.contains("ghcr.io/yandex/odyssey:latest")
            && COMPOSE_YML.contains("start-odyssey.sh"),
        "docker-compose must use official ghcr.io/yandex/odyssey image and start-odyssey.sh renderer"
    );
    assert!(
        !COMPOSE_YML.contains(":-aifina_bootstrap_local")
            && !COMPOSE_YML.contains(":-aifina_replicator_dev"),
        "docker-compose must not contain repository-known default passwords"
    );
    for exposed_port in [
        "\"54320:5432\"",
        "\"5432:5432\"",
        "\"5433:5432\"",
        "\"6432:6432\"",
    ] {
        assert!(
            !COMPOSE_YML.contains(exposed_port),
            "docker-compose must bind {exposed_port} strictly to 127.0.0.1"
        );
    }

    // --- 0b. Fail-closed constructor & binary UUID checks ---
    assert!(
        PrefixedUlid::parse("01933b4a-7f10-7000-8000-000000000001").is_err(),
        "raw UUIDv7 without prefix must be rejected"
    );
    assert!(
        PrefixedUlid::parse("org_01933b4a-7f10-7000-8000-000000000001").is_err(),
        "hyphens/UUIDv7 body must be rejected as prefixed ULID"
    );
    let binary_uuid_bytes = [0x01u8; 16];
    let binary_lossy = String::from_utf8_lossy(&binary_uuid_bytes);
    assert!(
        PrefixedUlid::parse(&binary_lossy).is_err(),
        "raw 16-byte binary UUIDv7 must be rejected"
    );

    let unreachable_res = ApiState::new_production_pg(
        ApiConfig::default(),
        PgServerConfig {
            payroll_egress_config_path: None,
            cp_dsn: "postgres://aifina_cp_runtime:bad@127.0.0.1:1/nonexistent".to_owned(),
            cp_entitlement_applier_dsn: None,
            oidc: Default::default(),
            default_pod_id: None,
            default_pod_rw_dsn: None,
            default_pod_ro_dsn: None,
            default_pod_worker_dsn: None,
            default_pod_migrator_dsn: None,
            pii_retention_keyring_path: None,
            pii_db_data_dir: None,
            pii_worm_history_path: None,
            pii_worm_signing_key_path: None,
            pii_operator: None,
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: None,
            cp_authority_key_id: None,
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: None,
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: None,
            axlic_issuer_key_id: None,
            tariffler_verifying_keys_path: None,
            partner_assertion_signing_key_path: None,
            partner_assertion_key_id: None,
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        unreachable_res.is_err(),
        "ApiState::new_production_pg must fail closed on unreachable PG control plane"
    );

    let mig_forbidden_flag = !false;
    let mig_res = ApiState::new_production_pg(
        ApiConfig {
            enable_migrations: mig_forbidden_flag,
            ..ApiConfig::default()
        },
        PgServerConfig {
            payroll_egress_config_path: None,
            cp_dsn: "postgres://aifina_cp_runtime:bad@127.0.0.1:5432/db".to_owned(),
            cp_entitlement_applier_dsn: None,
            oidc: Default::default(),
            default_pod_id: None,
            default_pod_rw_dsn: None,
            default_pod_ro_dsn: None,
            default_pod_worker_dsn: None,
            default_pod_migrator_dsn: None,
            pii_retention_keyring_path: None,
            pii_db_data_dir: None,
            pii_worm_history_path: None,
            pii_worm_signing_key_path: None,
            pii_operator: None,
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: None,
            cp_authority_key_id: None,
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: None,
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: None,
            axlic_issuer_key_id: None,
            tariffler_verifying_keys_path: None,
            partner_assertion_signing_key_path: None,
            partner_assertion_key_id: None,
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        },
        CancellationToken::new(),
    )
    .await;
    match mig_res {
        Err(prob) => assert_eq!(prob.code, "aifina.infra.migrations_forbidden"),
        Ok(_) => return Err("ApiState::new_production_pg must reject migrations".to_owned()),
    }

    Ok(())
}
