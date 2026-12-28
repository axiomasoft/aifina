use super::*;

#[tokio::test]
async fn idempotency_replay_checks_expected_version_across_restarts() -> Result<(), String> {
    init_bridge();
    let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "aifina_p16_bridge_m3_expver_{}_{}",
        std::process::id(),
        n
    ));
    let dir = root.join("app_data");
    let seal_dir = root.join("external_seal");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
    let lic_sk = write_test_axlic_keys(&dir)?;

    let init = initialize_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        "ExpectedVerMasterPass#2026!".to_owned(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    activate_test_axlic(&init.core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;

    let base_env = CommandEnvelopeDto {
        cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        idempotency_key: "idem_m3_ver_0000000000000001".to_owned(),
        org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        command_type: "org.direction.create".to_owned(),
        payload_jcs: direction_payload("Operations")?,
        expected_version: Some(0),
        actor_proof: None,
    };
    let r1 = dispatch_command(&init.core, base_env.clone())
        .await
        .map_err(|e| e.to_string())?;
    assert!(!r1.idempotency_replayed);
    assert_eq!(r1.new_version, 1);

    // Same key, command, payload, and expected_version -> clean replay.
    let r_same = dispatch_command(&init.core, base_env.clone())
        .await
        .map_err(|e| e.to_string())?;
    assert!(r_same.idempotency_replayed);
    assert_eq!(r_same.new_version, 1);

    // Same key, command, payload, DIFFERENT expected_version (Some(5)) -> HTTP 409 Conflict!
    let mut diff_ver = base_env.clone();
    diff_ver.expected_version = Some(5);
    let err_diff = dispatch_command(&init.core, diff_ver)
        .await
        .err()
        .ok_or_else(|| "expected 409 on different expected_version".to_owned())?;
    assert_eq!(err_diff.status, 409);
    assert_eq!(err_diff.code, "aifina.idempotency.payload_mismatch");

    // Same key, command, payload, None vs Some(0) -> HTTP 409 Conflict!
    let mut none_ver = base_env.clone();
    none_ver.expected_version = None;
    let err_none = dispatch_command(&init.core, none_ver)
        .await
        .err()
        .ok_or_else(|| "expected 409 on None vs Some(0) expected_version".to_owned())?;
    assert_eq!(err_none.status, 409);

    // A malformed payload must leave the idempotency key available for a valid command.
    let mut second = CommandEnvelopeDto {
        cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
        idempotency_key: "idem_direction_retry_00000000002".to_owned(),
        org_id: base_env.org_id.clone(),
        command_type: base_env.command_type.clone(),
        payload_jcs: "[1,2,3]".to_owned(),
        expected_version: Some(2),
        actor_proof: None,
    };
    let invalid = dispatch_command(&init.core, second.clone())
        .await
        .err()
        .ok_or("accepted a non-object direction")?;
    assert_eq!(invalid.code, "axioma.validation.invalid_payload");
    second.payload_jcs = direction_payload("Sales")?;
    let committed = dispatch_command(&init.core, second.clone())
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(committed.new_version, 3);
    assert!(!committed.idempotency_replayed);
    second.expected_version = Some(7);
    let conflict = dispatch_command(&init.core, second)
        .await
        .err()
        .ok_or("expected a version conflict")?;
    assert_eq!(
        (conflict.status, conflict.code.as_str()),
        (409, "aifina.idempotency.payload_mismatch")
    );

    // Verify persisted expected_version conflict check survives full restart!
    let _ = shutdown_graceful(&init.core, 2500)
        .await
        .map_err(|e| e.to_string())?;
    let reopened = open_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        KeystoreUnlockCredential::os_vault(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;

    let mut post_restart_diff = base_env;
    post_restart_diff.expected_version = Some(9);
    let post_err = dispatch_command(&reopened, post_restart_diff)
        .await
        .err()
        .ok_or_else(|| "expected 409 across restart".to_owned())?;
    assert_eq!(post_err.status, 409);

    let _ = shutdown_graceful(&reopened, 2500).await;
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn license_activation_and_clock_rollback_survive_native_restart() -> Result<(), String> {
    init_bridge();
    let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "aifina_p26_frb_parity_{}_{}",
        std::process::id(),
        n
    ));
    let dir = root.join("app_data");
    let seal_dir = root.join("external_seal");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
    let lic_sk = write_test_axlic_keys(&dir)?;

    let init = initialize_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        "FrbParityMasterPass#2026!".to_owned(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;

    // 1. Before activation: commercial dispatch returns 402!
    let unlic_err = dispatch_command(
        &init.core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P1".to_owned(),
            idempotency_key: "idem_p26_frb_prelic_00001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: Some(0),
            actor_proof: None,
        },
    )
    .await
    .err()
    .ok_or_else(|| "unlicensed SQLite command must fail 402".to_owned())?;
    assert_eq!(unlic_err.status, 402);

    // 2. Missing HumanActorProof on lic.envelope.override returns 403!
    let no_proof_err = dispatch_command(
        &init.core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P2".to_owned(),
            idempotency_key: "idem_p26_frb_noproof_0001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "lic.envelope.override".to_owned(),
            payload_jcs: r#"{"rawAxlicJson":"{}"}"#.to_owned(),
            expected_version: Some(0),
            actor_proof: None,
        },
    )
    .await
    .err()
    .ok_or_else(|| "missing proof must fail 403".to_owned())?;
    assert_eq!(no_proof_err.status, 403);

    // 3. Valid human activation unlocks commercial writes.
    activate_test_axlic(&init.core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;
    let r_ok = dispatch_command(
        &init.core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P3".to_owned(),
            idempotency_key: "idem_p26_frb_valid_000001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: Some(0),
            actor_proof: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(!r_ok.idempotency_replayed);

    // 4. Simulated clock rollback > 300s in SQLite lic_clock_anchor -> 403 TAMPER_FAIL_CLOSED
    //    surviving shutdown_graceful + open_local_core!
    let now_s = aifina_store_sqlite::licensing::SqliteEntitlementStore::now_epoch_secs();
    init.core
        .engine
        .test_set_clock_anchor_hwm(now_s + 600)
        .await?;
    let rb_err = dispatch_command(
        &init.core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P4".to_owned(),
            idempotency_key: "idem_p26_frb_rb_000000001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Production")?,
            expected_version: Some(1),
            actor_proof: None,
        },
    )
    .await
    .err()
    .ok_or_else(|| "rollback > 300s must fail 403".to_owned())?;
    assert_eq!(rb_err.status, 403);
    assert_eq!(rb_err.code, "aifina.license.clock_rollback_detected");

    let _ = shutdown_graceful(&init.core, 2500)
        .await
        .map_err(|e| e.to_string())?;
    let reopened = open_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        KeystoreUnlockCredential::os_vault(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let post_err = dispatch_command(
        &reopened,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P5".to_owned(),
            idempotency_key: "idem_p26_frb_post_rb_0001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Administration")?,
            expected_version: Some(1),
            actor_proof: None,
        },
    )
    .await
    .err()
    .ok_or_else(|| "TAMPER_FAIL_CLOSED must persist across restart".to_owned())?;
    assert_eq!(post_err.status, 403);
    let _ = shutdown_graceful(&reopened, 2500).await;
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
