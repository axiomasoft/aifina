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

/// Returns `Some(name)` if `magic` matches a forbidden Linux kernel network filesystem magic.
#[must_use]
pub const fn blocked_linux_fs_magic_name(magic: u64) -> Option<&'static str> {
    match magic {
        LINUX_NFS_SUPER_MAGIC => Some("NFS_SUPER_MAGIC (0x6969)"),
        LINUX_SMB2_MAGIC_NUMBER => Some("SMB2_MAGIC_NUMBER (0xFE534D42)"),
        LINUX_CIFS_MAGIC_NUMBER => Some("CIFS_MAGIC_NUMBER (0xFF534D42)"),
        LINUX_SMB_SUPER_MAGIC => Some("SMB_SUPER_MAGIC (0x517B)"),
        LINUX_AFS_SUPER_MAGIC => Some("AFS_SUPER_MAGIC (0x5346414F)"),
        LINUX_CODA_SUPER_MAGIC => Some("CODA_SUPER_MAGIC (0x73757245)"),
        LINUX_V9FS_MAGIC => Some("V9FS_MAGIC (0x01021997)"),
        _ => None,
    }
}

/// Returns `true` if a Windows reparse tag falls in the Cloud Files API range (`0x9000001A..=0x9000601A`).
#[must_use]
pub const fn is_blocked_windows_cloud_reparse_tag(tag: u32) -> bool {
    tag >= WIN32_REPARSE_TAG_CLOUD_MIN && tag <= WIN32_REPARSE_TAG_CLOUD_MAX
}

/// Returns `true` if a Windows `GetDriveTypeW` result indicates a remote/network drive (`DRIVE_REMOTE`).
#[must_use]
pub const fn is_blocked_windows_drive_type(drive_type: u32) -> bool {
    drive_type == WIN32_DRIVE_REMOTE
}

/// Returns `true` if Windows file attributes + reparse tag indicate a CFAPI / OneDrive cloud-synced
/// directory or dehydrated placeholder file.
#[must_use]
pub const fn is_blocked_windows_cloud_attributes(file_attrs: u32, reparse_tag: u32) -> bool {
    let cfapi_reparse = (file_attrs & WIN32_FILE_ATTRIBUTE_REPARSE_POINT) != 0
        && is_blocked_windows_cloud_reparse_tag(reparse_tag);
    let cloud_recall = (file_attrs
        & (WIN32_FILE_ATTRIBUTE_RECALL_ON_OPEN | WIN32_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS))
        != 0;
    cfapi_reparse || cloud_recall
}

/// Classification of a Windows path string (distinguishing local verbatim `\\?\C:\...` paths from
/// UNC network paths `\\server\share` / `\\?\UNC\server\share`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsPathKind {
    /// UNC network share (`\\server\share`, `//server/share`, `\\?\UNC\...`, `\\.\UNC\...`).
    UncNetwork,
    /// Local or mapped drive letter root (e.g. `C:\`) requiring `GetDriveTypeW` verification.
    DriveRoot(String),
    /// Relative or non-drive path without UNC prefix.
    Other,
}

/// Classifies a Windows path string accurately so `std::fs::canonicalize`'s verbatim local prefix
/// (`\\?\C:\...`) is NOT misclassified as a UNC network share (`\\server\share`).
#[must_use]
pub fn classify_windows_path(path_str: &str) -> WindowsPathKind {
    let trimmed = path_str.trim();
    if let Some(rest) = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix(r"\\.\"))
    {
        if rest.len() >= 4
            && rest[..3].eq_ignore_ascii_case("UNC")
            && (rest.as_bytes()[3] == b'\\' || rest.as_bytes()[3] == b'/')
        {
            return WindowsPathKind::UncNetwork;
        }
        let b = rest.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            let letter = char::from(b[0].to_ascii_uppercase());
            return WindowsPathKind::DriveRoot(format!("{letter}:\\"));
        }
        return WindowsPathKind::Other;
    }

    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return WindowsPathKind::UncNetwork;
    }

    let b = trimmed.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let letter = char::from(b[0].to_ascii_uppercase());
        return WindowsPathKind::DriveRoot(format!("{letter}:\\"));
    }

    WindowsPathKind::Other
}

