//! 4-step OS-level `StorageSafetyGate` barrier executed strictly before `sqlite3_open_v2`
//! (`ADR-005`, `Premortem К6`).
//!
//! 1. **Canonicalization:** resolves symlinks & bind mounts (`std::fs::canonicalize`).
//! 2. **Kernel filesystem inspection:** Linux `statfs(2)` magic table + `/proc/self/mountinfo`
//!    (Windows `DRIVE_REMOTE` & CFAPI reparse tags; macOS `MNT_LOCAL` & `~/Library/CloudStorage`).
//! 3. **User-space cloud sync detector:** walks every ancestor directory to the volume root for
//!    `.yandexdisk`, `.dropbox`, `.dropbox.cache`, `.stfolder`, `._sync_*.db`, and cloud folder names.
//! 4. **Inter-process exclusive non-blocking lock:** `<canonical_db_path>.aifina.lock` held in a
//!    process-wide registry via `flock(LOCK_EX | LOCK_NB)` (POSIX) / `LockFileEx` (Windows).

mod filesystem;
pub use filesystem::WindowsPathKind;
pub use filesystem::blocked_linux_fs_magic_name;
pub use filesystem::canonicalize_db_path;
use filesystem::check_kernel_filesystem;
pub use filesystem::classify_windows_path;
pub use filesystem::detect_blocked_macos_fs;
pub use filesystem::detect_blocked_mountinfo_fs;
pub use filesystem::is_blocked_windows_cloud_attributes;
pub use filesystem::is_blocked_windows_cloud_reparse_tag;
pub use filesystem::is_blocked_windows_drive_type;
mod file_lock;
use file_lock::acquire_exclusive_lock_file;
pub use file_lock::lock_path_for;
pub use file_lock::release_storage_lock;

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// FFI status code: network filesystem blocked (`AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED = 10`).
pub const AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED: i32 = 10;
/// FFI status code: cloud sync folder blocked (`AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED = 11`).
pub const AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED: i32 = 11;
/// FFI status code: exclusive lock already held (`AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION = 12`).
pub const AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION: i32 = 12;
/// FFI status code: storage I/O or canonicalization failure (`AIFINA_RS_ERR_STORAGE_IO = 13`).
pub const AIFINA_RS_ERR_STORAGE_IO: i32 = 13;

// ============================================================================
// Linux Kernel Network / Distributed Filesystem Magic Constants (`ADR-005`)
// ============================================================================

/// Linux `NFS_SUPER_MAGIC` (`0x6969`).
pub const LINUX_NFS_SUPER_MAGIC: u64 = 0x6969;
/// Linux `SMB2_MAGIC_NUMBER` (`0xFE534D42`).
pub const LINUX_SMB2_MAGIC_NUMBER: u64 = 0xFE53_4D42;
/// Linux `CIFS_MAGIC_NUMBER` (`0xFF534D42`).
pub const LINUX_CIFS_MAGIC_NUMBER: u64 = 0xFF53_4D42;
/// Linux legacy `SMB_SUPER_MAGIC` (`0x517B`).
pub const LINUX_SMB_SUPER_MAGIC: u64 = 0x517B;
/// Linux `AFS_SUPER_MAGIC` (`0x5346414F`).
pub const LINUX_AFS_SUPER_MAGIC: u64 = 0x5346_414F;
/// Linux `CODA_SUPER_MAGIC` (`0x73757245`).
pub const LINUX_CODA_SUPER_MAGIC: u64 = 0x7375_7245;
/// Linux `V9FS_MAGIC` (`0x01021997`).
pub const LINUX_V9FS_MAGIC: u64 = 0x0102_1997;

/// Windows Cloud Files API reparse tag range start (`IO_REPARSE_TAG_CLOUD`).
pub const WIN32_REPARSE_TAG_CLOUD_MIN: u32 = 0x9000_001A;
/// Windows Cloud Files API reparse tag range end (`IO_REPARSE_TAG_CLOUD_6`).
pub const WIN32_REPARSE_TAG_CLOUD_MAX: u32 = 0x9000_601A;
/// Windows `GetDriveTypeW` return value for network/remote drives (`DRIVE_REMOTE`).
pub const WIN32_DRIVE_REMOTE: u32 = 4;
/// Windows `FILE_ATTRIBUTE_REPARSE_POINT` (`0x0400`).
pub const WIN32_FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
/// Windows `FILE_ATTRIBUTE_RECALL_ON_OPEN` (`0x00040000`, cloud placeholder).
pub const WIN32_FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
/// Windows `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` (`0x00400000`, OneDrive/CFAPI dehydrated file).
pub const WIN32_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
/// macOS `MNT_LOCAL` mount flag (`0x00001000`, set only on local filesystems).
pub const MACOS_MNT_LOCAL: u32 = 0x0000_1000;

