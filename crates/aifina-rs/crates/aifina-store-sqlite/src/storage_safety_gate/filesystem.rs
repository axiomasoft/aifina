use super::*;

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
pub(super) fn check_kernel_filesystem(canonical_path: &Path) -> Result<String, StorageSafetyError> {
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
