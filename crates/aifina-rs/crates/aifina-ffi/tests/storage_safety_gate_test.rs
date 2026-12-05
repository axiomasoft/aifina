//! End-to-end system tests for `StorageSafetyGate`, PKCS#11 bridge error handling, and C11 FFI
//! entrypoints in `aifina-ffi` (P1.3 §4.3).

use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use aifina_ffi::pkcs11_bridge::{AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE, Pkcs11TokenBridge};
use aifina_ffi::storage_safety_gate::{
    AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED, AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION,
    AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED, LINUX_AFS_SUPER_MAGIC, LINUX_CIFS_MAGIC_NUMBER,
    LINUX_CODA_SUPER_MAGIC, LINUX_NFS_SUPER_MAGIC, LINUX_SMB2_MAGIC_NUMBER, LINUX_V9FS_MAGIC,
    StorageSafetyError, blocked_linux_fs_magic_name, check_storage_safety,
    detect_blocked_mountinfo_fs, is_blocked_windows_cloud_reparse_tag, lock_path_for,
    release_storage_lock,
};
use aifina_ffi::{
    AIFINA_RS_OK, AifinaRsBuffer, AifinaRsSlice, aifina_rs_check_storage_safety,
    aifina_rs_free_buffer, aifina_rs_validate_xml_xsd,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn make_temp_dir(label: &str) -> Result<PathBuf, String> {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("aifina_p13_{label}_{pid}_{id}"));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

#[test]
fn local_temp_db_acquires_exclusive_lock_and_concurrent_call_returns_status_12()
-> Result<(), String> {
    let dir = make_temp_dir("local_lock")?;
    let db_path = dir.join("company.aifina");

    // 1. First acquisition succeeds and creates `<db>.aifina.lock`.
    let report = check_storage_safety(&db_path, true).map_err(|e| e.to_string())?;
    assert!(report.safe);
    assert_eq!(report.status_code, AIFINA_RS_OK);
    assert!(report.exclusive_lock_acquired);
    let expected_lock = lock_path_for(Path::new(&report.canonical_db_path));
    assert!(expected_lock.exists());

    // Verify OS kernel flock(LOCK_EX | LOCK_NB) is genuinely held on a separate file description.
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

    // 2. Concurrent / second attempt on the same DB path returns LockContention (status 12).
    let contention = check_storage_safety(&db_path, true)
        .err()
        .ok_or_else(|| "expected LockContention on second exclusive lock".to_owned())?;
    assert_eq!(
        contention.ffi_status_code(),
        AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION
    );
    assert!(matches!(contention, StorageSafetyError::LockContention(_)));

    // 3. Also verify C11 FFI entrypoint returns status 12 while locked, then 0 after release.
    let c_path = CString::new(db_path.to_string_lossy().as_ref()).map_err(|e| e.to_string())?;
    let mut diag = AifinaRsBuffer::empty(-1);
    let rc_locked = aifina_rs_check_storage_safety(c_path.as_ptr(), true, &raw mut diag);
    assert_eq!(rc_locked, AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION);
    aifina_rs_free_buffer(diag);

    assert!(release_storage_lock(&db_path));

    let mut diag_ok = AifinaRsBuffer::empty(-1);
    let rc_ok = aifina_rs_check_storage_safety(c_path.as_ptr(), true, &raw mut diag_ok);
    assert_eq!(rc_ok, AIFINA_RS_OK);
    aifina_rs_free_buffer(diag_ok);

    assert!(release_storage_lock(&db_path));
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn symlink_to_yandexdisk_marker_and_onedrive_dir_blocked_with_status_11() -> Result<(), String> {
    // 1. Symlink pointing into a directory with `.yandexdisk` marker -> CloudSyncBlocked (11).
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

    // 2. Directory named `OneDrive - Company` -> CloudSyncBlocked (11).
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

    // 3. `.stfolder` (Syncthing) & `._sync_abc.db` markers -> CloudSyncBlocked (11).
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
    // 1. Kernel magic constants must all be blocked (`status 10` category).
    assert!(blocked_linux_fs_magic_name(LINUX_NFS_SUPER_MAGIC).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_SMB2_MAGIC_NUMBER).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_CIFS_MAGIC_NUMBER).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_AFS_SUPER_MAGIC).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_CODA_SUPER_MAGIC).is_some());
    assert!(blocked_linux_fs_magic_name(LINUX_V9FS_MAGIC).is_some());
    // ext4 (0xEF53) and tmpfs (0x01021994) are local and must NOT be blocked.
    assert!(blocked_linux_fs_magic_name(0xEF53).is_none());
    assert!(blocked_linux_fs_magic_name(0x0102_1994).is_none());

    // Windows CFAPI cloud reparse tag range check.
    assert!(is_blocked_windows_cloud_reparse_tag(0x9000_001A));
    assert!(is_blocked_windows_cloud_reparse_tag(0x9000_301A));
    assert!(is_blocked_windows_cloud_reparse_tag(0x9000_601A));
    assert!(!is_blocked_windows_cloud_reparse_tag(0xA000_0003));

    // 2. Linux `/proc/self/mountinfo` parser tests.
    let sample_mountinfo = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