/// Blocked network/cloud filesystem type names from `/proc/self/mountinfo` (or macOS `statfs`).
const BLOCKED_MOUNT_FS_TYPES: &[&str] = &[
    "nfs",
    "nfs4",
    "cifs",
    "smbfs",
    "smb3",
    "webdav",
    "davfs",
    "davfs2",
    "afs",
    "afpfs",
    "coda",
    "9p",
    "fuse.sshfs",
    "fuse.rclone",
    "fuse.davfs",
    "fuse.davfs2",
    "fuse.gvfsd-fuse",
    "fuse.s3fs",
    "fuse.gcsfuse",
    "macfuse",
];

/// Exact signature marker filenames/directories placed by user-space cloud sync clients.
const CLOUD_SYNC_MARKERS: &[&str] = &[
    ".yandexdisk",
    ".dropbox",
    ".dropbox.cache",
    ".stfolder",
    ".owncloudsync.log",
];

/// Case-insensitive directory name prefixes indicating user-space cloud sync roots.
const CLOUD_SYNC_DIR_PREFIXES: &[&str] = &[
    "yandex.disk",
    "yandexdisk",
    "яндекс.диск",
    "onedrive",
    "dropbox",
    "iclouddrive",
    "icloud drive",
    "google drive",
    "nextcloud",
    "cloudstorage",
];

/// Errors returned by `StorageSafetyGate`.
#[derive(Debug, Error)]
pub enum StorageSafetyError {
    /// Target path resides on a network or cloud-mounted filesystem (`status 10`).
    #[error("network filesystem blocked: {0}")]
    NetworkFsBlocked(String),

    /// Target path resides inside a user-space cloud sync folder (`status 11`).
    #[error("cloud sync folder blocked: {0}")]
    CloudSyncBlocked(String),

    /// Exclusive `<db>.aifina.lock` is already held by another session or process (`status 12`).
    #[error("exclusive lock contention on '{0}'")]
    LockContention(String),

    /// Canonicalization, filesystem probe, or lock file I/O error (`status 13`).
    #[error("storage safety I/O error: {0}")]
    StorageIo(String),
}

impl StorageSafetyError {
    /// Maps this error to its deterministic C11 FFI status code (`aifina_rs_ffi.h`).
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        match self {
            Self::NetworkFsBlocked(_) => AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED,
            Self::CloudSyncBlocked(_) => AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED,
            Self::LockContention(_) => AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION,
            Self::StorageIo(_) => AIFINA_RS_ERR_STORAGE_IO,
        }
    }
}

/// Diagnostic JCS report returned by `check_storage_safety`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageSafetyReport {
    /// Whether all 4 steps succeeded.
    pub safe: bool,
    /// FFI status code (`0` on success, `10..=13` on block/error).
    pub status_code: i32,
    /// Canonicalized target database path.
    pub canonical_db_path: String,
    /// Canonical lock file path (`<canonical_db_path>.aifina.lock`) if acquired or checked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_path: Option<String>,
    /// Whether the exclusive OS lock is currently held by this process.
    pub exclusive_lock_acquired: bool,
    /// Detected filesystem type or magic hex (for audit diagnostics).
    pub detected_fs: String,
    /// Human-readable reason when blocked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[cfg(target_os = "windows")]
mod win32_native;

#[cfg(target_os = "windows")]
fn windows_check_kernel_fs(
    probe_path: &Path,
    canonical_path: &Path,
) -> Result<String, StorageSafetyError> {
    win32_native::check_kernel_fs(probe_path, canonical_path)
}

fn existing_probe_path(canonical_path: &Path) -> Result<PathBuf, StorageSafetyError> {
    let mut cur = canonical_path.to_path_buf();
    while !cur.exists() {
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p.to_path_buf(),
            _ => {
                return Err(StorageSafetyError::StorageIo(format!(
                    "no existing directory to probe for '{}'",
                    canonical_path.display()
                )));
            }
        }
    }
    Ok(cur)
}

