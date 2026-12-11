use super::*;

#[tokio::test]
async fn wal_uncheckpointed_rows_preserved_and_migration_wal_cleaned_on_rollback()
-> Result<(), String> {
    let v100 = semver::Version::parse("1.0.0").map_err(|e| e.to_string())?;
    let v110 = semver::Version::parse("1.1.0").map_err(|e| e.to_string())?;
    let online_mode = TufClockMode::Online {
        max_ttl_secs: MAX_ONLINE_TIMESTAMP_TTL_SECS,
    };

    let state_dir = temp_dir("wal_rollback")?;
    let db_path = state_dir.join("ledger.aifina");
    let dek = Zeroizing::new([0x3Cu8; 32]);

    // 1. Create a real encrypted sqlite3mc WAL database with rows committed ONLY in `-wal`
    // (by disabling auto-checkpoint and keeping a reader open while writing, then dropping both
    // without TRUNCATE checkpoint so committed frames remain in `-wal` or by writing after
    // disabling checkpoint on close via SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE / active WAL frames).
    // Even simpler: write rows in WAL mode, open a second RO connection so closing writer cannot
    // auto-checkpoint `-wal`, copy/snapshot state — or simulate an uncheckpointed crash WAL!
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    let mut shm_os = db_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    let shm_path = PathBuf::from(shm_os);

    {
        let (writer, _guard) = open_hardened_connection(
            &db_path,
            &dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        writer
            .execute_batch(
                "PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE ledger (id INTEGER PRIMARY KEY, memo TEXT NOT NULL) STRICT;
                 INSERT INTO ledger VALUES (1, 'baseline-checkpointed-row');
                 PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .map_err(|e| e.to_string())?;

        // Open a read-only connection that holds a snapshot so subsequent writes stay in `-wal`!
        let (reader, _) = open_hardened_connection(
            &db_path,
            &dek,
            true,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        reader
            .execute_batch("BEGIN DEFERRED; SELECT count(*) FROM ledger;")
            .map_err(|e| e.to_string())?;

        // Commit row 2 into `-wal` while `reader` prevents checkpointing into main `.aifina`!
        writer
            .execute_batch("INSERT INTO ledger VALUES (2, 'committed-only-in-wal');")
            .map_err(|e| e.to_string())?;
        assert!(wal_path.exists(), "expected live -wal file with row 2");
        assert!(
            fs::metadata(&wal_path).map_err(|e| e.to_string())?.len() > 0,
            "expected non-empty -wal file"
        );

        // Save exact raw pre-migration DB + WAL bytes as they exist when reader/writer drop
        // without checkpointing (simulating crash/uncheckpointed WAL prior to update).
        let raw_db = fs::read(&db_path).map_err(|e| e.to_string())?;
        let raw_wal = fs::read(&wal_path).map_err(|e| e.to_string())?;
        drop(writer);
        drop(reader);
        // Restore exact uncheckpointed DB + WAL pair onto disk so row 2 resides STRICTLY in `-wal`.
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

    // Failing candidate migration corrupts main DB, overwrites `-wal` with garbage, and creates `-shm`.
    let corrupt_mig = b"#!/bin/sh
DB=\"\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --db) DB=\"$2\"; shift 2 ;;
    *) shift ;;
  esac
done
printf 'BROKEN_DB_MIGRATION' > \"$DB\"
printf 'BROKEN_WAL_MIGRATION' > \"${DB}-wal\"
printf 'BROKEN_SHM_MIGRATION' > \"${DB}-shm\"
exit 1
";
    let fail_aup = build_aup_zip(&BTreeMap::from([(
        "aifina-app",
        (corrupt_mig.as_slice(), 0o755),
    )]))?;
    let fx = build_tuf_repo(
        "wal_fail_repo",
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

    // Without DEK, an uncheckpointed encrypted `-wal` MUST be rejected fail-closed as CoreBusy
    // (never creating a split `(db, wal)` backup that could leave a mismatched pair on crash).
    let no_dek_err = coord.apply_verified_bundle(&verified, &db_path, "aifina-app", 0);
    assert!(
        matches!(no_dek_err, Err(LauncherError::CoreBusy(_))),
        "uncheckpointed encrypted -wal without DEK MUST fail-closed with CoreBusy, got {no_dek_err:?}"
    );
    assert!(
        wal_path.exists(),
        "CoreBusy rejection must leave original DB and -wal completely untouched"
    );

    // With DEK provided, launcher runs `PRAGMA wal_checkpoint(TRUNCATE)` under the exclusive lock,
    // creating a single self-contained snapshot (no companion `-wal` backup file needed).
    let mig_err = coord.apply_verified_bundle_with_checkpoint_dek(
        &verified,
        &db_path,
        "aifina-app",
        0,
        Some(&dek),
    );
    assert!(
        matches!(mig_err, Err(LauncherError::MigrationFailed(_))),
        "expected MigrationFailed, got {mig_err:?}"
    );
    assert!(
        !shm_path.exists(),
        "rollback MUST remove stale migration -shm sidecar"
    );
    assert!(
        !wal_path.exists(),
        "rollback from self-contained WAL-truncated snapshot MUST leave ZERO stale -wal sidecar"
    );

    // Reopen restored encrypted sqlite3mc DB: BOTH row 1 and WAL-only row 2 MUST be intact!
    {
        let (reopened, _guard) = open_hardened_connection(
            &db_path,
            &dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        let ic: String = reopened
            .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(ic, "ok");
        let row2: String = reopened
            .query_row("SELECT memo FROM ledger WHERE id = 2;", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(
            row2, "committed-only-in-wal",
            "committed row stored only in -wal MUST survive failed migration rollback"
        );
        // Checkpoint cleanly so no `-wal` exists prior to case 2.
        reopened
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| e.to_string())?;
    }
    let _ = fs::remove_file(&wal_path);
    let _ = fs::remove_file(&shm_path);

    // Case 2: Pre-migration DB has NO `-wal`, failed migration creates `-wal` + `-shm` -> rollback
    // MUST remove the migration `-wal` and `-shm` so no stray WAL stays beside restored DB!
    let mig_err2 = coord.apply_verified_bundle(&verified, &db_path, "aifina-app", 0);
    assert!(matches!(mig_err2, Err(LauncherError::MigrationFailed(_))));
    assert!(
        !wal_path.exists(),
        "rollback MUST delete migration-created -wal when pre-migration DB had no -wal"
    );
    assert!(
        !shm_path.exists(),
        "rollback MUST delete migration-created -shm"
    );

    let _ = fs::remove_dir_all(&fx.root_dir);
    let _ = fs::remove_dir_all(&state_dir);
    Ok(())
}