/// Evaluates macOS `statfs` filesystem name and `f_flags` (`MNT_LOCAL`), returning `Some(reason)`
/// if the volume is a blocked network filesystem or lacks `MNT_LOCAL`.
#[must_use]
pub fn detect_blocked_macos_fs(fs_type_name: &str, f_flags: u32) -> Option<String> {
    let lower = fs_type_name.trim().to_ascii_lowercase();
    if BLOCKED_MOUNT_FS_TYPES.contains(&lower.as_str()) {
        return Some(format!("macOS blocked network FS '{lower}'"));
    }
    if (f_flags & MACOS_MNT_LOCAL) == 0 {
        return Some(format!(
            "macOS non-local volume '{lower}' lacks MNT_LOCAL flag (f_flags=0x{f_flags:X})"
        ));
    }
    None
}

/// Parses Linux `/proc/self/mountinfo` text, locates the most specific mountpoint covering
/// `canonical_path`, and returns `Some((mount_point, fs_type))` if its filesystem type is a
/// blocked network or cloud FUSE filesystem.
#[must_use]
pub fn detect_blocked_mountinfo_fs(
    mountinfo_content: &str,
    canonical_path: &Path,
) -> Option<(String, String)> {
    let target_str = canonical_path.to_string_lossy();
    let mut best_match: Option<(usize, String, String)> = None;

    for line in mountinfo_content.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let left_fields: Vec<&str> = left.split_whitespace().collect();
        if left_fields.len() < 5 {
            continue;
        }
        let mount_point = unescape_mountinfo_path(left_fields[4]);
        let right_fields: Vec<&str> = right.split_whitespace().collect();
        let Some(&fs_type) = right_fields.first() else {
            continue;
        };

        let matches = if mount_point == "/" {
            target_str.starts_with('/')
        } else {
            target_str.as_ref() == mount_point
                || target_str
                    .strip_prefix(mount_point.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        };

        if matches {
            let len = mount_point.len();
            if best_match
                .as_ref()
                .is_none_or(|(best_len, _, _)| len > *best_len)
            {
                best_match = Some((len, mount_point, fs_type.to_owned()));
            }
        }
    }

    if let Some((_, mount_point, fs_type)) = best_match {
        let lower = fs_type.to_ascii_lowercase();
        if BLOCKED_MOUNT_FS_TYPES.contains(&lower.as_str()) {
            return Some((mount_point, fs_type));
        }
    }
    None
}

fn unescape_mountinfo_path(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// Step 1: Resolves the canonical filesystem path of `db_path` (including symlinks on the parent
/// directory and on `db_path` itself if it already exists).
pub fn canonicalize_db_path(db_path: &Path) -> Result<PathBuf, StorageSafetyError> {
    if db_path.as_os_str().is_empty() {
        return Err(StorageSafetyError::StorageIo(
            "empty database path".to_owned(),
        ));
    }

    if db_path.exists() {
        return fs::canonicalize(db_path).map_err(|err| {
            StorageSafetyError::StorageIo(format!(
                "failed to canonicalize existing db path '{}': {err}",
                db_path.display()
            ))
        });
    }

    let file_name = db_path.file_name().ok_or_else(|| {
        StorageSafetyError::StorageIo(format!(
            "database path '{}' has no filename component",
            db_path.display()
        ))
    })?;

    // Check if db_path itself is a dangling symlink pointing somewhere unsafe.
    if let Ok(meta) = fs::symlink_metadata(db_path)
        && meta.file_type().is_symlink()
        && let Ok(target) = fs::read_link(db_path)
    {
        let resolved_target = if target.is_absolute() {
            target
        } else {
            db_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(target)
        };
        return canonicalize_db_path(&resolved_target);
    }

    let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
    let parent_probe = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };

    // Walk up until we find an existing ancestor to canonicalize, collecting trailing components.
    let mut missing_tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = parent_probe.to_path_buf();
    while !cursor.exists() {
        if let Some(name) = cursor.file_name() {
            missing_tail.push(name.to_os_string());
        }
        match cursor.parent() {
            Some(p) if !p.as_os_str().is_empty() => cursor = p.to_path_buf(),
            _ => {
                return Err(StorageSafetyError::StorageIo(format!(
                    "no existing ancestor found for '{}'",
                    db_path.display()
                )));
            }
        }
    }

    let mut canonical = fs::canonicalize(&cursor).map_err(|err| {
        StorageSafetyError::StorageIo(format!(
            "failed to canonicalize parent '{}': {err}",
            cursor.display()
        ))
    })?;
    for seg in missing_tail.into_iter().rev() {
        canonical.push(seg);
    }
    canonical.push(file_name);

    // Final sanity check: canonical path must have no ParentDir components.
    if canonical
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(StorageSafetyError::StorageIo(format!(
            "canonical path still contains '..': '{}'",
            canonical.display()
        )));
    }
    Ok(canonical)
}

