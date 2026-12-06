//! End-to-end system tests for `StorageSafetyGate` and `Pkcs11TokenBridge` in `aifina-ffi`
//! (legacy C11 FFI shim removed per `00-ARCHITECTURE-OVERRIDE.md`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use aifina_ffi::AIFINA_RS_OK;
use aifina_ffi::pkcs11_bridge::{AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE, Pkcs11TokenBridge};
use aifina_ffi::storage_safety_gate::{
    AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED, AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION,
    AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED, LINUX_AFS_SUPER_MAGIC, LINUX_CIFS_MAGIC_NUMBER,
    LINUX_CODA_SUPER_MAGIC, LINUX_NFS_SUPER_MAGIC, LINUX_SMB2_MAGIC_NUMBER, LINUX_V9FS_MAGIC,
    MACOS_MNT_LOCAL, StorageSafetyError, WIN32_DRIVE_REMOTE,
    WIN32_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, WIN32_FILE_ATTRIBUTE_REPARSE_POINT,
    WindowsPathKind, blocked_linux_fs_magic_name, check_storage_safety, classify_windows_path,
    detect_blocked_macos_fs, detect_blocked_mountinfo_fs, is_blocked_windows_cloud_attributes,
    is_blocked_windows_cloud_reparse_tag, is_blocked_windows_drive_type, lock_path_for,
    release_storage_lock,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn make_temp_dir(label: &str) -> Result<PathBuf, String> {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("aifina_p15_{label}_{pid}_{id}"));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

#[test]
fn local_temp_db_acquires_exclusive_lock_and_concurrent_call_returns_status_12()
-> Result<(), String> {
    let dir = make_temp_dir("local_lock")?;
    let db_path = dir.join("company.aifina");

    let report = check_storage_safety(&db_path, true).map_err(|e| e.to_string())?;
    assert!(report.safe);
    assert_eq!(report.status_code, AIFINA_RS_OK);
    assert!(report.exclusive_lock_acquired);
    let expected_lock = lock_path_for(Path::new(&report.canonical_db_path));
    assert!(expected_lock.exists());

    #[cfg(unix)]
    {
        let probe_file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&expected_lock)
            .map_err(|e| e.to_string())?;
        let probe_res =
            nix::fcntl::Flock::lock(probe_file, nix::fcntl::FlockArg::LockExclusiveNonblock);
        assert!(
            matches!(probe_res, Err((_, nix::errno::Errno::EWOULDBLOCK))),
            "expected kernel EWOULDBLOCK on independent file description"
        );
    }

    let contention = check_storage_safety(&db_path, true)
        .err()
        .ok_or_else(|| "expected LockContention on second exclusive lock".to_owned())?;
    assert_eq!(
        contention.ffi_status_code(),
        AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION
    );
    assert!(matches!(contention, StorageSafetyError::LockContention(_)));

    assert!(release_storage_lock(&db_path));

    let reacquired = check_storage_safety(&db_path, true).map_err(|e| e.to_string())?;
    assert!(reacquired.safe);
    assert!(release_storage_lock(&db_path));
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn symlink_to_yandexdisk_marker_and_onedrive_dir_blocked_with_status_11() -> Result<(), String> {
    let base = make_temp_dir("cloud_sync")?;
    let real_sync_dir = base.join("hidden_sync_root");
    let nested_dir = real_sync_dir.join("Accounting");
    fs::create_dir_all(&nested_dir).map_err(|e| e.to_string())?;
    fs::write(real_sync_dir.join(".yandexdisk"), b"marker").map_err(|e| e.to_string())?;

    let symlink_dir = base.join("innocent_local_link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&nested_dir, &symlink_dir).map_err(|e| e.to_string())?;

    let symlink_db = symlink_dir.join("ledger.aifina");
    let err_yandex = check_storage_safety(&symlink_db, false)
        .err()
        .ok_or_else(|| "expected CloudSyncBlocked through symlink to .yandexdisk".to_owned())?;
    assert_eq!(
        err_yandex.ffi_status_code(),
        AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED
    );

    let onedrive_dir = base.join("OneDrive - Company").join("Finance");
    fs::create_dir_all(&onedrive_dir).map_err(|e| e.to_string())?;
    let onedrive_db = onedrive_dir.join("main.aifina");
    let err_onedrive = check_storage_safety(&onedrive_db, false)
        .err()
        .ok_or_else(|| "expected CloudSyncBlocked on OneDrive directory".to_owned())?;
    assert_eq!(
        err_onedrive.ffi_status_code(),
        AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED
    );

    let nextcloud_dir = base.join("nc_folder");
    fs::create_dir_all(&nextcloud_dir).map_err(|e| e.to_string())?;
    fs::write(nextcloud_dir.join("._sync_42.db"), b"sqlite").map_err(|e| e.to_string())?;
    let err_nc = check_storage_safety(&nextcloud_dir.join("db.aifina"), false)
        .err()
        .ok_or_else(|| "expected CloudSyncBlocked on ._sync_*.db marker".to_owned())?;
    assert_eq!(
        err_nc.ffi_status_code(),
        AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED
    );

    let _ = fs::remove_dir_all(&base);
    Ok(())
}

#[test]
fn kernel_magic_table_and_mountinfo_parser_block_nfs_smb2_cifs_9p_and_fuse_rclone() {
    assert!(blocked_linux_fs_magic_name(LINUX_NFS_SUPER_MAGIC).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_SMB2_MAGIC_NUMBER).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_CIFS_MAGIC_NUMBER).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_AFS_SUPER_MAGIC).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_CODA_SUPER_MAGIC).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_V9FS_MAGIC).is_some());
    assert!(blocked_linux_fs_magic_name(0xEF53).is_none());
    assert!(blocked_linux_fs_magic_name(0x0102_1994).is_none());

    assert!(is_blocked_windows_cloud_reparse_tag(0x9000_001A));
    assert!(is_blocked_windows_cloud_reparse_tag(0x9000_301A));
    assert!(is_blocked_windows_cloud_reparse_tag(0x9000_601A));
    assert!(!is_blocked_windows_cloud_reparse_tag(0xA000_0003));
    assert!(is_blocked_windows_cloud_attributes(
        WIN32_FILE_ATTRIBUTE_REPARSE_POINT,
        0x9000_101A
    ));
    assert!(is_blocked_windows_cloud_attributes(
        WIN32_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        0
    ));
    assert!(!is_blocked_windows_cloud_attributes(0x20, 0));

    assert_eq!(
        classify_windows_path(r"\\?\C:\Users\accountant\aifina.db"),
        WindowsPathKind::DriveRoot("C:\\".to_owned())
    );
    assert_eq!(
        classify_windows_path(r"\\?\UNC\nas01\share\aifina.db"),
        WindowsPathKind::UncNetwork
    );
    assert!(is_blocked_windows_drive_type(WIN32_DRIVE_REMOTE));
    assert!(!is_blocked_windows_drive_type(3));

    assert!(detect_blocked_macos_fs("apfs", MACOS_MNT_LOCAL).is_none());
    assert!(detect_blocked_macos_fs("custom_netfs", 0).is_some());
    assert!(detect_blocked_macos_fs("smbfs", MACOS_MNT_LOCAL).is_some());

    let sample_mountinfo = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