/// Step 3: Walks every parent directory up to the volume root checking for user-space cloud
/// synchronizer markers (`.yandexdisk`, `.dropbox`, `.dropbox.cache`, `.stfolder`, `._sync_*.db`)
/// and cloud sync folder names (`Yandex.Disk*`, `OneDrive*`, `Dropbox*`, `iCloudDrive*`).
pub fn check_userspace_cloud_sync(canonical_path: &Path) -> Result<(), StorageSafetyError> {
    let start_dir = if canonical_path.is_dir() {
        canonical_path
    } else {
        canonical_path.parent().unwrap_or(canonical_path)
    };

    for ancestor in start_dir.ancestors() {
        if let Some(dir_name) = ancestor.file_name().and_then(|n| n.to_str()) {
            let lower = dir_name.to_lowercase();
            for prefix in CLOUD_SYNC_DIR_PREFIXES {
                if lower.starts_with(prefix) {
                    return Err(StorageSafetyError::CloudSyncBlocked(format!(
                        "cloud sync directory '{}' matched prefix '{prefix}'",
                        ancestor.display()
                    )));
                }
            }
        }

        if !ancestor.is_dir() {
            continue;
        }

        for marker in CLOUD_SYNC_MARKERS {
            let candidate = ancestor.join(marker);
            if candidate.exists() {
                return Err(StorageSafetyError::CloudSyncBlocked(format!(
                    "cloud sync marker '{}' detected in '{}'",
                    marker,
                    ancestor.display()
                )));
            }
        }

        // Check wildcard marker `._sync_*.db` (Nextcloud/ownCloud).
        if let Ok(entries) = fs::read_dir(ancestor) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && name.starts_with("._sync_")
                    && name.ends_with(".db")
                {
                    return Err(StorageSafetyError::CloudSyncBlocked(format!(
                        "cloud sync database marker '{name}' detected in '{}'",
                        ancestor.display()
                    )));
                }
            }
        }
    }

    Ok(())
}

/// Executes all 4 steps of `StorageSafetyGate` strictly before `sqlite3_open_v2`.
pub fn check_storage_safety(
    db_path: &Path,
    acquire_exclusive_lock: bool,
) -> Result<StorageSafetyReport, StorageSafetyError> {
    // Step 1: Path canonicalization (resolves symlinks & bind paths).
    let canonical = canonicalize_db_path(db_path)?;

    // Step 2: Kernel network / cloud filesystem detection.
    let detected_fs = check_kernel_filesystem(&canonical)?;

    // Step 3: User-space cloud sync markers & directory prefixes.
    check_userspace_cloud_sync(&canonical)?;

    // Step 4: Optional exclusive non-blocking OS lock on `<canonical_db_path>.aifina.lock`.
    let (lock_path_str, acquired) = if acquire_exclusive_lock {
        let lp = acquire_exclusive_lock_file(&canonical)?;
        (Some(lp.display().to_string()), true)
    } else {
        (Some(lock_path_for(&canonical).display().to_string()), false)
    };

    Ok(StorageSafetyReport {
        safe: true,
        status_code: 0,
        canonical_db_path: canonical.display().to_string(),
        lock_path: lock_path_str,
        exclusive_lock_acquired: acquired,
        detected_fs,
        reason: None,
    })
}

/// RAII guard returned by [`StorageSafetyGate::check`].
///
/// Automatically releases `<canonical_db_path>.aifina.lock` on [`Drop`] when
/// `acquire_exclusive_lock` was `true`.
#[derive(Debug)]
pub struct StorageSafetyGuard {
    canonical_db_path: PathBuf,
    exclusive_lock_acquired: bool,
    report: StorageSafetyReport,
}

impl StorageSafetyGuard {
    /// Returns the diagnostic [`StorageSafetyReport`] produced during verification.
    #[must_use]
    pub const fn report(&self) -> &StorageSafetyReport {
        &self.report
    }

    /// Returns the canonical database path verified by the gate.
    #[must_use]
    pub fn canonical_db_path(&self) -> &Path {
        &self.canonical_db_path
    }
}

impl Drop for StorageSafetyGuard {
    fn drop(&mut self) {
        if self.exclusive_lock_acquired {
            let _ = release_storage_lock(&self.canonical_db_path);
        }
    }
}

/// Entry-point facade enforcing the mandatory 4-step `StorageSafetyGate` strictly before
/// `rusqlite::Connection::open_with_flags` (`ADR-005`, `Premortem К6`).
pub struct StorageSafetyGate;

impl StorageSafetyGate {
    /// Validates `db_path` against network/cloud filesystems and optionally acquires the exclusive
    /// non-blocking `<canonical_db_path>.aifina.lock` guard.
    pub fn check(
        db_path: &Path,
        acquire_exclusive_lock: bool,
    ) -> Result<StorageSafetyGuard, StorageSafetyError> {
        let report = check_storage_safety(db_path, acquire_exclusive_lock)?;
        let canonical_db_path = PathBuf::from(&report.canonical_db_path);
        let exclusive_lock_acquired = report.exclusive_lock_acquired;
        Ok(StorageSafetyGuard {
            canonical_db_path,
            exclusive_lock_acquired,
            report,
        })
    }
}
