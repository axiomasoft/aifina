//! Atomic `Slot A / Slot B` auto-update coordinator (`ADR-006`, `v2/07 §5`).
//!
//! Enforces:
//! - Astra Linux ZPS / OS-managed policy (`update_mode = "managed"` -> zero writes to slots).
//! - `409 Busy` gate (`aifina.launcher.core_busy`) when active commands or WAL lock exist.
//! - Pre-migration backup snapshot prior to launching `Slot B`.
//! - Hard non-overridable watchdog cap (`WATCHDOG_TIMEOUT = 15 s`) with forceful `SIGKILL` /
//!   `TerminateProcess` + `wait()` (0 zombie processes!).
//! - Atomic `current` switch (POSIX symlink tmp+rename+dir fsync, Windows `std::fs::rename`,
//!   macOS APFS `rustix::fs::renameat_with(..., RenameFlags::EXCHANGE)`).
//! - Automatic rollback to `Slot A` + pre-migration DB restore + `quarantine_versions`.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use aifina_core::canonicalize_jcs_bytes;
use aifina_store_sqlite::storage_safety_gate::{StorageSafetyError, StorageSafetyGate};
use zip::ZipArchive;

use crate::tuf_aup_bundle_verifier::{
    TufVerifyError, VerifiedAupBundle, audit_archive_paths_no_zip_slip,
};

/// Hard non-overridable upper bound on `Slot B` self-test watchdog (`15 seconds`).
pub const WATCHDOG_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum failed trial attempts before a version is permanently quarantined.
pub const MAX_TRIAL_ATTEMPTS: u8 = 2;

/// Expected health signal written by `Slot B --migrate-and-selftest --health-pipe <path>`.
pub const HEALTH_OK_TOKEN: &str = "HEALTH_OK";

/// Active/inactive update slot identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotId {
    /// Primary slot A (`slots/slot_a`).
    SlotA,
    /// Secondary slot B (`slots/slot_b`).
    SlotB,
}

impl SlotId {
    /// Returns the opposite (inactive) slot.
    #[must_use]
    pub const fn inactive(self) -> Self {
        match self {
            Self::SlotA => Self::SlotB,
            Self::SlotB => Self::SlotA,
        }
    }

    /// Directory name under `slots/`.
    #[must_use]
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::SlotA => "slot_a",
            Self::SlotB => "slot_b",
        }
    }
}

/// Persistent atomic state file (`slot_state.json`) tracking active slot, trials, and quarantine.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SlotState {
    /// Currently active slot.
    pub active_slot: SlotId,
    /// Currently active SemVer version string.
    pub active_version: String,
    /// Candidate slot currently under trial (if any).
    pub trial_slot: Option<SlotId>,
    /// Candidate version currently under trial (if any).
    pub trial_version: Option<String>,
    /// Consecutive failed trial attempts for `trial_version`.
    pub trial_attempts: u8,
    /// Path to the latest pre-migration database backup snapshot.
    pub pre_migration_backup_path: Option<PathBuf>,
    /// Versions quarantined after crashing or timing out during self-test/migration.
    pub quarantine_versions: BTreeSet<String>,
}

/// OS package management vs self-managed user slot mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherUpdateMode {
    /// User-space `Slot A / Slot B` (`%LOCALAPPDATA%`, APFS `renamex_np`, `~/.local/share/aifina`).
    SelfManagedSlots,
    /// Corporate OS-managed mode (Astra Linux ZPS `/etc/aifina/policy.toml` `update_mode = "managed"`
    /// or read-only `/opt/aifina`): self-update disabled, zero writes to slots.
    ManagedOsPackage,
}

/// Errors returned by [`SlotAbCoordinator`].
#[derive(Debug, thiserror::Error)]
pub enum LauncherError {
    /// `409 Busy`: active commands or open SQLite `.aifina.lock` prevented update start.
    #[error("aifina.launcher.core_busy (HTTP 409): {0}")]
    CoreBusy(String),
    /// Self-update skipped because policy enforces `update_mode = "managed"` (Astra ZPS).
    #[error("aifina.launcher.managed_os_package: self-update disabled by policy")]
    ManagedOsPackage,
    /// Candidate version is already quarantined after previous trial failure.
    #[error("aifina.launcher.version_quarantined: version `{0}` is quarantined")]
    VersionQuarantined(String),
    /// TUF verification or Zip-Slip error.
    #[error(transparent)]
    Tuf(#[from] TufVerifyError),
    /// `Slot B` migration/self-test exited non-zero or failed health signal -> rolled back.
    #[error("aifina.launcher.migration_failed: {0}")]
    MigrationFailed(String),
    /// `Slot B` exceeded watchdog timeout -> killed (`SIGKILL`/`TerminateProcess`) & rolled back.
    #[error("aifina.launcher.watchdog_timeout: {0}")]
    WatchdogTimeout(String),
    /// Filesystem or process I/O error.
    #[error("launcher I/O error: {0}")]
    Io(String),
}

/// Outcome returned when an update is successfully committed to the new slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCommitOutcome {
    /// Newly activated slot.
    pub active_slot: SlotId,
    /// Newly activated version.
    pub active_version: String,
    /// Path to pre-migration backup retained for audit/DR.
    pub pre_migration_backup_path: PathBuf,
}

