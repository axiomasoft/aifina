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
use std::path::{Component, Path, PathBuf};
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

/// Returns the SQLite WAL sidecar path (`<db_path>-wal`).
fn wal_sidecar_path(base: &Path) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push("-wal");
    PathBuf::from(os)
}

/// Returns the SQLite SHM sidecar path (`<db_path>-shm`).
fn shm_sidecar_path(base: &Path) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push("-shm");
    PathBuf::from(os)
}

/// Validates that `candidate_bin_rel_path` is strictly a safe relative path composed solely of
/// normal path segments (rejecting empty paths, NUL bytes, backslashes, absolute paths, `.`, `..`).
pub fn validate_candidate_bin_rel_path(
    candidate_bin_rel_path: &str,
) -> Result<PathBuf, LauncherError> {
    if candidate_bin_rel_path.is_empty()
        || candidate_bin_rel_path.contains('\0')
        || candidate_bin_rel_path.contains('\\')
    {
        return Err(LauncherError::InvalidCandidateBinaryPath(
            candidate_bin_rel_path.to_owned(),
        ));
    }
    let rel = Path::new(candidate_bin_rel_path);
    if rel.is_absolute() {
        return Err(LauncherError::InvalidCandidateBinaryPath(format!(
            "absolute path forbidden: '{candidate_bin_rel_path}'"
        )));
    }
    let mut normalized = PathBuf::new();
    let mut segment_count = 0usize;
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                normalized.push(seg);
                segment_count += 1;
            }
            Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_)
            | Component::CurDir => {
                return Err(LauncherError::InvalidCandidateBinaryPath(format!(
                    "non-normal path component forbidden: '{candidate_bin_rel_path}'"
                )));
            }
        }
    }
    if segment_count == 0 {
        return Err(LauncherError::InvalidCandidateBinaryPath(
            "empty relative candidate binary path".to_owned(),
        ));
    }
    Ok(normalized)
}