55 22 0:42 / /mnt/share rw,relatime - cifs //nas/accounting rw
56 22 0:43 / /mnt/cloud rw,nosuid,nodev - fuse.rclone gdrive: rw
57 22 0:44 / /mnt/nfs_vol rw,relatime - nfs4 10.0.0.5:/export rw
58 22 0:45 / /mnt/ssh_vol rw,nosuid - fuse.sshfs user@host:/srv rw
";

    assert!(detect_blocked_mountinfo_fs(sample_mountinfo, Path::new("/home/user/a.db")).is_none());

    let cifs_hit = detect_blocked_mountinfo_fs(sample_mountinfo, Path::new("/mnt/share/db.aifina"));
    assert_eq!(cifs_hit, Some(("/mnt/share".to_owned(), "cifs".to_owned())));

    let rclone_hit =
        detect_blocked_mountinfo_fs(sample_mountinfo, Path::new("/mnt/cloud/sub/db.aifina"));
    assert_eq!(
        rclone_hit,
        Some(("/mnt/cloud".to_owned(), "fuse.rclone".to_owned()))
    );

    let nfs_hit = detect_blocked_mountinfo_fs(sample_mountinfo, Path::new("/mnt/nfs_vol/a.db"));
    assert_eq!(
        nfs_hit,
        Some(("/mnt/nfs_vol".to_owned(), "nfs4".to_owned()))
    );

    let sshfs_hit = detect_blocked_mountinfo_fs(sample_mountinfo, Path::new("/mnt/ssh_vol/a.db"));
    assert_eq!(
        sshfs_hit,
        Some(("/mnt/ssh_vol".to_owned(), "fuse.sshfs".to_owned()))
    );

    let err = StorageSafetyError::NetworkFsBlocked("fuse.rclone".to_owned());
    assert_eq!(
        err.ffi_status_code(),
        AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED
    );
}

#[test]
fn ffi_xml_xsd_and_pkcs11_missing_library_return_deterministic_status_codes() -> Result<(), String>
{
    // 1. Missing PKCS#11 provider returns deterministic status 43.
    let pkcs_err = Pkcs11TokenBridge::load(Path::new("/nonexistent/librtpkcs11ecp.so"))
        .err()
        .ok_or_else(|| "expected PKCS#11 error for nonexistent module".to_owned())?;
    assert_eq!(
        pkcs_err.ffi_status_code(),
        AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE
    );

    // 2. End-to-end C11 FFI XML/XSD call returns status 31 on XXE DOCTYPE.
    let xxe = b"<?xml version=\"1.0\"?><!DOCTYPE a><root/>";
    let mut out = AifinaRsBuffer::empty(-1);
    let rc = aifina_rs_validate_xml_xsd(
        AifinaRsSlice {
            ptr: xxe.as_ptr(),
            len: xxe.len(),
        },
        AifinaRsSlice {
            ptr: std::ptr::null(),
            len: 0,
        },
        &raw mut out,
    );
    assert_eq!(rc, aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING);
    assert!(!out.ptr.is_null());
    aifina_rs_free_buffer(out);
    Ok(())
}
