use super::*;

#[tokio::test]
async fn stale_cloned_db_opens_read_only_without_writing_and_rejects_dispatch_with_423()
-> Result<(), String> {
    init_bridge();
    let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "aifina_p16_bridge_clone_{}_{}",
        std::process::id(),
        n
    ));
    let dir = root.join("app_data");
    let seal_dir = root.join("external_seal");
    let stale_backup = root.join("stale_db_snapshot.aifina");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
    let lic_sk = write_test_axlic_keys(&dir)?;

    // 1. Initialize core and commit command #1 (`effect_seq = 1`), then cleanly shut down.
    let init = initialize_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        "CloneGuardMasterPass#2026!".to_owned(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    activate_test_axlic(&init.core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;
    let r1 = dispatch_command(
        &init.core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            idempotency_key: "idem_clone_0000000000000001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: Some(0),
            actor_proof: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(!r1.idempotency_replayed);
    let _ = shutdown_graceful(&init.core, 2500)
        .await
        .map_err(|e| e.to_string())?;

    // Save snapshot of DB at `effect_seq = 1` (stale copy).
    let db_path = dir.join("standalone.aifina");
    std::fs::copy(&db_path, &stale_backup).map_err(|e| e.to_string())?;

    // 2. Reopen and commit command #2 (`effect_seq = 2`, advancing external `seal.jcs` to 2).
    let live2 = open_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        KeystoreUnlockCredential::os_vault(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let _r2 = dispatch_command(
        &live2,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
            idempotency_key: "idem_clone_0000000000000002".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Production")?,
            expected_version: Some(1),
            actor_proof: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    let _ = shutdown_graceful(&live2, 2500)
        .await
        .map_err(|e| e.to_string())?;

    // 3. Restore the stale DB (`effect_seq = 1`) beside the newer `seal.jcs` (`effect_seq = 2`)!
    std::fs::copy(&stale_backup, &db_path).map_err(|e| e.to_string())?;
    let stale_bytes_before = std::fs::read(&db_path).map_err(|e| e.to_string())?;

    // 4. Open stale DB: MUST NOT write to DB on open and MUST enter `CLONED_INSTANCE_READ_ONLY`!
    let cloned = open_local_core(
        dir.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        KeystoreUnlockCredential::os_vault(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(authority_write_mode(&cloned), "CLONED_INSTANCE_READ_ONLY");

    // Reads (e.g. fetch_ui_schema_v2) still work in read-only mode.
    let schema = fetch_ui_schema_v2(&cloned, "ledger.manual_memo".to_owned())
        .await
        .map_err(|e| e.to_string())?;
    assert!(schema.contains("aifina.ui/v2"));

    // Writes (dispatch_command AND store_attachment_bytes) MUST fail with HTTP 423 Locked!
    let write_err = dispatch_command(
        &cloned,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W3".to_owned(),
            idempotency_key: "idem_clone_0000000000000003".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Administration")?,
            expected_version: Some(1),
            actor_proof: None,
        },
    )
    .await
    .err()
    .ok_or_else(|| "expected 423 on cloned DB write".to_owned())?;
    assert_eq!(write_err.status, 423);
    assert_eq!(write_err.code, "axioma.storage.cloned_instance_read_only");

    let cas_err = store_attachment_bytes(
        &cloned,
        b"blocked".to_vec(),
        "application/octet-stream".to_owned(),
        "idem_cas_clone_0000000000001".to_owned(),
    )
    .await
    .err()
    .ok_or_else(|| "expected 423 on cloned DB CAS write".to_owned())?;
    assert_eq!(cas_err.status, 423);

    let _ = shutdown_graceful(&cloned, 2500).await;
    let stale_bytes_after = std::fs::read(&db_path).map_err(|e| e.to_string())?;
    assert_eq!(
        stale_bytes_before, stale_bytes_after,
        "opening & rejecting writes on a cloned/stale DB MUST NOT mutate a single byte of the DB"
    );

    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn write_ahead_seal_prevents_unsealed_sqlite_commit_on_seal_failure() -> Result<(), String> {
    init_bridge();
    let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "aifina_p16_bridge_b2_wal_seal_{}_{}",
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
        "WriteAheadSealPass#2026!".to_owned(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    activate_test_axlic(&init.core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;

    // Commit command #1 cleanly -> both seal.jcs and SQLite advance to effect_seq=1.
    let r1 = dispatch_command(
        &init.core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            idempotency_key: "idem_b2_seal_0000000000000001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: Some(0),
            actor_proof: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(!r1.idempotency_replayed);

    {
        let seal = seal_dir.join("seal.jcs");
        let saved = seal_dir.join("saved-seal.jcs");
        std::fs::rename(&seal, &saved).map_err(|e| e.to_string())?;
        std::fs::create_dir(&seal).map_err(|e| e.to_string())?;

        let failed_cmd2 = CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
            idempotency_key: "idem_b2_seal_0000000000000002".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Production")?,
            expected_version: Some(1),
            actor_proof: None,
        };
        let err = dispatch_command(&init.core, failed_cmd2.clone())
            .await
            .err()
            .ok_or_else(|| "expected seal write failure".to_owned())?;
        assert_eq!(err.code, "aifina.storage.authority_seal_update_failed");

        std::fs::remove_dir(&seal).map_err(|e| e.to_string())?;
        std::fs::rename(&saved, &seal).map_err(|e| e.to_string())?;
        let _ = shutdown_graceful(&init.core, 2500)
            .await
            .map_err(|e| e.to_string())?;

        // Reopen: SQLite MUST NOT have committed command #2 (no unsealed commit!).
        let reopened = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            KeystoreUnlockCredential::os_vault(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(authority_write_mode(&reopened), "ACTIVE_WRITER");

        let r2 = dispatch_command(&reopened, failed_cmd2)
            .await
            .map_err(|e| e.to_string())?;
        assert!(
            !r2.idempotency_replayed,
            "command #2 must NOT have been committed to SQLite when write-ahead seal.jcs failed"
        );
        let _ = shutdown_graceful(&reopened, 2500).await;
    }

    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn bootstrap_regression_refuses_to_overwrite_existing_authority_anchor_in_shared_seal_dir()
-> Result<(), String> {
    init_bridge();
    let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "aifina_p16_bridge_bootstrap_guard_{}_{}",
        std::process::id(),
        n
    ));
    let dir1 = root.join("app_data_1");
    let dir2 = root.join("app_data_2");
    let seal_dir = root.join("shared_external_seal");
    std::fs::create_dir_all(&dir1).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir2).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
    let lic_sk1 = write_test_axlic_keys(&dir1)?;
    let _lic_sk2 = write_test_axlic_keys(&dir2)?;

    // 1. Initialize DB #1 with `seal_dir`, commit a command, and shut down.
    let init1 = initialize_local_core(
        dir1.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        "FirstDbMasterPass#2026!".to_owned(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    activate_test_axlic(&init1.core, &lic_sk1, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;
    let _ = dispatch_command(
        &init1.core,
        CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            idempotency_key: "idem_boot_000000000000000001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "org.direction.create".to_owned(),
            payload_jcs: direction_payload("Operations")?,
            expected_version: Some(0),
            actor_proof: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    let _ = shutdown_graceful(&init1.core, 2500)
        .await
        .map_err(|e| e.to_string())?;

    let seal_before = std::fs::read(seal_dir.join("seal.jcs")).map_err(|e| e.to_string())?;
    let key_before = std::fs::read(seal_dir.join("authority.key")).map_err(|e| e.to_string())?;

    // 2. Initializing a second DB in `dir2` pointing to the SAME `seal_dir` MUST fail closed!
    let err = initialize_local_core(
        dir2.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
        "in_memory_test".to_owned(),
        "SecondDbMasterPass#2026!".to_owned(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .err()
    .ok_or_else(|| "expected 409 when reusing an existing seal_dir".to_owned())?;
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.storage.authority_anchor_already_exists");

    // Existing seal.jcs and authority.key MUST be byte-for-byte untouched, and dir2 untouched.
    assert_eq!(
        std::fs::read(seal_dir.join("seal.jcs")).map_err(|e| e.to_string())?,
        seal_before
    );
    assert_eq!(
        std::fs::read(seal_dir.join("authority.key")).map_err(|e| e.to_string())?,
        key_before
    );
    assert!(!dir2.join("standalone.aifina").exists());
    assert!(!dir2.join("standalone.aifina.keystore").exists());

    // 3. Original DB #1 MUST still reopen cleanly in ACTIVE_WRITER mode!
    let reopened1 = open_local_core(
        dir1.to_string_lossy().into_owned(),
        "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        "in_memory_test".to_owned(),
        KeystoreUnlockCredential::os_vault(),
        seal_dir.to_string_lossy().into_owned(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(authority_write_mode(&reopened1), "ACTIVE_WRITER");

    let _ = shutdown_graceful(&reopened1, 2500).await;
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
