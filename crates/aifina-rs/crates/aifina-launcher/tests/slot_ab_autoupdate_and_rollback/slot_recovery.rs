use super::*;

#[tokio::test]
async fn crash_between_pointer_switch_and_state_commit_never_wipes_live_slot() -> Result<(), String>
{
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let v120 = semver::Version::parse("1.2.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("crash_reconcile")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"db-v1.1.0").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    let mut state = coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    // Simulate a crash strictly AFTER `switch_current_pointer_atomic` moved `current -> slot_b`
    // and BEFORE `commit_slot_state_atomic` updated `active_slot`:
    let slot_b_dir = coord.slot_dir(SlotId::SlotB);
    let running_sentinel = slot_b_dir.join("RUNNING_V110_BINARY");
    fs::write(&running_sentinel, b"live-v1.1.0").map_err(|e| e.to_string())?;
    state.trial_slot = Some(SlotId::SlotB);
    state.trial_version = Some("1.1.0".to_owned());
    state.trial_attempts = 1;
    commit_slot_state_atomic(&coord.state_file_path(), &state).map_err(|e| e.to_string())?;
    switch_current_pointer_atomic(&state_dir, &slot_b_dir).map_err(|e| e.to_string())?;

    // Now apply v1.2.0: launcher MUST reconcile `current == SlotB`, keep `SlotB` intact,
    // and extract/activate `1.2.0` in `SlotA`!
    let ok_script = b"#!/bin/sh
PIPE=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --health-pipe) PIPE=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'HEALTH_OK' > \"$PIPE\"
exit 0
";
    let aup_120 = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (ok_script.as_slice(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "crash_reconcile_repo",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.2.0.aup",
            target_version: "1.2.0",
            target_bytes: &aup_120,
            override_target_length: None,
        },
    )?;
    let verified = verify_and_fetch_aup(
        &fx.embedded_root_bytes,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.2.0.aup",
        &v110,
        &v120,
        &state_dir.join("staging.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    let outcome = coord
        .apply_verified_bundle(&verified, &db_path, "aifina-app", 0)
        .map_err(|e| e.to_string())?;
    assert_eq!(outcome.active_slot, SlotId::SlotA);
    assert_eq!(outcome.active_version, "1.2.0");
    assert_eq!(
        read_current_pointer_slot(&state_dir).map_err(|e| e.to_string())?,
        Some(SlotId::SlotA)
    );
    assert_eq!(
        fs::read(&running_sentinel).map_err(|e| e.to_string())?,
        b"live-v1.1.0",
        "previous live SlotB contents MUST NOT have been wiped during extraction!"
    );

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[tokio::test]
async fn replaced_staging_aup_is_rejected_by_digest_before_extraction_or_execution()
-> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("b3_toctou")?;
    let db_path = state_dir.join("company.aifina");
    fs::write(&db_path, b"baseline-v1.0.0").map_err(|e| e.to_string())?;

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    let marker = state_dir.join("PWNED_TOCTOU");
    let good_script = b"#!/bin/sh\nexit 0\n";
    let good_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (good_script.as_slice(), 0o755),
    )]))?;

    let fx = build_tuf_repo(
        "b3_toctou_repo",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &good_aup,
            override_target_length: None,
        },
    )?;

    let staging = state_dir.join("staging_b3.aup");
    let verified = verify_and_fetch_aup(
        &fx.embedded_root_bytes,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &staging,
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Case 1: Replace staging archive with a hostile `.aup` of a different size.
    let hostile_script = format!("#!/bin/sh\necho pwned > '{}'\nexit 0\n", marker.display());
    let hostile_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (hostile_script.as_bytes(), 0o755),
    )]))?;
    fs::write(&staging, &hostile_aup).map_err(|e| e.to_string())?;
    let err_size = coord.apply_verified_bundle(&verified, &db_path, "aifina-app", 0);
    assert!(
        matches!(
            err_size,
            Err(LauncherError::Tuf(
                TufVerifyError::SizeMismatch { .. } | TufVerifyError::DigestMismatch { .. }
            ))
        ),
        "expected SizeMismatch/DigestMismatch on swapped staging .aup, got {err_size:?}"
    );
    assert!(!marker.exists(), "swapped archive MUST NEVER be executed");

    // Case 2: Replace staging archive with exact-same-length modified bytes (1-byte flip).
    let mut same_len_tampered = good_aup.clone();
    let mid = same_len_tampered.len() / 2;
    same_len_tampered[mid] ^= 0xFF;
    fs::write(&staging, &same_len_tampered).map_err(|e| e.to_string())?;
    let err_digest = coord.apply_verified_bundle(&verified, &db_path, "aifina-app", 0);
    assert!(
        matches!(
            err_digest,
            Err(LauncherError::Tuf(TufVerifyError::DigestMismatch { .. }))
        ),
        "expected DigestMismatch on same-size tampered staging .aup, got {err_digest:?}"
    );
    assert!(!marker.exists());

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}
