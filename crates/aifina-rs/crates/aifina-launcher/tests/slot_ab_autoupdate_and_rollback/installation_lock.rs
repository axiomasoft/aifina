use super::*;

#[tokio::test]
async fn b4_exclusive_lock_held_across_migration_and_plaintext_wal_truncate_rollback()
-> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("b4_lock_and_wal")?;
    let db_path = state_dir.join("plain.sqlite");
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    let mut shm_os = db_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    let shm_path = PathBuf::from(shm_os);

    // Create a plaintext SQLite WAL DB with row 2 committed strictly in `-wal`.
    {
        let conn =
            aifina_store_sqlite::rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT NOT NULL) STRICT;
             INSERT INTO items VALUES (1, 'base-row');
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .map_err(|e| e.to_string())?;
        let reader = aifina_store_sqlite::rusqlite::Connection::open_with_flags(
            &db_path,
            aifina_store_sqlite::rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|e| e.to_string())?;
        reader
            .execute_batch("BEGIN DEFERRED; SELECT count(*) FROM items;")
            .map_err(|e| e.to_string())?;
        conn.execute_batch("INSERT INTO items VALUES (2, 'wal-only-row');")
            .map_err(|e| e.to_string())?;
        let raw_db = fs::read(&db_path).map_err(|e| e.to_string())?;
        let raw_wal = fs::read(&wal_path).map_err(|e| e.to_string())?;
        drop(conn);
        drop(reader);
        fs::write(&db_path, &raw_db).map_err(|e| e.to_string())?;
        fs::write(&wal_path, &raw_wal).map_err(|e| e.to_string())?;
    }

    let coord = SlotAbCoordinator::new(
        &state_dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(5),
    );
    coord
        .initialize_baseline("1.0.0")
        .map_err(|e| e.to_string())?;

    let started_flag = state_dir.join("mig_started");
    let release_flag = state_dir.join("mig_release");
    let script = format!(
        "#!/bin/sh
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'started' > '{}'
i=0
while [ ! -f '{}' ] && [ $i -lt 200 ]; do
  sleep 0.02
  i=$((i + 1))
done
printf 'CORRUPTED_BY_MIGRATION' > \"$DB\"
printf 'CORRUPTED_WAL' > \"${{DB}}-wal\"
exit 1
",
        started_flag.display(),
        release_flag.display(),
    );
    let aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (script.as_bytes(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "b4_lock_repo",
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
        &state_dir.join("staging_b4.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;

    let state_dir_bg = state_dir.clone();
    let db_path_bg = db_path.clone();
    let verified_bg = verified.clone();
    let handle = std::thread::spawn(move || {
        let c = SlotAbCoordinator::new(
            &state_dir_bg,
            LauncherUpdateMode::SelfManagedSlots,
            Duration::from_secs(5),
        );
        c.apply_verified_bundle(&verified_bg, &db_path_bg, "aifina-app", 0)
    });

    // Wait until candidate migrator is actively running.
    let deadline = Instant::now() + Duration::from_secs(4);
    while !started_flag.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(started_flag.exists(), "migrator should have started");

    // While migrator is running, external writer lock acquisition MUST fail with LockContention!
    let lock_attempt = StorageSafetyGate::check(&db_path, true);
    assert!(
        matches!(
            lock_attempt,
            Err(aifina_store_sqlite::storage_safety_gate::StorageSafetyError::LockContention(_))
        ),
        "B4 invariant: exclusive DB lock MUST stay held across snapshot + trial + migration, got {lock_attempt:?}"
    );

    // Let migrator fail and trigger rollback.
    fs::write(&release_flag, b"go").map_err(|e| e.to_string())?;
    let mig_res = handle
        .join()
        .map_err(|_| "worker thread panicked".to_owned())?;
    assert!(matches!(mig_res, Err(LauncherError::MigrationFailed(_))));

    // After rollback, lock is released, `-wal`/`-shm` are absent, and WAL-only row 2 is intact!
    assert!(!wal_path.exists());
    assert!(!shm_path.exists());
    let _post_lock = StorageSafetyGate::check(&db_path, true).map_err(|e| e.to_string())?;
    let conn =
        aifina_store_sqlite::rusqlite::Connection::open(&db_path).map_err(|e| e.to_string())?;
    let row2: String = conn
        .query_row("SELECT val FROM items WHERE id = 2;", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(row2, "wal-only-row");

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}

#[tokio::test]
async fn m1_tuf_trust_store_is_single_atomic_file_across_root_rotation() -> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (b"#!/bin/sh\nexit 0\n".as_slice(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "m1_single_file_trust",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: true,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(6),
            target_rel_path: "aifina-1.1.0.aup",
            target_version: "1.1.0",
            target_bytes: &aup,
            override_target_length: None,
        },
    )?;

    let state_dir = temp_dir("m1_trust_state")?;
    let store = TufTrustStore::new(&state_dir);
    let s1 = store
        .pin_initial_root(&fx.embedded_root_bytes)
        .map_err(|e| e.to_string())?;
    assert_eq!(s1.pinned_root_version, 1);

    // M1: Only ONE trust file (`tuf_state.jcs.json`) may exist (no split `tuf_pinned_root.json`).
    assert!(!state_dir.join("tuf_pinned_root.json").exists());
    let entries_v1: Vec<String> = fs::read_dir(&state_dir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries_v1, vec!["tuf_state.jcs.json".to_owned()]);

    // Rotate root v1 -> v2 atomically in-place.
    let (pinned_v1, _) = store.load_pinned().map_err(|e| e.to_string())?;
    let verified = verify_and_fetch_aup(
        &pinned_v1,
        dir_url(&fx.metadata_dir)?,
        dir_url(&fx.targets_dir)?,
        "aifina-1.1.0.aup",
        &v100,
        &v110,
        &fx.root_dir.join("staging_m1.aup"),
        online_mode,
    )
    .await
    .map_err(|e| e.to_string())?;
    let s2 = store
        .record_verified_bundle(&verified)
        .map_err(|e| e.to_string())?;
    assert_eq!(s2.pinned_root_version, 2);
    assert!(!state_dir.join("tuf_pinned_root.json").exists());

    let (pinned_v2, loaded_s2) = store.load_pinned().map_err(|e| e.to_string())?;
    assert_eq!(loaded_s2.pinned_root_version, 2);
    assert_eq!(
        hex::encode(Sha256::digest(&pinned_v2)),
        loaded_s2.pinned_root_sha256_hex
    );

    // Tampering with embedded pinnedRootJson inside tuf_state.jcs.json MUST fail closed!
    let raw = fs::read_to_string(store.state_path()).map_err(|e| e.to_string())?;
    let tampered = raw.replacen("\\\"version\\\":2", "\\\"version\\\":1", 1);
    assert_ne!(
        tampered, raw,
        "tamper replacement must modify tuf_state.jcs.json"
    );
    fs::write(store.state_path(), tampered).map_err(|e| e.to_string())?;
    assert!(matches!(
        store.load_pinned(),
        Err(TufVerifyError::RootPolicyRejected(_))
    ));

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}
