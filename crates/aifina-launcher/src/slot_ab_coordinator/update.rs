use super::*;

impl SlotAbCoordinator {
    /// Creates a new [`SlotAbCoordinator`] rooted at `state_dir`.
    ///
    /// `watchdog_timeout` is hard-capped at [`WATCHDOG_TIMEOUT`] (`15 seconds`).
    #[must_use]
    pub fn new(
        state_dir: impl Into<PathBuf>,
        update_mode: LauncherUpdateMode,
        watchdog_timeout: Duration,
    ) -> Self {
        Self {
            state_dir: state_dir.into(),
            update_mode,
            watchdog_timeout: watchdog_timeout.min(WATCHDOG_TIMEOUT),
        }
    }

    /// Returns the filesystem path to `slot_state.json`.
    #[must_use]
    pub fn state_file_path(&self) -> PathBuf {
        self.state_dir.join("slot_state.json")
    }

    /// Returns the filesystem path to a given slot directory (`slots/slot_a` or `slots/slot_b`).
    #[must_use]
    pub fn slot_dir(&self, slot: SlotId) -> PathBuf {
        self.state_dir.join("slots").join(slot.dir_name())
    }

    /// Initializes `Slot A` as the active baseline slot with `initial_version`.
    pub fn initialize_baseline(&self, initial_version: &str) -> Result<SlotState, LauncherError> {
        let slot_a = self.slot_dir(SlotId::SlotA);
        fs::create_dir_all(&slot_a).map_err(|e| LauncherError::Io(e.to_string()))?;
        fs::create_dir_all(self.slot_dir(SlotId::SlotB))
            .map_err(|e| LauncherError::Io(e.to_string()))?;

        let state = SlotState {
            active_slot: SlotId::SlotA,
            active_version: initial_version.to_owned(),
            trial_slot: None,
            trial_version: None,
            trial_attempts: 0,
            pre_migration_backup_path: None,
            quarantine_versions: BTreeSet::new(),
        };
        commit_slot_state_atomic(&self.state_file_path(), &state)
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        switch_current_pointer_atomic(&self.state_dir, &slot_a)?;
        Ok(state)
    }

    /// Reconciles `<state_dir>/current` and `slot_state.json` after any crash between pointer
    /// switch and state persistence so the live slot pointed to by `current` is NEVER selected as
    /// inactive and wiped during a subsequent update.
    pub fn reconcile_state(&self) -> Result<SlotState, LauncherError> {
        let mut state = load_slot_state(&self.state_file_path())?;
        if let Some(live_slot) = read_current_pointer_slot(&self.state_dir)?
            && live_slot != state.active_slot
        {
            if state.trial_slot == Some(live_slot)
                && let Some(trial_ver) = state.trial_version.take()
            {
                // Crash happened strictly after `switch_current_pointer_atomic` succeeded and
                // before `commit_slot_state_atomic` completed: finish committing the live slot.
                state.active_slot = live_slot;
                state.active_version = trial_ver;
                state.trial_slot = None;
                state.trial_attempts = 0;
            } else {
                // Pointer and state disagreed outside a known trial commit: preserve the running
                // slot pointed to by `current` as active so it is NEVER overwritten as inactive.
                state.active_slot = live_slot;
                state.trial_slot = None;
                state.trial_version = None;
                state.trial_attempts = 0;
            }
            commit_slot_state_atomic(&self.state_file_path(), &state)
                .map_err(|e| LauncherError::Io(e.to_string()))?;
        }
        Ok(state)
    }

    /// Applies a TUF-verified `.aup` bundle to the inactive slot (`Slot B`), holding the exclusive
    /// launcher & `.aifina.lock` guards continuously across extraction, WAL-truncated self-contained
    /// pre-migration snapshotting, trial state commit, candidate migration under the hard watchdog,
    /// and atomic commit or single-file rollback.
    pub fn apply_verified_bundle(
        &self,
        bundle: &VerifiedAupBundle,
        db_path: &Path,
        candidate_bin_rel_path: &str,
        active_commands_count: usize,
    ) -> Result<UpdateCommitOutcome, LauncherError> {
        self.apply_verified_bundle_with_checkpoint_dek(
            bundle,
            db_path,
            candidate_bin_rel_path,
            active_commands_count,
            None,
        )
    }

