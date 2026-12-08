use super::*;

#[tokio::test]
async fn slot_ab_409_busy_migration_fail_and_15s_watchdog_rollback() -> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let v120 = semver::Version::parse("1.2.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("slot_neg")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"good-v1.0.0-db").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_millis(350),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    // (a) `409 Busy`: active commands OR active `.aifina.lock` blocks update before touching slots.
    let failing_mig_script = b"#!/bin/sh
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'CORRUPTED_PARTIAL_MIGRATION' > \"$DB\"
exit 1
";
    let fail_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (failing_mig_script.as_slice(), 0o755),
    )]))?;
    let fx_fail = build_tuf_repo(
        "fail_mig",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &fail_aup,
            override_target_length: None,
        },
    )?;
    let verified_fail = verify_and_fetch_aup(
        &fx_fail.embedded_root_bytes,
        dir_url(&fx_fail.metadata_dir)?,
        dir_url(&fx_fail.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &state_dir.join("staging_fail.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Active command -> 409 Busy.
    let busy_cmd = coord.apply_verified_bundle(&verified_fail, &db_path, "aifina-app", 1);
    assert!(matches!(busy_cmd, Err(LauncherError::CoreBusy(_))));

    // Active DB `.aifina.lock` -> 409 Busy.
    {
        let _lock = StorageSafetyGate::check(&db_path, true).map_err(|e| e.to_string())?;
        let busy_lock = coord.apply_verified_bundle(&verified_fail, &db_path, "aifina-app", 0);
        assert!(matches!(busy_lock, Err(LauncherError::CoreBusy(_))));
    }

    // (b) Migration failure -> rolls back BOTH Slot A AND DB contents!
    let mig_res = coord.apply_verified_bundle(&verified_fail, &db_path, "aifina-app", 0);
    assert!(matches!(mig_res, Err(LauncherError::MigrationFailed(_))));
    assert_eq!(
        fs::read(&db_path).map_err(|e| e.to_string())?,
        b"good-v1.0.0-db",
        "DB MUST be restored from pre-migration backup on migration failure"
    );
    let after_fail = load_slot_state(&coord.state_file_path()).map_err(|e| e.to_string())?;
    assert_eq!(after_fail.active_slot, SlotId::SlotA);
    assert_eq!(after_fail.active_version, "1.0.0");

    // (c) Watchdog hang (`sleep 60`) -> forceful SIGKILL within watchdog timeout, after 2 attempts
    // adds `1.2.0` to `quarantine_versions`, rolls back Slot A & DB!
    let hang_script = b"#!/bin/sh
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'DIRTY_BEFORE_HANG' > \"$DB\"
sleep 60
";
    let hang_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (hang_script.as_slice(), 0o755),
    )]))?;
    let fx_hang = build_tuf_repo(
        "hang_wd",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.2.0.aup",
            target_version: "1.2.0",
            target_bytes: &hang_aup,
            override_target_length: None,
        },
    )?;
    let verified_hang = verify_and_fetch_aup(
        &fx_hang.embedded_root_bytes,
        dir_url(&fx_hang.metadata_dir)?,
        dir_url(&fx_hang.targets_dir)?,
        "aifina-1.2.0.aup",
        &v100,
        &v120,
        &state_dir.join("staging_hang.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    for attempt in 1..=2 {
        let t0 = Instant::now();
        let wd_res = coord.apply_verified_bundle(&verified_hang, &db_path, "aifina-app", 0);
        let elapsed = t0.elapsed();
        assert!(
            matches!(wd_res, Err(LauncherError::WatchdogTimeout(_))),
            "attempt {attempt}: expected WatchdogTimeout, got {wd_res:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "watchdog must kill hanging process promptly without blocking"
        );
        assert_eq!(
            fs::read(&db_path).map_err(|e| e.to_string())?,
            b"good-v1.0.0-db",
            "DB must be restored after watchdog kill"
        );
    }

    let quarantined_state = load_slot_state(&coord.state_file_path()).map_err(|e| e.to_string())?;
    assert_eq!(quarantined_state.active_slot, SlotId::SlotA);
    assert!(quarantined_state.quarantine_versions.contains("1.2.0"));

    // 3rd attempt on quarantined version MUST fail immediately with VersionQuarantined.
    let q_res = coord.apply_verified_bundle(&verified_hang, &db_path, "aifina-app", 0);
    assert!(matches!(q_res, Err(LauncherError::VersionQuarantined(_))));

    // (d) Astra Linux ZPS `update_mode = "managed"` -> ManagedOsPackage -> ZERO slot writes!
    let policy_path = state_dir.join("policy.toml");
    fs::write(&policy_path, "update_mode = \"managed\"\n").map_err(|e| e.to_string())?;
    let detected = detect_update_mode(Some(&policy_path));
    assert_eq!(detected, LauncherUpdateMode::ManagedOsPackage);

    let managed_dir = temp_dir("managed_zps")?;
    let managed_coord = SlotAbCoordinator::new(&managed_dir, detected, Duration::from_secs(5));
    let managed_res =
        managed_coord.apply_verified_bundle(&verified_fail, &db_path, "aifina-app", 0);
    assert!(matches!(managed_res, Err(LauncherError::ManagedOsPackage)));
    assert!(
        !managed_dir.join("slots").exists(),
        "ManagedOsPackage mode MUST write zero files to slots"
    );

    let _ = fs::remove_dir_all(&fx_fail.root_dir);
    let _ = fs::remove_dir_all(&fx_hang.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    let _ = fs::remove_dir_all(&managed_dir);
    Ok(())
}

#[tokio::test]
async fn candidate_binary_path_escape_rejected_before_execution() -> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("bin_escape")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"baseline").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    // Create a hostile executable OUTSIDE the slot that writes a marker file if executed.
    let marker = state_dir.join("PWNED_OUTSIDE_SLOT");
    let outside_bin = state_dir.join("outside_evil.sh");
    fs::write(
        &outside_bin,
        format!("#!/bin/sh\necho pwned > '{}'\nexit 0\n", marker.display()),
    )
    .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&outside_bin, fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }

    let aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (b"#!/bin/sh\nexit 0\n".as_slice(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "bin_escape_repo",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &aup,
            override_target_length: None,
        },
    )?;
    let verified = verify_and_fetch_aup(
        &fx.embedded_root_bytes,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &state_dir.join("staging.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Absolute path, parent traversal, and non-bundle path MUST all be rejected fail-closed.
    for bad_path in [
        outside_bin.to_string_lossy().as_ref(),
        "../../outside_evil.sh",
        "./aifina-app",
        "nonexistent-not-in-bundle",
    ] {
        let res = coord.apply_verified_bundle(&verified, &db_path, bad_path, 0);
        assert!(
            matches!(res, Err(LauncherError::InvalidCandidateBinaryPath(_))),
            "expected InvalidCandidateBinaryPath for '{bad_path}', got {res:?}"
        );
    }
    assert!(
        !marker.exists(),
        "outside executable MUST NEVER be executed"
    );

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}