/// Detects whether launcher should operate in `ManagedOsPackage` mode (e.g. Astra Linux ZPS
/// `/etc/aifina/policy.toml` with `update_mode = "managed"`).
#[must_use]
pub fn detect_update_mode(policy_toml_path: Option<&Path>) -> LauncherUpdateMode {
    let candidates: Vec<&Path> = match policy_toml_path {
        Some(p) => vec![p],
        None => vec![Path::new("/etc/aifina/policy.toml")],
    };
    for path in candidates {
        if let Ok(text) = fs::read_to_string(path) {
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = trimmed.split_once('=')
                    && k.trim() == "update_mode"
                {
                    let val = v.trim().trim_matches('"').trim_matches('\'');
                    if val.eq_ignore_ascii_case("managed") {
                        return LauncherUpdateMode::ManagedOsPackage;
                    }
                }
            }
        }
    }
    LauncherUpdateMode::SelfManagedSlots
}

/// Atomically writes `slot_state.json` (`tmp + fsync + rename + parent dir fsync` on POSIX).
pub fn commit_slot_state_atomic(state_path: &Path, state: &SlotState) -> std::io::Result<()> {
    if let Some(parent) = state_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = state_path.with_extension("json.tmp");
    let bytes = canonicalize_jcs_bytes(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    {
        let mut f = File::create(&tmp_path)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    atomic_replace_file(&tmp_path, state_path)
}

/// Reads persisted `slot_state.json`.
pub fn load_slot_state(state_path: &Path) -> Result<SlotState, LauncherError> {
    let bytes = fs::read(state_path).map_err(|e| LauncherError::Io(e.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|e| LauncherError::Io(e.to_string()))
}

#[cfg(target_os = "windows")]
fn atomic_replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::rename(src, dst)
}

#[cfg(not(target_os = "windows"))]
fn atomic_replace_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::rename(src, dst)?;
    if let Some(parent) = dst.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// macOS APFS atomic bundle swap (`renamex_np(RENAME_SWAP)` via safe `rustix::fs::renameat_with`).
#[cfg(target_os = "macos")]
pub fn macos_apfs_swap_bundles(active_app: &Path, next_app: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, active_app, CWD, next_app, RenameFlags::EXCHANGE)
        .map_err(std::io::Error::from)
}

/// Atomically points `<state_dir>/current` to `target_slot_dir`.
pub fn switch_current_pointer_atomic(
    state_dir: &Path,
    target_slot_dir: &Path,
) -> Result<(), LauncherError> {
    let current_path = state_dir.join("current");

    #[cfg(unix)]
    {
        let tmp_link = state_dir.join("current.tmp");
        let _ = fs::remove_file(&tmp_link);
        std::os::unix::fs::symlink(target_slot_dir, &tmp_link)
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        fs::rename(&tmp_link, &current_path).map_err(|e| LauncherError::Io(e.to_string()))?;
        File::open(state_dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| LauncherError::Io(e.to_string()))?;
    }

    #[cfg(not(unix))]
    {
        let tmp_ptr = state_dir.join("current.tmp");
        {
            let mut f = File::create(&tmp_ptr).map_err(|e| LauncherError::Io(e.to_string()))?;
            f.write_all(target_slot_dir.to_string_lossy().as_bytes())
                .map_err(|e| LauncherError::Io(e.to_string()))?;
            f.sync_all().map_err(|e| LauncherError::Io(e.to_string()))?;
        }
        atomic_replace_file(&tmp_ptr, &current_path)
            .map_err(|e| LauncherError::Io(e.to_string()))?;
    }

    Ok(())
}

/// Extracts a Zip-Slip-verified `.aup` archive into `dest_slot_dir` (replacing any stale contents).
fn extract_verified_aup_to_slot(
    archive_path: &Path,
    dest_slot_dir: &Path,
) -> Result<(), LauncherError> {
    audit_archive_paths_no_zip_slip(archive_path)?;
    if dest_slot_dir.exists() {
        fs::remove_dir_all(dest_slot_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
    }
    fs::create_dir_all(dest_slot_dir).map_err(|e| LauncherError::Io(e.to_string()))?;

    let file = File::open(archive_path).map_err(|e| LauncherError::Io(e.to_string()))?;
    let mut zip =
        ZipArchive::new(file).map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        let Some(rel) = entry.enclosed_name() else {
            let name = entry
                .name()
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| "<invalid-utf8>".to_owned());
            return Err(TufVerifyError::ZipSlipDetected(name).into());
        };
        let out_path = dest_slot_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| LauncherError::Io(e.to_string()))?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| LauncherError::Io(e.to_string()))?;
        }
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        let mut out = File::create(&out_path).map_err(|e| LauncherError::Io(e.to_string()))?;
        out.write_all(&buf)
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let perm = mode & 0o777;
            if perm != 0 {
                let _ = out.set_permissions(fs::Permissions::from_mode(perm));
            }
        }
        out.sync_all()
            .map_err(|e| LauncherError::Io(e.to_string()))?;
    }
    Ok(())
}