/// Resolves and verifies that `candidate_bin_rel_path` refers strictly to a regular non-symlink
/// file extracted from the TUF-verified archive inside `inactive_dir`.
fn resolve_verified_candidate_bin_in_slot(
    inactive_dir: &Path,
    candidate_bin_rel_path: &str,
    extracted_files: &BTreeSet<PathBuf>,
) -> Result<PathBuf, LauncherError> {
    let normalized_rel = validate_candidate_bin_rel_path(candidate_bin_rel_path)?;
    if !extracted_files.contains(&normalized_rel) {
        return Err(LauncherError::InvalidCandidateBinaryPath(format!(
            "candidate binary '{}' was not part of the TUF-verified .aup bundle",
            normalized_rel.display()
        )));
    }
    let joined = inactive_dir.join(&normalized_rel);
    let meta = fs::symlink_metadata(&joined).map_err(|_| {
        LauncherError::InvalidCandidateBinaryPath(format!(
            "candidate binary missing in slot: {}",
            joined.display()
        ))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(LauncherError::InvalidCandidateBinaryPath(format!(
            "candidate binary must be a regular non-symlink file inside slot: {}",
            joined.display()
        )));
    }
    let canon_slot =
        fs::canonicalize(inactive_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
    let canon_bin = fs::canonicalize(&joined).map_err(|e| LauncherError::Io(e.to_string()))?;
    if !canon_bin.starts_with(&canon_slot) || canon_bin == canon_slot {
        return Err(LauncherError::InvalidCandidateBinaryPath(format!(
            "canonical candidate binary '{}' escapes slot '{}'",
            canon_bin.display(),
            canon_slot.display()
        )));
    }
    Ok(canon_bin)
}

/// Reads which [`SlotId`] the persisted `<state_dir>/current` pointer currently targets.
pub fn read_current_pointer_slot(state_dir: &Path) -> Result<Option<SlotId>, LauncherError> {
    let current_path = state_dir.join("current");
    let target_path = {
        #[cfg(unix)]
        {
            match fs::read_link(&current_path) {
                Ok(p) => p,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(LauncherError::Io(e.to_string())),
            }
        }
        #[cfg(not(unix))]
        {
            match fs::read_to_string(&current_path) {
                Ok(s) => PathBuf::from(s.trim()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(LauncherError::Io(e.to_string())),
            }
        }
    };
    let name = target_path.file_name().and_then(|n| n.to_str());
    match name {
        Some("slot_a") => Ok(Some(SlotId::SlotA)),
        Some("slot_b") => Ok(Some(SlotId::SlotB)),
        _ => Err(LauncherError::Io(format!(
            "unrecognized current slot pointer target: {}",
            target_path.display()
        ))),
    }
}

/// Extracts a Zip-Slip-verified `.aup` archive into `dest_slot_dir` (replacing any stale contents)
/// and returns the set of normalized relative file paths extracted from the archive.
fn extract_verified_aup_to_slot(
    archive_path: &Path,
    dest_slot_dir: &Path,
) -> Result<BTreeSet<PathBuf>, LauncherError> {
    audit_archive_paths_no_zip_slip(archive_path)?;
    if dest_slot_dir.exists() {
        fs::remove_dir_all(dest_slot_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
    }
    fs::create_dir_all(dest_slot_dir).map_err(|e| LauncherError::Io(e.to_string()))?;

    let mut extracted_files = BTreeSet::new();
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
        let out_path = dest_slot_dir.join(&rel);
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
        extracted_files.insert(rel);
    }
    Ok(extracted_files)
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

    /// Applies a TUF-verified `.aup` bundle to the inactive slot (`Slot B`), creates a
    /// pre-migration backup of `db_path` (including any live `-wal` sidecar while holding the
    /// exclusive `.aifina.lock`), spawns the candidate binary (`candidate_bin_rel_path`, strictly
    /// contained inside the extracted inactive slot) with
    /// `--migrate-and-selftest --health-pipe <pipe> --db <db_path>` under the hard watchdog,
    /// and atomically commits or rolls back both the slot pointer and database + WAL state.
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

        // Validate candidate executable path syntax strictly BEFORE mutating slots or DB.
        validate_candidate_bin_rel_path(candidate_bin_rel_path)?;

        // Reconcile `current` pointer vs `slot_state.json` to recover safely from any prior crash.
        let mut state = self.reconcile_state()?;

        // Reject already-quarantined candidate versions immediately.
        if state.quarantine_versions.contains(&bundle.target_version) {
            return Err(LauncherError::VersionQuarantined(
                bundle.target_version.clone(),
            ));
        }

        // 1. `409 Busy` gate: refuse update if active CommandBus work or live `.aifina.lock` exists.
        // Hold the exclusive `StorageSafetyGuard` continuously across extraction & pre-migration
        // backup so no concurrent writer can mutate DB or `-wal` before the snapshot finishes!
        if active_commands_count > 0 {
            return Err(LauncherError::CoreBusy(format!(
                "{active_commands_count} active command(s) in flight"
            )));
        }
        let db_lock_guard = if db_path.exists() {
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

        // 2. Stage & extract verified `.aup` into inactive slot (hard-guarding against wiping `current`).
        let inactive_slot = state.active_slot.inactive();
        if read_current_pointer_slot(&self.state_dir)? == Some(inactive_slot) {
            return Err(LauncherError::Io(format!(
                "refusing to overwrite active current slot {:?}",
                inactive_slot
            )));
        }
        let inactive_dir = self.slot_dir(inactive_slot);
        let extracted_files = extract_verified_aup_to_slot(&bundle.bundle_path, &inactive_dir)?;

        // Verify candidate binary exists inside the extracted TUF bundle & canonical slot dir
        // strictly BEFORE creating backups or running migration.
        let candidate_bin = resolve_verified_candidate_bin_in_slot(
            &inactive_dir,
            candidate_bin_rel_path,
            &extracted_files,
        )?;

        // 3. Create pre-migration backup of `db_path` AND any `<db_path>-wal` sidecar while still
        // holding the exclusive `StorageSafetyGuard` (preventing WAL loss / TOCTOU races).
        let backup_dir = self.state_dir.join("backups");
        fs::create_dir_all(&backup_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
        let backup_path = backup_dir.join(format!(
            "pre_migration_{}_to_{}.aifina-backup",
            state.active_version, bundle.target_version
        ));
        let backup_wal_path = wal_sidecar_path(&backup_path);
        let _ = fs::remove_file(&backup_wal_path);
        if db_path.exists() {
            let tmp_db_bak = backup_path.with_extension("backup.tmp");
            fs::copy(db_path, &tmp_db_bak).map_err(|e| LauncherError::Io(e.to_string()))?;
            File::open(&tmp_db_bak)
                .and_then(|f| f.sync_all())
                .map_err(|e| LauncherError::Io(e.to_string()))?;
            atomic_replace_file(&tmp_db_bak, &backup_path)
                .map_err(|e| LauncherError::Io(e.to_string()))?;

            let db_wal = wal_sidecar_path(db_path);
            if db_wal.exists() {
                let tmp_wal_bak = backup_wal_path.with_extension("wal.tmp");
                fs::copy(&db_wal, &tmp_wal_bak).map_err(|e| LauncherError::Io(e.to_string()))?;
                File::open(&tmp_wal_bak)
                    .and_then(|f| f.sync_all())
                    .map_err(|e| LauncherError::Io(e.to_string()))?;
                atomic_replace_file(&tmp_wal_bak, &backup_wal_path)
                    .map_err(|e| LauncherError::Io(e.to_string()))?;
            }
        }

        // Release exclusive DB lock ONLY after the pre-migration backup (DB + WAL) is synced to
        // disk, immediately prior to launching the candidate migration binary.
        drop(db_lock_guard);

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

        // 5. Spawn verified candidate `--migrate-and-selftest --health-pipe <path> --db <db_path>`
        // under the hard watchdog.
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
        }
    }

    fn rollback_slot_and_db(
        &self,
        state: &mut SlotState,
        db_path: &Path,
        backup_path: &Path,
        failed_version: &str,
    ) -> Result<(), LauncherError> {
        // Re-acquire exclusive `.aifina.lock` while restoring DB & WAL sidecars.
        let _restore_lock = if db_path.exists() || db_path.parent().is_some_and(Path::exists) {
            Some(
                StorageSafetyGate::check(db_path, true)
                    .map_err(|e| LauncherError::Io(format!("rollback lock failed: {e}")))?,
            )
        } else {
            None
        };

        // Always remove stale migration `-shm` index first so SQLite rebuilds it cleanly.
        let db_shm = shm_sidecar_path(db_path);
        if db_shm.exists() {
            let _ = fs::remove_file(&db_shm);
        }

        // Restore main DB AND WAL sidecar state atomically from pre-migration snapshot.
        if backup_path.exists() {
            let tmp_restore = db_path.with_extension("restore.tmp");
            fs::copy(backup_path, &tmp_restore).map_err(|e| LauncherError::Io(e.to_string()))?;
            File::open(&tmp_restore)
                .and_then(|f| f.sync_all())
                .map_err(|e| LauncherError::Io(e.to_string()))?;
            atomic_replace_file(&tmp_restore, db_path)
                .map_err(|e| LauncherError::Io(e.to_string()))?;

            let db_wal = wal_sidecar_path(db_path);
            let backup_wal = wal_sidecar_path(backup_path);
            if backup_wal.exists() {
                let tmp_wal = db_wal.with_extension("wal.restore.tmp");
                fs::copy(&backup_wal, &tmp_wal).map_err(|e| LauncherError::Io(e.to_string()))?;
                File::open(&tmp_wal)
                    .and_then(|f| f.sync_all())
                    .map_err(|e| LauncherError::Io(e.to_string()))?;
                atomic_replace_file(&tmp_wal, &db_wal)
                    .map_err(|e| LauncherError::Io(e.to_string()))?;
            } else if db_wal.exists() {
                // Pre-migration DB had no `-wal`: delete any migration WAL left behind!
                fs::remove_file(&db_wal).map_err(|e| LauncherError::Io(e.to_string()))?;
            }
            #[cfg(unix)]
            if let Some(parent) = db_path.parent()
                && let Ok(dir) = File::open(parent)
            {
                let _ = dir.sync_all();
            }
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