/// Step 2: Kernel filesystem check on Linux/macOS/Windows.
fn check_kernel_filesystem(canonical_path: &Path) -> Result<String, StorageSafetyError> {
    // Probe the existing parent directory (or canonical_path if it already exists).
    let probe_path = existing_probe_path(canonical_path)?;

    #[cfg(target_os = "linux")]
    {
        let stat = nix::sys::statfs::statfs(&probe_path).map_err(|err| {
            StorageSafetyError::StorageIo(format!(
                "statfs('{}') failed: {err}",
                probe_path.display()
            ))
        })?;
        let magic_raw = stat.filesystem_type().0;
        let magic = u64::try_from(magic_raw).unwrap_or(magic_raw as u64);
        if let Some(blocked_name) = blocked_linux_fs_magic_name(magic) {
            return Err(StorageSafetyError::NetworkFsBlocked(format!(
                "path '{}' resides on blocked kernel network FS {blocked_name}",
                canonical_path.display()
            )));
        }

        if let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo")
            && let Some((mp, fs_type)) = detect_blocked_mountinfo_fs(&mountinfo, canonical_path)
        {
            return Err(StorageSafetyError::NetworkFsBlocked(format!(
                "path '{}' resides on blocked mount '{mp}' (fs_type='{fs_type}')",
                canonical_path.display()
            )));
        }

        Ok(format!("linux_statfs (magic=0x{magic:X})"))
    }

    #[cfg(target_os = "macos")]
    {
        let path_str = canonical_path.to_string_lossy();
        if path_str.contains("/Library/CloudStorage/") {
            return Err(StorageSafetyError::CloudSyncBlocked(format!(
                "macOS CloudStorage path blocked: '{}'",
                canonical_path.display()
            )));
        }
        let (fs_name, f_flags) = macos_statfs_info(&probe_path)?;
        if let Some(reason) = detect_blocked_macos_fs(&fs_name, f_flags) {
            return Err(StorageSafetyError::NetworkFsBlocked(reason));
        }
        Ok(format!("{fs_name} (f_flags=0x{f_flags:X})"))
    }

    #[cfg(target_os = "windows")]
    {
        windows_check_kernel_fs(&probe_path, canonical_path)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let s = probe_path.to_string_lossy();
        if s.starts_with("\\\\") || s.starts_with("//") {
            return Err(StorageSafetyError::NetworkFsBlocked(format!(
                "UNC network path blocked: '{s}'"
            )));
        }
        Ok("local".to_owned())
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn macos_statfs_info(probe_path: &Path) -> Result<(String, u32), StorageSafetyError> {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(probe_path.as_os_str().as_bytes()).map_err(|err| {
        StorageSafetyError::StorageIo(format!("path contains interior NUL byte: {err}"))
    })?;
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is a valid NUL-terminated path and `stat` is valid writable storage for `libc::statfs`.
    let rc = unsafe { libc::statfs(c_path.as_ptr(), &raw mut stat) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(StorageSafetyError::StorageIo(format!(
            "macOS statfs('{}') failed: {err}",
            probe_path.display()
        )));
    }
    // SAFETY: `f_fstypename` is a NUL-terminated char array populated by macOS `statfs(2)`.
    let fs_name = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    Ok((fs_name, stat.f_flags))
}

#[cfg(target_os = "windows")]
mod win32_native {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    use super::{
        StorageSafetyError, WindowsPathKind, classify_windows_path,
        is_blocked_windows_cloud_attributes, is_blocked_windows_drive_type,
    };

    const INVALID_HANDLE_VALUE: isize = -1;
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    const ERROR_LOCK_VIOLATION: u32 = 33;
    const ERROR_IO_PENDING: u32 = 997;

    #[repr(C)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    struct Win32FindDataW {
        dw_file_attributes: u32,
        ft_creation_time: FileTime,
        ft_last_access_time: FileTime,
        ft_last_write_time: FileTime,
        n_file_size_high: u32,
        n_file_size_low: u32,
        dw_reserved0: u32,
        dw_reserved1: u32,
        c_file_name: [u16; 260],
        c_alternate_file_name: [u16; 14],
    }

    #[repr(C)]
    pub(super) struct Win32Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: isize,
    }

    impl Win32Overlapped {
        pub(super) const fn zeroed() -> Self {
            Self {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: 0,
            }
        }
    }

    #[allow(unsafe_code)]
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
        fn FindFirstFileW(
            lp_file_name: *const u16,
            lp_find_file_data: *mut Win32FindDataW,
        ) -> isize;
        fn FindClose(h_find_file: isize) -> i32;
        fn LockFileEx(
            h_file: isize,
            dw_flags: u32,
            dw_reserved: u32,
            n_number_of_bytes_to_lock_low: u32,
            n_number_of_bytes_to_lock_high: u32,
            lp_overlapped: *mut Win32Overlapped,
        ) -> i32;
        fn UnlockFileEx(
            h_file: isize,
            dw_reserved: u32,
            n_number_of_bytes_to_unlock_low: u32,
            n_number_of_bytes_to_unlock_high: u32,
            lp_overlapped: *mut Win32Overlapped,
        ) -> i32;
        fn GetLastError() -> u32;
    }

    fn to_wide_nul(s: &std::ffi::OsStr) -> Vec<u16> {
        let mut wide: Vec<u16> = s.encode_wide().collect();
        wide.push(0);
        wide
    }

    #[allow(unsafe_code)]
    pub(super) fn check_kernel_fs(
        probe_path: &Path,
        canonical_path: &Path,
    ) -> Result<String, StorageSafetyError> {
        let path_str = probe_path.to_string_lossy();
        let drive_label = match classify_windows_path(&path_str) {
            WindowsPathKind::UncNetwork => {
                return Err(StorageSafetyError::NetworkFsBlocked(format!(
                    "Windows UNC network path blocked: '{}'",
                    canonical_path.display()
                )));
            }
            WindowsPathKind::DriveRoot(root) => {
                let wide_root = to_wide_nul(std::ffi::OsStr::new(&root));
                // SAFETY: `wide_root` is a valid NUL-terminated UTF-16 drive root string (e.g. `C:\`).
                let drive_type = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
                if is_blocked_windows_drive_type(drive_type) {
                    return Err(StorageSafetyError::NetworkFsBlocked(format!(
                        "Windows mapped network drive '{root}' blocked (DRIVE_REMOTE)"
                    )));
                }
                format!("win32_drive (root={root}, type={drive_type})")
            }
            WindowsPathKind::Other => "win32_local".to_owned(),
        };

        // Check CFAPI reparse tags (`0x9000001A..=0x9000601A`) and OneDrive recall attributes on
        // the target path and every ancestor directory up to the drive root.
        for ancestor in probe_path.ancestors() {
            if ancestor.file_name().is_none() {
                break;
            }
            let wide_path = to_wide_nul(ancestor.as_os_str());
            let mut find_data: Win32FindDataW = unsafe { std::mem::zeroed() };
            // SAFETY: `wide_path` is NUL-terminated UTF-16 and `find_data` is valid writable storage.
            let handle = unsafe { FindFirstFileW(wide_path.as_ptr(), &raw mut find_data) };
            if handle != INVALID_HANDLE_VALUE {
                // SAFETY: `handle` is a valid search handle returned by `FindFirstFileW`.
                unsafe {
                    let _ = FindClose(handle);
                }
                if is_blocked_windows_cloud_attributes(
                    find_data.dw_file_attributes,
                    find_data.dw_reserved0,
                ) {
                    return Err(StorageSafetyError::CloudSyncBlocked(format!(
                        "Windows CFAPI/OneDrive cloud placeholder blocked at '{}' (attrs=0x{:X}, reparse_tag=0x{:X})",
                        ancestor.display(),
                        find_data.dw_file_attributes,
                        find_data.dw_reserved0
                    )));
                }
            }
        }

        Ok(drive_label)
    }

    #[allow(unsafe_code)]
    pub(super) fn lock_file_exclusive_nonblock(
        file: &std::fs::File,
        lock_path: &Path,
    ) -> Result<(), StorageSafetyError> {
        let mut overlapped = Win32Overlapped::zeroed();
        let handle = file.as_raw_handle() as isize;
        // SAFETY: `handle` is an open Win32 file handle owned by `file` and `overlapped` is initialized.
        let ok = unsafe {
            LockFileEx(
                handle,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                u32::MAX,
                &raw mut overlapped,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        // SAFETY: `GetLastError` reads the calling thread's Win32 error code.
        let code = unsafe { GetLastError() };
        if code == ERROR_LOCK_VIOLATION || code == ERROR_IO_PENDING {
            Err(StorageSafetyError::LockContention(
                lock_path.display().to_string(),
            ))
        } else {
            Err(StorageSafetyError::StorageIo(format!(
                "Win32 LockFileEx failed on '{}' with error {code}",
                lock_path.display()
            )))
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn unlock_file(file: &std::fs::File) {
        let mut overlapped = Win32Overlapped::zeroed();
        let handle = file.as_raw_handle() as isize;
        // SAFETY: `handle` is an open Win32 file handle previously locked by `LockFileEx`.
        unsafe {
            let _ = UnlockFileEx(handle, 0, u32::MAX, u32::MAX, &raw mut overlapped);
        }
    }
}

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

// ============================================================================
// Step 4: Process-Wide Exclusive Lock Registry (`<canonical_db_path>.aifina.lock`)
// ============================================================================

#[cfg(unix)]
struct HeldLock {
    _flock: nix::fcntl::Flock<File>,
}

#[cfg(target_os = "windows")]
struct HeldLock {
    file: File,
}

#[cfg(target_os = "windows")]
impl Drop for HeldLock {
    fn drop(&mut self) {
        win32_native::unlock_file(&self.file);
    }
}

#[cfg(not(any(unix, target_os = "windows")))]
struct HeldLock {
    _file: File,
}

fn lock_registry() -> &'static Mutex<HashMap<PathBuf, HeldLock>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, HeldLock>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Computes the deterministic lock file path `<canonical_db_path>.aifina.lock`.
#[must_use]
pub fn lock_path_for(canonical_db_path: &Path) -> PathBuf {
    let mut os = canonical_db_path.as_os_str().to_os_string();
    os.push(".aifina.lock");
    PathBuf::from(os)
}

fn acquire_exclusive_lock_file(canonical_db_path: &Path) -> Result<PathBuf, StorageSafetyError> {
    let lock_path = lock_path_for(canonical_db_path);

    let mut reg = lock_registry().lock().map_err(|_| {
        StorageSafetyError::StorageIo("storage lock registry mutex poisoned".to_owned())
    })?;
    if reg.contains_key(&lock_path) {
        return Err(StorageSafetyError::LockContention(
            lock_path.display().to_string(),
        ));
    }

    if let Some(parent) = lock_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|err| {
            StorageSafetyError::StorageIo(format!(
                "failed to create parent directory for lock '{}': {err}",
                lock_path.display()
            ))
        })?;
    }

    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|err| {
            StorageSafetyError::StorageIo(format!(
                "failed to open lock file '{}': {err}",
                lock_path.display()
            ))
        })?;

    #[cfg(unix)]
    let held = {
        use nix::fcntl::{Flock, FlockArg};
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(flocked) => HeldLock { _flock: flocked },
            Err((_, nix::errno::Errno::EWOULDBLOCK)) => {
                return Err(StorageSafetyError::LockContention(
                    lock_path.display().to_string(),
                ));
            }
            Err((_, err)) => {
                return Err(StorageSafetyError::StorageIo(format!(
                    "flock(LOCK_EX | LOCK_NB) failed on '{}': {err}",
                    lock_path.display()
                )));
            }
        }
    };

    #[cfg(target_os = "windows")]
    let held = {
        win32_native::lock_file_exclusive_nonblock(&file, &lock_path)?;
        HeldLock { file }
    };

    #[cfg(not(any(unix, target_os = "windows")))]
    let held = HeldLock { _file: file };

    reg.insert(lock_path.clone(), held);
    Ok(lock_path)
}

/// Releases an exclusive `<db>.aifina.lock` previously acquired by `check_storage_safety` in this
/// process. Returns `true` if a lock entry was released.
pub fn release_storage_lock(db_path: &Path) -> bool {
    let canonical = canonicalize_db_path(db_path).unwrap_or_else(|_| db_path.to_path_buf());
    let lock_path = lock_path_for(&canonical);
    if let Ok(mut reg) = lock_registry().lock() {
        reg.remove(&lock_path).is_some()
    } else {
        false
    }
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