55 22 0:42 / /mnt/share rw,relatime - cifs //nas/accounting rw
56 22 0:43 / /mnt/cloud rw,nosuid,nodev - fuse.rclone gdrive: rw
57 22 0:44 / /mnt/nfs_vol rw,relatime - nfs4 10.0.0.5:/export rw
58 22 0:45 / /mnt/ssh_vol rw,nosuid - fuse.sshfs user@host:/srv rw
";
    assert!(detect_blocked_mountinfo_fs(sample_mountinfo, Path::new("/home/user/a.db")).is_none());
    assert_eq!(
        detect_blocked_mountinfo_fs(sample_mountinfo, Path::new("/mnt/share/db.aifina")),
        Some(("/mnt/share".to_owned(), "cifs".to_owned()))
    );
    assert_eq!(
        detect_blocked_mountinfo_fs(sample_mountinfo, Path::new("/mnt/cloud/sub/db.aifina")),
        Some(("/mnt/cloud".to_owned(), "fuse.rclone".to_owned()))
    );
    let err = StorageSafetyError::NetworkFsBlocked("fuse.rclone".to_owned());
    assert_eq!(
        err.ffi_status_code(),
        AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED
    );
}

#[test]
fn pkcs11_missing_library_returns_deterministic_status_43() -> Result<(), String> {
    let pkcs_err = Pkcs11TokenBridge::load(Path::new("/nonexistent/librtpkcs11ecp.so"))
        .err()
        .ok_or_else(|| "expected PKCS#11 error for nonexistent module".to_owned())?;
    assert_eq!(
        pkcs_err.ffi_status_code(),
        AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE
    );
    Ok(())
}
