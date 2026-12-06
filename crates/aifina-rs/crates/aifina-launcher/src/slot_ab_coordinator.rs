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

/// Atomically writes `slot_state.json` (`tmp + fsync + rename + parent dir fsync` on POSIX).
pub fn commit_slot_state_atomic(state_path: &Path, state: &SlotState) -> std::io::Result<()> {
    if let Some(parent) = state_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = state_path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        state_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("slot_state.json"),
        std::process::id(),
        LAUNCHER_TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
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
/// file extracted from the TUF-verified archive inside `inactive_dir`, and re-verifies its
/// SHA-256 digest against the exact entry extracted from the verified bundle (`B3`).
fn resolve_verified_candidate_bin_in_slot(
    inactive_dir: &Path,
    candidate_bin_rel_path: &str,
    extracted_files: &BTreeMap<PathBuf, [u8; 32]>,
) -> Result<PathBuf, LauncherError> {
    let normalized_rel = validate_candidate_bin_rel_path(candidate_bin_rel_path)?;
    let Some(expected_digest) = extracted_files.get(&normalized_rel) else {
        return Err(LauncherError::InvalidCandidateBinaryPath(format!(
            "candidate binary '{}' was not part of the TUF-verified .aup bundle",
            normalized_rel.display()
        )));
    };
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
    let on_disk = fs::read(&canon_bin).map_err(|e| LauncherError::Io(e.to_string()))?;
    let actual_digest: [u8; 32] = Sha256::digest(&on_disk).into();
    if &actual_digest != expected_digest {
        return Err(TufVerifyError::DigestMismatch {
            expected: hex::encode(expected_digest),
            actual: hex::encode(actual_digest),
        }
        .into());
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

/// Opens `bundle.bundle_path` EXACTLY ONCE, verifies its exact byte size and SHA-256 digest
/// against the TUF-verified metadata in `bundle` (`B3`: eliminates staging TOCTOU), audits all
/// archive entries for Zip-Slip on that verified byte buffer, and extracts into `dest_slot_dir`,
/// returning a map of normalized relative file paths to their SHA-256 digests.
fn extract_verified_aup_to_slot(
    bundle: &VerifiedAupBundle,
    dest_slot_dir: &Path,
) -> Result<BTreeMap<PathBuf, [u8; 32]>, LauncherError> {
    if bundle.sha256_hex.len() != 64 || !bundle.sha256_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(TufVerifyError::DigestMismatch {
            expected: bundle.sha256_hex.clone(),
            actual: "<invalid-expected-sha256>".to_owned(),
        }
        .into());
    }

    // Single-open read bounded strictly to `bundle.size_bytes + 1` to detect size inflation/swap.
    let file = File::open(&bundle.bundle_path).map_err(|e| LauncherError::Io(e.to_string()))?;
    let mut archive_bytes = Vec::new();
    file.take(bundle.size_bytes.saturating_add(1))
        .read_to_end(&mut archive_bytes)
        .map_err(|e| LauncherError::Io(e.to_string()))?;

    let actual_len = archive_bytes.len() as u64;
    if actual_len != bundle.size_bytes {
        return Err(TufVerifyError::SizeMismatch {
            expected: bundle.size_bytes,
            actual: actual_len,
        }
        .into());
    }

    let actual_sha256 = hex::encode(Sha256::digest(&archive_bytes));
    if !actual_sha256.eq_ignore_ascii_case(&bundle.sha256_hex) {
        return Err(TufVerifyError::DigestMismatch {
            expected: bundle.sha256_hex.clone(),
            actual: actual_sha256,
        }
        .into());
    }

    // Audit & extract strictly from the digest-verified in-memory slice (zero path reopen!).
    audit_archive_reader_no_zip_slip(Cursor::new(&archive_bytes))?;

    if dest_slot_dir.exists() {
        fs::remove_dir_all(dest_slot_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
    }
    fs::create_dir_all(dest_slot_dir).map_err(|e| LauncherError::Io(e.to_string()))?;

    let mut extracted_files = BTreeMap::new();
    let mut zip = ZipArchive::new(Cursor::new(&archive_bytes))
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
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
        let entry_digest: [u8; 32] = Sha256::digest(&buf).into();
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
        extracted_files.insert(rel, entry_digest);
    }
    Ok(extracted_files)
}

/// Ensures `db_path` is 100% self-contained (zero uncheckpointed `-wal` frames) before taking
/// the single-file pre-migration snapshot (`B4`):
/// - Plaintext SQLite DB: runs `PRAGMA wal_checkpoint(TRUNCATE);` directly under `lock_guard`.
/// - Encrypted `sqlite3mc` DB with `checkpoint_dek`: runs `PRAGMA wal_checkpoint(TRUNCATE);` via
///   `checkpoint_wal_truncate_with_lock` without ever releasing `lock_guard`.
/// - Encrypted DB with non-empty `-wal` and no DEK: fails closed with `LauncherError::CoreBusy`
///   so a split `(db, wal)` snapshot can never be created or partially restored on crash.
fn ensure_self_contained_db_before_snapshot(
    db_path: &Path,
    lock_guard: &StorageSafetyGuard,
    checkpoint_dek: Option<&Zeroizing<[u8; 32]>>,
) -> Result<(), LauncherError> {
    let db_wal = wal_sidecar_path(db_path);
    let db_shm = shm_sidecar_path(db_path);

    let mut header = [0u8; 16];
    let is_plaintext_sqlite = File::open(db_path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok()
        && &header == b"SQLite format 3\0";

    if is_plaintext_sqlite {
        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|e| LauncherError::Io(format!("SQLite WAL checkpoint open failed: {e}")))?;
        let (busy, log, checkpointed): (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|e| {
                LauncherError::Io(format!("PRAGMA wal_checkpoint(TRUNCATE) failed: {e}"))
            })?;
        drop(conn);
        if busy != 0 || log != checkpointed {
            return Err(LauncherError::CoreBusy(format!(
                "WAL checkpoint incomplete before snapshot: busy={busy}, log={log}, checkpointed={checkpointed}"
            )));
        }
    } else if let Some(dek) = checkpoint_dek {
        match checkpoint_wal_truncate_with_lock(db_path, dek, lock_guard) {
            Ok(_) => {}
            Err(SqliteOpenError::WalCheckpointIncomplete {
                busy,
                log,
                checkpointed,
            }) => {
                return Err(LauncherError::CoreBusy(format!(
                    "encrypted WAL checkpoint incomplete before snapshot: busy={busy}, log={log}, checkpointed={checkpointed}"
                )));
            }
            Err(e) => {
                return Err(LauncherError::Io(format!(
                    "encrypted WAL checkpoint failed before snapshot: {e}"
                )));
            }
        }
    }

    if db_wal.exists() {
        let wal_len = fs::metadata(&db_wal)
            .map_err(|e| LauncherError::Io(e.to_string()))?
            .len();
        if wal_len > 0 {
            return Err(LauncherError::CoreBusy(format!(
                "uncheckpointed -wal sidecar ({wal_len} bytes) present; flush WAL via shutdown_graceful / PRAGMA wal_checkpoint(TRUNCATE) before applying update"
            )));
        }
        let _ = fs::remove_file(&db_wal);
    }
    if db_shm.exists() {
        let _ = fs::remove_file(&db_shm);
    }
    #[cfg(unix)]
    if let Some(parent) = db_path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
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