    /// Variant of [`Self::apply_verified_bundle`] accepting an optional 256-bit `checkpoint_dek`
    /// so the launcher can execute `PRAGMA wal_checkpoint(TRUNCATE);` on an encrypted `sqlite3mc`
    /// database while continuously holding the exclusive `.aifina.lock` prior to snapshotting.
    pub fn apply_verified_bundle_with_checkpoint_dek(
        &self,
        bundle: &VerifiedAupBundle,
        db_path: &Path,
        candidate_bin_rel_path: &str,
        active_commands_count: usize,
        checkpoint_dek: Option<&Zeroizing<[u8; 32]>>,
    ) -> Result<UpdateCommitOutcome, LauncherError> {
        // 0. Corporate OS-managed mode (Astra Linux ZPS `update_mode = "managed"`): ZERO slot writes.
        if self.update_mode == LauncherUpdateMode::ManagedOsPackage {
            return Err(LauncherError::ManagedOsPackage);
        }

        // Validate candidate executable path syntax strictly BEFORE mutating slots or DB.
        validate_candidate_bin_rel_path(candidate_bin_rel_path)?;

        // 1. `409 Busy` gate: refuse update if active CommandBus work, another launcher instance,
        // or a live `.aifina.lock` writer exists. Hold BOTH `_launcher_lock` and `_db_lock_guard`
        // continuously through extraction, WAL-truncated snapshot, trial state persistence,
        // migration execution, and commit/rollback (`B4`: zero writer interleaving window!).
        if active_commands_count > 0 {
            return Err(LauncherError::CoreBusy(format!(
                "{active_commands_count} active command(s) in flight"
            )));
        }
        let _launcher_lock = LauncherStateLockGuard::acquire(&self.state_dir)?;

        // Reconcile `current` pointer vs `slot_state.json` under the exclusive launcher lock.
        let mut state = self.reconcile_state()?;

        // Reject already-quarantined candidate versions immediately.
        if state.quarantine_versions.contains(&bundle.target_version) {
            return Err(LauncherError::VersionQuarantined(
                bundle.target_version.clone(),
            ));
        }

        let db_lock_guard = if db_path.exists() || db_path.parent().is_some_and(Path::exists) {
            match StorageSafetyGate::check(db_path, true) {
                Ok(guard) => Some(guard),
                Err(StorageSafetyError::LockContention(msg)) => {
                    return Err(LauncherError::CoreBusy(format!(
                        "database exclusive lock busy: {msg}"
                    )));
                }
                Err(other) => {
                    return Err(LauncherError::Io(other.to_string()));
                }
            }
        } else {
            None
        };

        // 2. Stage & extract digest-verified `.aup` into inactive slot (hard-guarding `current`).
        let inactive_slot = state.active_slot.inactive();
        if read_current_pointer_slot(&self.state_dir)? == Some(inactive_slot) {
            return Err(LauncherError::Io(format!(
                "refusing to overwrite active current slot {:?}",
                inactive_slot
            )));
        }
        let inactive_dir = self.slot_dir(inactive_slot);
        let extracted_files = extract_verified_aup_to_slot(bundle, &inactive_dir)?;

        // Verify candidate binary exists inside the extracted TUF bundle, canonical slot dir,
        // and matches the extracted entry SHA-256 strictly BEFORE creating backups or migrating.
        let candidate_bin = resolve_verified_candidate_bin_in_slot(
            &inactive_dir,
            candidate_bin_rel_path,
            &extracted_files,
        )?;

        // 3. Ensure `db_path` is self-contained via `PRAGMA wal_checkpoint(TRUNCATE)` (zero
        // uncheckpointed `-wal` frames) and create a single self-contained pre-migration backup
        // while CONTINUOUSLY holding `db_lock_guard`.
        let backup_dir = self.state_dir.join("backups");
        fs::create_dir_all(&backup_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
        let backup_path = backup_dir.join(format!(
            "pre_migration_{}_to_{}.aifina-backup",
            state.active_version, bundle.target_version
        ));
        let _ = fs::remove_file(wal_sidecar_path(&backup_path));
        if db_path.exists() {
            if let Some(guard) = db_lock_guard.as_ref() {
                ensure_self_contained_db_before_snapshot(db_path, guard, checkpoint_dek)?;
            }
            let tmp_db_bak = backup_dir.join(format!(
                ".pre_migration_{}_{}.backup.tmp",
                std::process::id(),
                LAUNCHER_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::copy(db_path, &tmp_db_bak).map_err(|e| LauncherError::Io(e.to_string()))?;
            File::open(&tmp_db_bak)
                .and_then(|f| f.sync_all())
                .map_err(|e| LauncherError::Io(e.to_string()))?;
            atomic_replace_file(&tmp_db_bak, &backup_path)
                .map_err(|e| LauncherError::Io(e.to_string()))?;
        }

        // 4. Record trial metadata atomically WHILE STILL HOLDING `db_lock_guard` & `_launcher_lock`.
        let attempts = if state.trial_version.as_deref() == Some(bundle.target_version.as_str()) {
            state.trial_attempts.saturating_add(1)
        } else {
            1
        };
        state.trial_slot = Some(inactive_slot);
        state.trial_version = Some(bundle.target_version.clone());
        state.trial_attempts = attempts;
        state.pre_migration_backup_path = Some(backup_path.clone());
        commit_slot_state_atomic(&self.state_file_path(), &state)
            .map_err(|e| LauncherError::Io(e.to_string()))?;

        // 5. Spawn verified candidate `--migrate-and-selftest --health-pipe <path> --db <db_path>`
        // under the hard watchdog WHILE STILL HOLDING `db_lock_guard` & `_launcher_lock`.
        let health_pipe_path = self
            .state_dir
            .join(format!("health_pipe_{}.txt", inactive_slot.dir_name()));
        let _ = fs::remove_file(&health_pipe_path);

        let mut child = {
            let mut attempt = 0u8;
            loop {
                match Command::new(&candidate_bin)
                    .arg("--migrate-and-selftest")
                    .arg("--health-pipe")
                    .arg(&health_pipe_path)
                    .arg("--db")
                    .arg(db_path)
                    .env("AIFINA_LAUNCHER_LOCK_HELD", "1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(c) => break c,
                    Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 5 => {
                        attempt += 1;
                        std::thread::sleep(Duration::from_millis(10 * u64::from(attempt)));
                    }
                    Err(e) => {
                        return Err(LauncherError::Io(format!(
                            "failed to spawn candidate binary: {e}"
                        )));
                    }
                }
            }
        };

        let started = Instant::now();
        let exit_status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {
                    if started.elapsed() >= self.watchdog_timeout {
                        // Forceful kill (`SIGKILL` on POSIX / `TerminateProcess` on Windows) + reap (0 zombies!).
                        let _ = child.kill();
                        let _ = child.wait();
                        break Err(LauncherError::WatchdogTimeout(format!(
                            "candidate '{}' timed out after {:?}",
                            bundle.target_version, self.watchdog_timeout
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(LauncherError::Io(e.to_string()));
                }
            }
        };

        let healthy = match &exit_status {
            Ok(status) if status.success() => fs::read_to_string(&health_pipe_path)
                .map(|s| s.trim() == HEALTH_OK_TOKEN)
                .unwrap_or(false),
            _ => false,
        };
        let _ = fs::remove_file(&health_pipe_path);

        let outcome = if healthy {
            // Atomic switch `current` -> inactive_slot followed by durable `slot_state.json`
            // commit; if a crash occurs between the two writes, `reconcile_state()` sees
            // `current == state.trial_slot` and finishes promoting the live slot safely.
            switch_current_pointer_atomic(&self.state_dir, &inactive_dir)?;
            state.active_slot = inactive_slot;
            state.active_version = bundle.target_version.clone();
            state.trial_slot = None;
            state.trial_version = None;
            state.trial_attempts = 0;
            commit_slot_state_atomic(&self.state_file_path(), &state)
                .map_err(|e| LauncherError::Io(e.to_string()))?;
            Ok(UpdateCommitOutcome {
                active_slot: state.active_slot,
                active_version: state.active_version,
                pre_migration_backup_path: backup_path,
            })
        } else {
            self.rollback_slot_and_db(&mut state, db_path, &backup_path, &bundle.target_version)?;
            match exit_status {
                Err(e) => Err(e),
                Ok(status) => Err(LauncherError::MigrationFailed(format!(
                    "candidate '{}' failed self-test/migration (exit={status:?}); rolled back to {}",
                    bundle.target_version, state.active_version
                ))),
            }
        };

        // Release exclusive DB & launcher locks ONLY after commit or rollback is 100% durable.
        drop(db_lock_guard);
        drop(_launcher_lock);
        outcome
    }

    fn rollback_slot_and_db(
        &self,
        state: &mut SlotState,
        db_path: &Path,
        backup_path: &Path,
        failed_version: &str,
    ) -> Result<(), LauncherError> {
        // Restore the single self-contained pre-migration snapshot atomically while the caller
        // continuously holds `db_lock_guard` & `_launcher_lock`. Remove stale migration `-shm`
        // and `-wal` BEFORE atomically renaming the self-contained snapshot over `db_path` so a
        // crash can NEVER leave the restored main DB paired with a migration WAL (`B4`).
        let db_shm = shm_sidecar_path(db_path);
        let db_wal = wal_sidecar_path(db_path);

        if backup_path.exists() {
            let tmp_name = format!(
                ".{}.restore.{}.{}.tmp",
                db_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("db.aifina"),
                std::process::id(),
                LAUNCHER_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let tmp_restore = db_path.with_file_name(tmp_name);
            fs::copy(backup_path, &tmp_restore).map_err(|e| LauncherError::Io(e.to_string()))?;
            File::open(&tmp_restore)
                .and_then(|f| f.sync_all())
                .map_err(|e| {
                    let _ = fs::remove_file(&tmp_restore);
                    LauncherError::Io(e.to_string())
                })?;

            if db_shm.exists() {
                fs::remove_file(&db_shm).map_err(|e| {
                    let _ = fs::remove_file(&tmp_restore);
                    LauncherError::Io(e.to_string())
                })?;
            }
            if db_wal.exists() {
                fs::remove_file(&db_wal).map_err(|e| {
                    let _ = fs::remove_file(&tmp_restore);
                    LauncherError::Io(e.to_string())
                })?;
            }
            #[cfg(unix)]
            if let Some(parent) = db_path.parent()
                && let Ok(dir) = File::open(parent)
            {
                let _ = dir.sync_all();
            }

            atomic_replace_file(&tmp_restore, db_path).map_err(|e| {
                let _ = fs::remove_file(&tmp_restore);
                LauncherError::Io(e.to_string())
            })?;
        } else {
            let _ = fs::remove_file(&db_shm);
            let _ = fs::remove_file(&db_wal);
        }

        // Keep `current` pointed strictly at the last known-good active slot (`Slot A`).
        let active_dir = self.slot_dir(state.active_slot);
        switch_current_pointer_atomic(&self.state_dir, &active_dir)?;

        if state.trial_attempts >= MAX_TRIAL_ATTEMPTS {
            state.quarantine_versions.insert(failed_version.to_owned());
            state.trial_slot = None;
            state.trial_version = None;
        }
        commit_slot_state_atomic(&self.state_file_path(), state)
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        Ok(())
    }
}
