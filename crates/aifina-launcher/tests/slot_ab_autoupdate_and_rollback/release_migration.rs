use super::*;
use std::process::{Output, Stdio};

pub(super) const MANIFEST: &str = r#"{"dbSchema":{"minReaderVersion":"41","minWriterVersion":"42","supportsRollbackNMinus1":true},"minClientVersion":"1.0.0","protocols":{"atcpPack":">=2.0 <3.0","axlic":">=1.0 <2.0","irBundle":"axioma.ir.bundle.v2","uiSchema":"aifina.ui/v2","witPostingHook":"aifina:docs/doc-posting-hook@1.0.0"},"releaseVersion":"1.1.0","schemaVersion":"axioma.release_compat.v1"}"#;
const KEY: [u8; 32] = [77; 32];

pub(super) fn archive(script: &[u8], manifest: &str) -> Result<Vec<u8>, String> {
    let mut entries = BTreeMap::from([
        ("aifina-app", (script, 0o755)),
        (
            "aifina-parser-worker.exe",
            (b"signed worker".as_slice(), 0o755),
        ),
    ]);
    if !manifest.is_empty() {
        entries.insert("release-compatibility.json", (manifest.as_bytes(), 0o644));
    }
    build_aup_zip(&entries)
}

pub(super) fn run(cmd: &mut Command) -> Result<Output, String> {
    let mut child = cmd
        .env(
            "AIFINA_TEST_WORKER",
            std::env::current_exe().map_err(|e| e.to_string())?,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(&KEY)
        .map_err(|e| e.to_string())?;
    child.wait_with_output().map_err(|e| e.to_string())
}

pub(super) fn seed(path: &Path) -> Result<(), String> {
    let (db, _guard) = open_hardened_connection(
        path,
        &Zeroizing::new(KEY),
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    db.execute_batch(
        "PRAGMA user_version=42;
        CREATE TABLE notes(id INTEGER PRIMARY KEY, memo TEXT NOT NULL) STRICT;
        INSERT INTO notes VALUES(8, 'before upgrade');
        CREATE TABLE obsolete(blob BLOB);
        INSERT INTO obsolete VALUES(zeroblob(131072));
        DROP TABLE obsolete;",
    )
    .map_err(|e| e.to_string())
}

pub(super) fn assert_baseline(path: &Path) -> Result<(), String> {
    let (db, _) = open_hardened_connection(
        path,
        &Zeroizing::new(KEY),
        true,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let actual: (u32, String, String, u32, u32) = db
        .query_row(
            "SELECT user_version, memo, integrity_check, freelist_count,
        (SELECT count(*) FROM pragma_table_info('notes'))
        FROM pragma_user_version, notes, pragma_integrity_check, pragma_freelist_count WHERE id=8",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(actual, (42, "before upgrade".into(), "ok".into(), 0, 2));
    Ok(())
}

#[cfg(unix)]
fn launch(dir: &Path, script: &[u8], manifest: &str) -> Result<Output, String> {
    let aup = archive(script, manifest)?;
    let fx = build_tuf_repo(
        "release",
        &TufBuildOpts {
            root_threshold: 2,
            root_signer_count: 2,
            rotate_root_to_v2: false,
            timestamp_expires: Timestamp::now() + SignedDuration::from_hours(4),
            target_rel_path: "release.aup",
            target_version: "1.1.0",
            target_bytes: &aup,
            override_target_length: None,
        },
    )?;
    let binary = env!("CARGO_BIN_EXE_aifina-launcher");
    let pin = Command::new(binary)
        .args(["init-trust", "--state-dir"])
        .arg(dir)
        .arg("--root-json")
        .arg(&fx.embedded_root_path)
        .output()
        .map_err(|e| e.to_string())?;
    assert_eq!(pin.status.code(), Some(0));
    let out = run(Command::new(binary)
        .args(["apply-update", "--state-dir"])
        .arg(dir)
        .args([
            "--metadata-url",
            dir_url(&fx.metadata_dir)?.as_str(),
            "--targets-url",
            dir_url(&fx.targets_dir)?.as_str(),
            "--candidate-version",
            "1.1.0",
            "--target",
            "release.aup",
            "--db",
        ])
        .arg(dir.join("books.sqlite3mc")))?;
    fs::remove_dir_all(fx.root_dir).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(unix)]
#[test]
fn signed_trial_restores_vacuum_after_schema_upgrade() -> Result<(), Box<dyn std::error::Error>> {
    // The signed candidate runs this same test executable as its migration worker.
    // Update a sibling copy since the SDK keeps the trial file locked until self-test.
    if let Some(trial) = std::env::var_os("AIFINA_TEST_TRIAL_IMAGE") {
        let trial = PathBuf::from(trial);
        let next = trial.with_extension("next");
        fs::copy(&trial, &next)?;
        let (conn, lock) = open_hardened_connection(
            &next,
            &Zeroizing::new(KEY),
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )?;
        conn.execute_batch(
            "BEGIN IMMEDIATE; ALTER TABLE notes ADD COLUMN tag TEXT;
            UPDATE notes SET memo='trial', tag='v43'; PRAGMA user_version=43; COMMIT;",
        )?;
        drop((conn, lock));
        fs::rename(next, trial)?;
        return Ok(());
    }
    let dir = temp_dir("rollback")?;
    let db = dir.join("books.sqlite3mc");
    seed(&db)?;
    let before = fs::metadata(&db)?.len();
    let coord = SlotAbCoordinator::new(
        &dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(15),
    );
    coord.initialize_baseline("1.0.0")?;
    let script = format!(
        r#"#!/bin/sh
set -eu
test "$1" = --migrate-and-selftest
test "$4" = --db
AIFINA_TEST_TRIAL_IMAGE="$5" "$AIFINA_TEST_WORKER" --exact release_migration::signed_trial_restores_vacuum_after_schema_upgrade
cp "$5" '{}/migrated.sqlite3mc'
printf 'FAILED' > "$3"
"#,
        dir.display()
    );
    let start = Instant::now();
    let out = launch(&dir, script.as_bytes(), MANIFEST)?;
    assert!(start.elapsed() <= Duration::from_secs(15));
    let error = String::from_utf8(out.stderr)?;
    assert_eq!(out.status.code(), Some(50), "{error}");
    assert!(
        error.starts_with(
            "axioma.launcher.migration_failed: candidate '1.1.0' failed self-test/migration"
        ),
        "{error}"
    );
    assert_migrated(&dir.join("migrated.sqlite3mc"))?;
    let state = coord.reconcile_state()?;
    assert_eq!(state.active_slot, SlotId::SlotA);
    assert_eq!(state.active_version, "1.0.0");
    assert_eq!(read_current_pointer_slot(&dir)?, Some(SlotId::SlotA));
    let backup = state.pre_migration_backup_path.ok_or("no backup")?;
    assert!(fs::metadata(&backup)?.len() < before);
    assert_ne!(&fs::read(&backup)?[..16], b"SQLite format 3\0");
    assert_baseline(&backup)?;
    assert_baseline(&db)?;
    assert!(!dir.join("migration_in_progress.json").exists());
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn incompatible_signed_release_never_starts_trial() -> Result<(), Box<dyn std::error::Error>> {
    let expect = [
        (String::new(), "incompatible_release"),
        (MANIFEST.replace("true", "false"), "incompatible_release"),
        (MANIFEST.replace("1.1.0", "1.2.0"), "incompatible_release"),
        (MANIFEST.replace("1.0.0", "2.0.0"), "incompatible_release"),
        (MANIFEST.replace("v2", "v3"), "incompatible_release"),
        (MANIFEST.replace("42", "43"), "incompatible_schema"),
    ];
    for (manifest, code) in expect {
        let dir = temp_dir("rejection")?;
        seed(&dir.join("books.sqlite3mc"))?;
        let coord = SlotAbCoordinator::new(
            &dir,
            LauncherUpdateMode::SelfManagedSlots,
            Duration::from_secs(15),
        );
        coord.initialize_baseline("1.0.0")?;
        let out = launch(&dir, b"#!/bin/sh\nexit 0\n", &manifest)?;
        assert_eq!(out.status.code(), Some(50));
        assert_eq!(
            String::from_utf8(out.stderr)?.trim(),
            format!("axioma.launcher.migration_failed: aifina.launcher.{code}")
        );
        assert!(!coord.slot_dir(SlotId::SlotB).join("aifina-app").exists());
        assert_eq!(coord.reconcile_state()?.trial_attempts, 0);
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn quarantined_worker_reverts_healthy_slot_before_publication()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = temp_dir("preflight")?;
    let db = dir.join("books.sqlite3mc");
    seed(&db)?;
    let coord = SlotAbCoordinator::new(
        &dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(15),
    );
    coord.initialize_baseline("1.0.0")?;
    let out = launch(
        &dir,
        br#"#!/bin/sh
set -eu
rm "$(dirname "$0")/aifina-parser-worker.exe"
printf HEALTH_OK > "$3"
"#,
        MANIFEST,
    )?;
    assert_eq!(out.status.code(), Some(50));
    let message = String::from_utf8(out.stderr)?;
    assert!(
        message
            .starts_with("axioma.launcher.migration_failed: aifina.launcher.startup_preflight: "),
        "{message}"
    );
    assert!(message.contains("aifina-parser-worker.exe"));
    assert_eq!(read_current_pointer_slot(&dir)?, Some(SlotId::SlotA));
    assert_eq!(coord.reconcile_state()?.active_version, "1.0.0");
    assert!(!dir.join("migration_in_progress.json").exists());
    fs::remove_dir_all(dir)?;
    Ok(())
}

pub(super) fn assert_migrated(path: &Path) -> Result<(), String> {
    let (trial, _) = open_hardened_connection(
        path,
        &Zeroizing::new(KEY),
        true,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let changed: (u32, String) = trial
        .query_row(
            "SELECT user_version,tag FROM pragma_user_version,notes WHERE id=8",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(changed, (43, "v43".into()));
    Ok(())
}

#[test]
fn status_reconciles_slot_if_publication_was_interrupted() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = temp_dir("interruption")?;
    let coord = SlotAbCoordinator::new(
        &dir,
        LauncherUpdateMode::SelfManagedSlots,
        Duration::from_secs(15),
    );
    let mut state = coord.initialize_baseline("1.0.0")?;
    let trial = dir.join("backup.sqlite3mc");
    seed(&trial)?;
    state.pre_migration_backup_path = Some(trial);
    commit_slot_state_atomic(&dir.join("migration_in_progress.json"), &state)?;
    switch_current_pointer_atomic(&dir, &coord.slot_dir(SlotId::SlotB))?;
    state.active_slot = SlotId::SlotB;
    state.active_version = "1.1.0".into();
    commit_slot_state_atomic(&coord.state_file_path(), &state)?;
    let status = Command::new(env!("CARGO_BIN_EXE_aifina-launcher"))
        .args(["status", "--state-dir"])
        .arg(&dir)
        .output()?;
    assert_eq!(status.status.code(), Some(0));
    assert_eq!(read_current_pointer_slot(&dir)?, Some(SlotId::SlotA));
    assert_eq!(
        load_slot_state(&coord.state_file_path())?.active_version,
        "1.0.0"
    );
    assert!(!dir.join("migration_in_progress.json").exists());
    fs::remove_dir_all(dir)?;
    Ok(())
}