/// Coordinates safe `Slot A / Slot B` updates with pre-migration backups, `409 Busy` checks,
/// hard watchdog termination, and automatic rollback.
pub struct SlotAbCoordinator {
    state_dir: PathBuf,
    update_mode: LauncherUpdateMode,
    watchdog_timeout: Duration,
}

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

    /// Applies a TUF-verified `.aup` bundle to the inactive slot (`Slot B`), creates a
    /// pre-migration backup of `db_path`, spawns the candidate binary (`candidate_bin_rel_path`)
    /// with `--migrate-and-selftest --health-pipe <pipe> --db <db_path>` under the hard watchdog,
    /// and atomically commits or rolls back both the slot pointer and database.
    pub fn apply_verified_bundle(
        &self,
        bundle: &VerifiedAupBundle,
        db_path: &Path,
        candidate_bin_rel_path: &str,
        active_commands_count: usize,
    ) -> Result<UpdateCommitOutcome, LauncherError> {
        // 0. Corporate OS-managed mode (Astra Linux ZPS `update_mode = "managed"`): ZERO slot writes.
        if self.update_mode == LauncherUpdateMode::ManagedOsPackage {
            return Err(LauncherError::ManagedOsPackage);
        }

        let mut state = load_slot_state(&self.state_file_path())?;

        // Reject already-quarantined candidate versions immediately.
        if state.quarantine_versions.contains(&bundle.target_version) {
            return Err(LauncherError::VersionQuarantined(
                bundle.target_version.clone(),
            ));
        }

        // 1. `409 Busy` gate: refuse update if active CommandBus work or live `.aifina.lock` exists.
        if active_commands_count > 0 {
            return Err(LauncherError::CoreBusy(format!(
                "{active_commands_count} active command(s) in flight"
            )));
        }
        if db_path.exists() {
            match StorageSafetyGate::check(db_path, true) {
                Ok(_guard) => {
                    // Lock acquired and released immediately -> DB is idle and safe to back up.
                }
                Err(StorageSafetyError::LockContention(msg)) => {
                    return Err(LauncherError::CoreBusy(format!(
                        "database exclusive lock busy: {msg}"
                    )));
                }
                Err(other) => {
                    return Err(LauncherError::Io(other.to_string()));
                }
            }
        }

        // 2. Stage & extract verified `.aup` into inactive slot.
        let inactive_slot = state.active_slot.inactive();
        let inactive_dir = self.slot_dir(inactive_slot);
        extract_verified_aup_to_slot(&bundle.bundle_path, &inactive_dir)?;

        // 3. Create pre-migration backup of `db_path` before launching candidate migration.
        let backup_dir = self.state_dir.join("backups");
        fs::create_dir_all(&backup_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
        let backup_path = backup_dir.join(format!(
            "pre_migration_{}_to_{}.aifina-backup",
            state.active_version, bundle.target_version
        ));
        if db_path.exists() {
            fs::copy(db_path, &backup_path).map_err(|e| LauncherError::Io(e.to_string()))?;
            File::open(&backup_path)
                .and_then(|f| f.sync_all())
                .map_err(|e| LauncherError::Io(e.to_string()))?;
        }

        // 4. Record trial metadata atomically.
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

        // 5. Spawn candidate `--migrate-and-selftest --health-pipe <path> --db <db_path>` under hard watchdog.
        let candidate_bin = inactive_dir.join(candidate_bin_rel_path);
        if !candidate_bin.is_file() {
            self.rollback_slot_and_db(&mut state, db_path, &backup_path, &bundle.target_version)?;
            return Err(LauncherError::MigrationFailed(format!(
                "candidate binary missing in slot: {}",
                candidate_bin.display()
            )));
        }

        let health_pipe_path = self
            .state_dir
            .join(format!("health_pipe_{}.txt", inactive_slot.dir_name()));
        let _ = fs::remove_file(&health_pipe_path);

        let mut child = Command::new(&candidate_bin)
            .arg("--migrate-and-selftest")
            .arg("--health-pipe")
            .arg(&health_pipe_path)
            .arg("--db")
            .arg(db_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| LauncherError::Io(format!("failed to spawn candidate binary: {e}")))?;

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

        if healthy {
            // Atomic switch `current` -> inactive_slot + reset trial counter.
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
        }
    }

    fn rollback_slot_and_db(
        &self,
        state: &mut SlotState,
        db_path: &Path,
        backup_path: &Path,
        failed_version: &str,
    ) -> Result<(), LauncherError> {
        // Restore DB from pre-migration backup atomically.
        if backup_path.exists() {
            let tmp_restore = db_path.with_extension("restore.tmp");
            fs::copy(backup_path, &tmp_restore).map_err(|e| LauncherError::Io(e.to_string()))?;
            File::open(&tmp_restore)
                .and_then(|f| f.sync_all())
                .map_err(|e| LauncherError::Io(e.to_string()))?;
            atomic_replace_file(&tmp_restore, db_path)
                .map_err(|e| LauncherError::Io(e.to_string()))?;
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
