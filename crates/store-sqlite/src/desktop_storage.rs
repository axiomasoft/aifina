//! Product checks around the SDK's canonical path, OS probes, markers and writer lock.
use std::path::{Path, PathBuf};

use crate::{StorageBranding, standalone_db_opener::SqliteOpenError};
use erp_sdk_store_sqlite::storage_safety_gate::{
    self as sdk, StorageSafetyError, StorageSafetyGuard, StorageSafetyReport, WindowsPathKind,
};

fn reject_remote(path: &Path) -> Result<(), StorageSafetyError> {
    let name = path
        .to_str()
        .ok_or_else(|| StorageSafetyError::StorageIo("non-UTF8 path".into()))?;
    let normalized = name.replace('\\', "/").to_lowercase();
    if sdk::classify_windows_path(name) == WindowsPathKind::UncNetwork
        || normalized.starts_with("smb:")
        || normalized.starts_with("cifs:")
        || normalized.starts_with("file:")
    {
        return Err(StorageSafetyError::NetworkFsBlocked(
            "local file path required".into(),
        ));
    }
    if normalized.split('/').any(|part| {
        part.starts_with("onedrive")
            || part.starts_with("dropbox")
            || part.starts_with("icloud")
            || part.starts_with("yandex.disk")
            || part.starts_with("яндекс.диск")
            || part == "mobile documents"
            || part == "com~apple~clouddocs"
    }) {
        return Err(StorageSafetyError::CloudSyncBlocked(
            "synchronized folder".into(),
        ));
    }
    Ok(())
}

fn checked_path(path: &Path) -> Result<PathBuf, StorageSafetyError> {
    reject_remote(path)?;
    let canonical = sdk::canonicalize_db_path(path)?;
    reject_remote(&canonical)?;
    // The SDK recognizes specific network FUSE drivers. Desktop also denies generic FUSE.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let probe = canonical
            .ancestors()
            .find(|p| p.exists())
            .ok_or_else(|| StorageSafetyError::StorageIo("no volume to probe".into()))?;
        let fs = nix::sys::statfs::statfs(probe)
            .map_err(|e| StorageSafetyError::StorageIo(e.to_string()))?;
        #[cfg(target_os = "linux")]
        let fuse = fs.filesystem_type().0 == 0x6573_5546;
        #[cfg(target_os = "macos")]
        let fuse = fs
            .filesystem_type_name()
            .to_ascii_lowercase()
            .contains("fuse");
        if fuse {
            return Err(StorageSafetyError::NetworkFsBlocked("FUSE".into()));
        }
    }
    Ok(canonical)
}

/// Extended pre-open guard for native databases.
pub struct StorageSafetyGate;
impl StorageSafetyGate {
    /// Validate the database and optionally keep its writer lock.
    pub fn check(path: &Path, lock: bool) -> Result<StorageSafetyGuard, StorageSafetyError> {
        Self::check_with_branding(path, lock, &StorageBranding::axioma_default())
    }

    /// Keep the SDK branding and RAII lock contract.
    pub fn check_with_branding(
        path: &Path,
        lock: bool,
        branding: &StorageBranding,
    ) -> Result<StorageSafetyGuard, StorageSafetyError> {
        sdk::StorageSafetyGate::check_with_branding(&checked_path(path)?, lock, branding)
    }
}

/// Diagnostic path for callers managing the lock explicitly.
pub fn check_storage_safety(
    path: &Path,
    lock: bool,
) -> Result<StorageSafetyReport, StorageSafetyError> {
    check_storage_safety_with_branding(path, lock, &StorageBranding::axioma_default())
}

/// Branded diagnostic path with the same checks as the opener.
pub fn check_storage_safety_with_branding(
    path: &Path,
    lock: bool,
    branding: &StorageBranding,
) -> Result<StorageSafetyReport, StorageSafetyError> {
    sdk::check_storage_safety_with_branding(&checked_path(path)?, lock, branding)
}

pub(crate) fn open_error(error: StorageSafetyError) -> SqliteOpenError {
    use StorageSafetyError::{CloudSyncBlocked, NetworkFsBlocked};
    if matches!(error, CloudSyncBlocked(_) | NetworkFsBlocked(_)) {
        let problem = serde_json::json!({
            "code":"axioma.infra.storage_unsafe_fs", "statusCode":error.ffi_status_code(),
            "action":{"id":"moveToLocalFolder", "label":"Перенести в локальную папку",
                "sidecars":["-wal","-shm"]}, "alternative":"openLanHub"
        });
        if let Ok(json) = aifina_core::canonicalize_jcs_string(&problem) {
            return SqliteOpenError::UnsafeFs(json);
        }
    }
    SqliteOpenError::UnsafeFs(error.to_string())
}

#[cfg(test)]
#[path = "storage_location_test.rs"]
mod tests;
