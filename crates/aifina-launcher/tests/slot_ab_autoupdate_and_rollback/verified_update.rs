use super::*;

#[tokio::test]
async fn tuf_4role_valid_upgrade_v100_to_v110() -> Result<(), String> {
    let script = b"#!/bin/sh
set -e
PIPE=\"\"
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --health-pipe) PIPE=\"$2\"; shift 2 ;;
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'migrated-v1.1.0' > \"$DB\"
printf 'HEALTH_OK' > \"$PIPE\"
exit 0
";
    let aup_bytes = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (script.as_slice(), 0o755),
    )]))?;

    let fixture = build_tuf_repo(
        "valid_upgrade",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: true,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(12),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &aup_bytes,
            override_target_length: None,
        },
    )?;

    let state_dir = temp_dir("state_valid")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"baseline-v1.0.0").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    let init = coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;
    assert_eq!(init.active_slot, SlotId::SlotA);

    // Execute real compiled `aifina-launcher` CLI binary end-to-end:
    // 1. Pin initial trust root ONCE via `init-trust`.
    let launcher_bin = env!("CARGO_BIN_EXE_aifina-launcher");
    let init_trust_out = Command::new(launcher_bin)
        .args([
            "init-trust",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8 state_dir")?,
            "--root-json",
            fixture
                .embedded_root_path
                .to_str()
                .ok_or("non-utf8 root_json")?,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        init_trust_out.status.success(),
        "init-trust failed: stderr={}",
        String::from_utf8_lossy(&init_trust_out.stderr)
    );

    // Second `init-trust` MUST fail-closed (cannot replace pinned root).
    let reinit_out = Command::new(launcher_bin)
        .args([
            "init-trust",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8 state_dir")?,
            "--root-json",
            fixture
                .embedded_root_path
                .to_str()
                .ok_or("non-utf8 root_json")?,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        !reinit_out.status.success(),
        "re-pinning trust root must fail-closed"
    );

    // Supplying `--root-json` to `apply-update` MUST be rejected fail-closed.
    let override_out = Command::new(launcher_bin)
        .args([
            "apply-update",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8 state_dir")?,
            "--root-json",
            fixture
                .embedded_root_path
                .to_str()
                .ok_or("non-utf8 root_json")?,
            "--metadata-url",
            dir_url(&fixture.metadata_dir)?.as_str(),
            "--targets-url",
            dir_url(&fixture.targets_dir)?.as_str(),
            "--target",
            "aifina-1.1.0.aup",
            "--candidate-version",
            "1.1.0",
            "--db",
            db_path.to_str().ok_or("non-utf8 db_path")?,
            "--candidate-bin",
            "aifina-app",
            "--watchdog-ms",
            "5000",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        !override_out.status.success(),
        "apply-update MUST reject CLI --root-json override"
    );

    // 2. Apply update strictly against pinned trust root (which rotates v1 -> v2).
    let output = Command::new(launcher_bin)
        .args([
            "apply-update",
            "--state-dir",
            state_dir.to_str().ok_or("non-utf8 state_dir")?,
            "--metadata-url",
            dir_url(&fixture.metadata_dir)?.as_str(),
            "--targets-url",
            dir_url(&fixture.targets_dir)?.as_str(),
            "--target",
            "aifina-1.1.0.aup",
            "--candidate-version",
            "1.1.0",
            "--db",
            db_path.to_str().ok_or("non-utf8 db_path")?,
            "--candidate-bin",
            "aifina-app",
            "--watchdog-ms",
            "5000",
        ])
        .output()
        .map_err(|e| e.to_string())?;

    assert!(
        output.status.success(),
        "aifina-launcher CLI failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Verify rotated root v2 and timestamp version were persisted across invocations!
    let (_pinned_bytes, persisted_trust) = TufTrustStore::new(&state_dir)
        .load_pinned()
        .map_err(|e| e.to_string())?;
    assert_eq!(persisted_trust.pinned_root_version, 2);
    assert_eq!(persisted_trust.last_seen_timestamp_version, 1);
    assert_eq!(
        persisted_trust.last_verified_target_version.as_deref(),
        Some("1.1.0")
    );

    let final_state = load_slot_state(&coord.state_file_path()).map_err(|e| e.to_string())?;
    assert_eq!(final_state.active_slot, SlotId::SlotB);
    assert_eq!(final_state.active_version, "1.1.0");
    assert_eq!(final_state.trial_attempts, 0);
    assert!(final_state.pre_migration_backup_path.is_some());
    assert_eq!(
        fs::read(&db_path).map_err(|e| e.to_string())?,
        b"migrated-v1.1.0"
    );

    let _ = fs::remove_dir_all(&fixture.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}
