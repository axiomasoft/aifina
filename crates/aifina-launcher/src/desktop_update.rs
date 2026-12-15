//! Keep the live writer guard while the SDK locks and migrates a separate VACUUM image.
//! The trial image and database share a filesystem, so publication is a single rename.
use std::fs::{self, File};
use std::io::{IsTerminal, Read};
use std::path::Path;
use std::time::Duration;

use crate::release_compatibility::StartupPreflight;
use aifina_core::PrefixedUlid;
use aifina_launcher::slot_ab_coordinator::{
    LauncherError, SlotAbCoordinator, SlotState, UpdateCommitOutcome, commit_slot_state_atomic,
    load_slot_state, read_current_pointer_slot, switch_current_pointer_atomic,
};
use aifina_launcher::tuf_aup_bundle_verifier::VerifiedAupBundle;
use aifina_store_sqlite::encrypted_vacuum_backup::create_encrypted_vacuum_snapshot;
use aifina_store_sqlite::rusqlite::Connection;
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, checkpoint_wal_truncate_with_lock, open_hardened_connection,
};
use aifina_store_sqlite::storage_safety_gate::{StorageSafetyError, StorageSafetyGate};
use zeroize::Zeroizing;

const JOURNAL: &str = "migration_in_progress.json";
// Leave time for the SDK's kill/reap and local snapshot restoration.
pub(super) const TRIAL_TIMEOUT: Duration = Duration::from_secs(12);

fn io(error: impl std::fmt::Display) -> LauncherError {
    LauncherError::Io(error.to_string())
}

fn schema(conn: &Connection) -> Result<u32, LauncherError> {
    let check: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(io)?;
    if check != "ok" {
        return Err(LauncherError::MigrationFailed(
            "aifina.launcher.integrity_check".into(),
        ));
    }
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(io)
}

pub(super) fn recover(dir: &Path, coord: &SlotAbCoordinator) -> Result<File, LauncherError> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("desktop-update.lock"))
        .map_err(io)?;
    lock.try_lock()
        .map_err(|_| LauncherError::CoreBusy("desktop update".into()))?;
    recover_trial(dir, coord)?;
    Ok(lock)
}

fn recover_trial(dir: &Path, coord: &SlotAbCoordinator) -> Result<(), LauncherError> {
    let journal = dir.join(JOURNAL);
    if journal.try_exists().map_err(io)? {
        let mut baseline = load_slot_state(&journal)?;
        let trial = baseline
            .pre_migration_backup_path
            .take()
            .ok_or_else(|| io("missing trial path"))?;
        // A remaining image means that publication did not happen. The original DB is intact.
        if trial.try_exists().map_err(io)?
            && read_current_pointer_slot(dir)? != Some(baseline.active_slot)
        {
            let committed = load_slot_state(&coord.state_file_path())?;
            baseline.pre_migration_backup_path = committed.pre_migration_backup_path;
            switch_current_pointer_atomic(dir, &coord.slot_dir(baseline.active_slot))?;
            commit_slot_state_atomic(&coord.state_file_path(), &baseline).map_err(io)?;
        }
        fs::remove_file(journal).map_err(io)?;
    }
    Ok(())
}

pub(super) struct DesktopUpdate<'a> {
    pub(super) dir: &'a Path,
    pub(super) coord: &'a SlotAbCoordinator,
    pub(super) state: SlotState,
}

impl DesktopUpdate<'_> {
    pub(super) fn apply(
        mut self,
        bundle: &VerifiedAupBundle,
        path: &Path,
        binary: &str,
        busy: bool,
    ) -> Result<UpdateCommitOutcome, LauncherError> {
        if busy {
            return Err(LauncherError::CoreBusy("active commands".into()));
        }
        let current = self.state.active_version.parse().map_err(io)?;
        let policy = StartupPreflight::load(bundle, &current)?;
        let guard = StorageSafetyGate::check(path, true).map_err(|e| match e {
            StorageSafetyError::LockContention(msg) => LauncherError::CoreBusy(msg),
            other => io(other),
        })?;
        let db = guard.canonical_db_path();
        if !db.is_file() || fs::metadata(db).map_err(io)?.len() == 0 {
            return Err(io("existing encrypted database required"));
        }
        // Native host supplies the unlocked key over an inherited pipe, never argv or env.
        let mut key = Zeroizing::new([0u8; 32]);
        let input = std::io::stdin();
        if input.is_terminal() || input.lock().read_exact(&mut *key).is_err() {
            return Err(io("32-byte database key required on stdin"));
        }
        let id = PrefixedUlid::generate("stg").map_err(io)?;
        let stage = db.with_file_name(id.as_str());
        // SQLite file: URIs require a drive path, without Win32's verbatim prefix.
        #[cfg(windows)]
        let stage = std::path::PathBuf::from(
            stage
                .to_str()
                .ok_or_else(|| io("invalid path"))?
                .trim_start_matches(r"\\?\"),
        );
        fs::create_dir(&stage).map_err(io)?;
        let trial = stage.join("backup.sqlite3mc");
        let result = (|| {
            let (live, _) = open_hardened_connection(
                db,
                &key,
                true,
                SyncProfile::Normal,
                DeviceProfile::Desktop,
            )
            .map_err(io)?;
            let previous = schema(&live)?;
            if previous < policy.min_schema {
                return Err(LauncherError::MigrationFailed(
                    "aifina.launcher.incompatible_schema".into(),
                ));
            }
            StorageSafetyGate::check(&trial, false).map_err(io)?;
            create_encrypted_vacuum_snapshot(&live, &trial, &key)
                .map_err(|_| io("encrypted VACUUM INTO failed"))?;
            drop(live);
            checkpoint_wal_truncate_with_lock(db, &key, &guard).map_err(io)?;
            verify_image(&trial, &key, previous)?;
            self.state.pre_migration_backup_path = Some(trial.clone());
            commit_slot_state_atomic(&self.dir.join(JOURNAL), &self.state).map_err(io)?;

            let outcome = self.coord.apply_verified_bundle_with_checkpoint_dek(
                bundle,
                &trial,
                binary,
                0,
                Some(&key),
            );
            let slot = self.coord.slot_dir(self.state.active_slot.inactive());
            match &outcome {
                Ok(_) => {
                    policy.verify_install(&slot)?;
                    policy.save_worker_hash(&slot)?;
                }
                Err(LauncherError::MigrationFailed(_) | LauncherError::WatchdogTimeout(_)) => {
                    // The SDK has restored its exact pre-trial VACUUM image under lock.
                    policy.verify_install(&slot)?;
                }
                Err(_) => return outcome,
            }
            verify_image(&trial, &key, previous)?;
            fs::rename(&trial, db).map_err(io)?;
            #[cfg(unix)]
            File::open(db.parent().ok_or_else(|| io("no database directory"))?)
                .and_then(|f| f.sync_all())
                .map_err(io)?;
            outcome
        })();
        recover_trial(self.dir, self.coord)?;
        fs::remove_dir_all(stage).map_err(io)?;
        result
    }
}

fn verify_image(path: &Path, key: &Zeroizing<[u8; 32]>, minimum: u32) -> Result<(), LauncherError> {
    let (conn, guard) = open_hardened_connection(
        path,
        key,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(io)?;
    if schema(&conn)? < minimum {
        return Err(LauncherError::MigrationFailed(
            "aifina.launcher.schema_regression".into(),
        ));
    }
    drop(conn);
    checkpoint_wal_truncate_with_lock(path, key, &guard.ok_or_else(|| io("missing image lock"))?)
        .map_err(io)?;
    File::open(path).and_then(|f| f.sync_all()).map_err(io)
}
