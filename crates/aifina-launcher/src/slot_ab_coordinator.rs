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

mod slot_files;
use slot_files::atomic_replace_file;
pub use slot_files::commit_slot_state_atomic;
pub use slot_files::load_slot_state;
#[cfg(target_os = "macos")]
pub use slot_files::macos_apfs_swap_bundles;
pub use slot_files::read_current_pointer_slot;
use slot_files::resolve_verified_candidate_bin_in_slot;
use slot_files::shm_sidecar_path;
pub use slot_files::switch_current_pointer_atomic;
pub use slot_files::validate_candidate_bin_rel_path;
use slot_files::wal_sidecar_path;
mod installation;
use installation::ensure_self_contained_db_before_snapshot;
use installation::extract_verified_aup_to_slot;
mod update;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use aifina_core::canonicalize_jcs_bytes;
use aifina_store_sqlite::rusqlite::{Connection, OpenFlags};
use aifina_store_sqlite::standalone_db_opener::{
    SqliteOpenError, checkpoint_wal_truncate_with_lock,
};
use aifina_store_sqlite::storage_safety_gate::{
    StorageSafetyError, StorageSafetyGate, StorageSafetyGuard,
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;
use zip::ZipArchive;

use crate::tuf_aup_bundle_verifier::{
    TufVerifyError, VerifiedAupBundle, audit_archive_reader_no_zip_slip,
};

static LAUNCHER_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn launcher_lock_registry() -> &'static Mutex<BTreeSet<PathBuf>> {
    static REG: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(BTreeSet::new()))
}

/// Exclusive process + OS file lock guarding `<state_dir>/.launcher.lock` across the entire
/// update lifecycle (extraction, WAL checkpoint, pre-migration snapshot, trial state, migration,
/// and commit/rollback).
struct LauncherStateLockGuard {
    lock_path: PathBuf,
    file: File,
}

impl LauncherStateLockGuard {
    fn acquire(state_dir: &Path) -> Result<Self, LauncherError> {
        fs::create_dir_all(state_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
        let canon_state = fs::canonicalize(state_dir).unwrap_or_else(|_| state_dir.to_path_buf());
        let lock_path = canon_state.join(".launcher.lock");

        let mut reg = launcher_lock_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if reg.contains(&lock_path) {
            return Err(LauncherError::CoreBusy(format!(
                "concurrent launcher update already active for '{}'",
                canon_state.display()
            )));
        }

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| LauncherError::Io(e.to_string()))?;

        #[cfg(unix)]
        {
            use rustix::fs::{FlockOperation, flock};
            use rustix::io::Errno;
            match flock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {}
                Err(Errno::WOULDBLOCK) => {
                    return Err(LauncherError::CoreBusy(format!(
                        "concurrent launcher update holds '{}'",
                        lock_path.display()
                    )));
                }
                Err(e) => {
                    return Err(LauncherError::Io(format!(
                        "launcher lock failed on '{}': {e}",
                        lock_path.display()
                    )));
                }
            }
        }
        #[cfg(not(unix))]
        {
            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(LauncherError::CoreBusy(format!(
                        "concurrent launcher update holds '{}'",
                        lock_path.display()
                    )));
                }
                Err(std::fs::TryLockError::Error(e)) => {
                    return Err(LauncherError::Io(e.to_string()));
                }
            }
        }

        reg.insert(lock_path.clone());
        Ok(Self { lock_path, file })
    }
}

impl Drop for LauncherStateLockGuard {
    fn drop(&mut self) {
        // Explicitly unlock the open file description BEFORE closing the fd so a concurrent
        // child `fork()`/`execve()` in another thread can never transiently keep the lock alive.
        #[cfg(unix)]
        {
            let _ = rustix::fs::flock(&self.file, rustix::fs::FlockOperation::Unlock);
        }
        #[cfg(not(unix))]
        {
            let _ = self.file.unlock();
        }
        let mut reg = launcher_lock_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reg.remove(&self.lock_path);
    }
}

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
    /// Candidate executable path attempted traversal, absolute escape, or was absent from the verified bundle.
    #[error("aifina.launcher.invalid_candidate_binary_path: {0}")]
    InvalidCandidateBinaryPath(String),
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

/// Coordinates safe `Slot A / Slot B` updates with pre-migration backups, `409 Busy` checks,
/// hard watchdog termination, and automatic rollback.
pub struct SlotAbCoordinator {
    state_dir: PathBuf,
    update_mode: LauncherUpdateMode,
    watchdog_timeout: Duration,
}
