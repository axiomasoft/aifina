//! End-to-end system tests for `StorageSafetyGate`, PKCS#11 bridge error handling, and C11 FFI
//! entrypoints in `aifina-ffi` (P1.3 §4.3).

use std::ffi::CString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use aifina_crypto_gost::{
    GostCurve, GostKeyPair, build_cades_bes_detached, build_gost_x509_cert,
    gost_verify::{OID_COMMON_NAME, OID_INN_UL, OID_OGRN},
};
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
use aifina_ffi::{
    AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED, AIFINA_RS_OK, AifinaRsBuffer, AifinaRsSlice,
    aifina_rs_call_unary, aifina_rs_check_storage_safety, aifina_rs_free_buffer,
    aifina_rs_unpack_1c_container, aifina_rs_validate_mchd_003, aifina_rs_validate_xml_xsd,
};
use sha2::{Digest, Sha256};
use zip::write::{SimpleFileOptions, ZipWriter};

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

    // Windows CFAPI cloud reparse tag & placeholder attribute checks.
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

    // Major 5: Windows verbatim local paths (`\\?\C:\...`) MUST NOT be blocked as UNC, while
    // `\\?\UNC\...` and `\\server\share` MUST be classified as UncNetwork, and DRIVE_REMOTE blocked!
    assert_eq!(
        classify_windows_path(r"\\?\C:\Users\accountant\aifina.db"),
        WindowsPathKind::DriveRoot("C:\\".to_owned())
    );
    assert_eq!(
        classify_windows_path(r"C:\Data\aifina.db"),
        WindowsPathKind::DriveRoot("C:\\".to_owned())
    );
    assert_eq!(
        classify_windows_path(r"\\?\UNC\nas01\share\aifina.db"),
        WindowsPathKind::UncNetwork
    );
    assert_eq!(
        classify_windows_path(r"\\nas01\share\aifina.db"),
        WindowsPathKind::UncNetwork
    );
    assert!(is_blocked_windows_drive_type(WIN32_DRIVE_REMOTE));
    assert!(!is_blocked_windows_drive_type(3)); // DRIVE_FIXED

    // Major 5: macOS MNT_LOCAL check blocks unknown non-local network mounts!
    assert!(detect_blocked_macos_fs("apfs", MACOS_MNT_LOCAL).is_none());
    assert!(detect_blocked_macos_fs("custom_netfs", 0).is_some());
    assert!(detect_blocked_macos_fs("smbfs", MACOS_MNT_LOCAL).is_some());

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

#[test]
fn ffi_mchd_003_validates_plain_and_full_jcs_context_plus_unary_and_streaming_afmig()
-> Result<(), String> {
    // Build a valid GOST root CA + principal cert + detached MChD 003 signature.
    let curve = GostCurve::Tc26Gost3410_2012_256ParamSetA;
    let mut ca_d = [0u8; 32];
    ca_d[0] = 0x2A;
    ca_d[31] = 0x11;
    let ca_kp = GostKeyPair::from_secret_be(curve, &ca_d).map_err(|e| e.to_string())?;
    let ca_attrs = [
        (OID_COMMON_NAME, "Mintcifry FNS Test Root CA"),
        (OID_OGRN, "1047702026701"),
    ];
    let ca_cert = build_gost_x509_cert(
        &ca_attrs,
        &ca_attrs,
        &[0x01],
        1_700_000_000,
        2_000_000_000,
        &ca_kp.public,
        &ca_kp,
    )
    .map_err(|e| e.to_string())?;

    let mut pr_d = [0u8; 32];
    pr_d[0] = 0x2B;
    pr_d[31] = 0x33;
    let pr_kp = GostKeyPair::from_secret_be(curve, &pr_d).map_err(|e| e.to_string())?;
    let pr_attrs = [
        (OID_COMMON_NAME, "Директор ООО Альфа"),
        (OID_INN_UL, "7707083893"),
        (OID_OGRN, "1027700132195"),
    ];
    let pr_cert = build_gost_x509_cert(
        &pr_attrs,
        &ca_attrs,
        &[0x02],
        1_700_000_000,
        1_900_000_000,
        &pr_kp.public,
        &ca_kp,
    )
    .map_err(|e| e.to_string())?;

    let mchd_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Доверенность ВерсФорм="003">
  <Документ НомДовер="550e8400-e29b-41d4-a716-446655440000" ДатаВыдДовер="2026-03-01T00:00:00Z" СрокДейст="2026-12-31T23:59:59Z" ПрПередов="0">
    <СведДовер ИННЮЛ="7707083893" ОГРН="1027700132195"/>
    <СведУпПред ИННФЛ="770712345678" СНИЛС="112-233-445 95"/>
    <СведПолн КодПолн="03" МаксСуммКоп="100000000"/>
  </Документ>
</Доверенность>"#
        .as_bytes();
    let mchd_sig =
        build_cades_bes_detached(mchd_xml, &pr_cert, &pr_kp, &[]).map_err(|e| e.to_string())?;

    let xml_slice = AifinaRsSlice {
        ptr: mchd_xml.as_ptr(),
        len: mchd_xml.len(),
    };
    let sig_slice = AifinaRsSlice {
        ptr: mchd_sig.as_ptr(),
        len: mchd_sig.len(),
    };
    let roots_slice = AifinaRsSlice {
        ptr: ca_cert.as_ptr(),
        len: ca_cert.len(),
    };

    // Round 2 Blocker 1: Plain 6-arg C11 FFI call WITHOUT signer identity, [t_precheck, T_tsp],
    // or CPRR evidence MUST FAIL CLOSED (status 42), never returning VALID (0)!
    let c_as_of = CString::new("2026-04-01T10:00:05Z").map_err(|e| e.to_string())?;
    let c_auth = CString::new("03").map_err(|e| e.to_string())?;
    let mut out_plain = AifinaRsBuffer::empty(-1);
    let rc_plain = aifina_rs_validate_mchd_003(
        xml_slice,
        sig_slice,
        roots_slice,
        c_as_of.as_ptr(),
        c_auth.as_ptr(),
        &raw mut out_plain,
    );
    assert_eq!(rc_plain, AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED);
    aifina_rs_free_buffer(out_plain);

    // Partial JSON context omitting signer_inn_fl / signer_snils / cprr_evidence MUST also fail!
    let partial_ctx =
        CString::new(r#"{"required_authority_code":"03"}"#).map_err(|e| e.to_string())?;
    let mut out_partial = AifinaRsBuffer::empty(-1);
    let rc_partial = aifina_rs_validate_mchd_003(
        xml_slice,
        sig_slice,
        roots_slice,
        c_as_of.as_ptr(),
        partial_ctx.as_ptr(),
        &raw mut out_partial,
    );
    assert_ne!(rc_partial, AIFINA_RS_OK);
    aifina_rs_free_buffer(out_partial);

    // Blocker 2b: Full JSON context preserves signer INN/SNILS, [t_precheck, T_tsp], deal limit & CPRR!
    let full_ctx_ok = CString::new(
        r#"{
  "required_authority_code": "03",
  "signer_inn_fl": "770712345678",
  "signer_snils": "11223344595",
  "t_precheck_utc_iso": "2026-04-01T10:00:00Z",
  "t_tsp_utc_iso": "2026-04-01T10:00:05Z",
  "deal_amount_minor_i64": 100000000,
  "cprr_evidence": {
    "status": "REVOKED",
    "revoked_effective_at_utc_iso": "2026-04-02T10:00:05Z"
  }
}"#,
    )
    .map_err(|e| e.to_string())?;
    let mut out_full_ok = AifinaRsBuffer::empty(-1);
    let rc_full_ok = aifina_rs_validate_mchd_003(
        xml_slice,
        sig_slice,
        roots_slice,
        c_as_of.as_ptr(),
        full_ctx_ok.as_ptr(),
        &raw mut out_full_ok,
    );
    assert_eq!(rc_full_ok, AIFINA_RS_OK);
    aifina_rs_free_buffer(out_full_ok);

    // Blocker 2c: Deal amount exceeding limit by 1 kopeck via FFI MUST return 42!
    let full_ctx_over = CString::new(
        r#"{
  "required_authority_code": "03",
  "signer_inn_fl": "770712345678",
  "signer_snils": "11223344595",
  "t_precheck_utc_iso": "2026-04-01T10:00:00Z",
  "t_tsp_utc_iso": "2026-04-01T10:00:05Z",
  "deal_amount_minor_i64": 100000001,
  "cprr_evidence": { "status": "ACTIVE" }
}"#,
    )
    .map_err(|e| e.to_string())?;
    let mut out_over = AifinaRsBuffer::empty(-1);
    let rc_over = aifina_rs_validate_mchd_003(
        xml_slice,
        sig_slice,
        roots_slice,
        c_as_of.as_ptr(),
        full_ctx_over.as_ptr(),
        &raw mut out_over,
    );
    assert_eq!(rc_over, AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED);
    aifina_rs_free_buffer(out_over);

    // Blocker 2d: Unified unary dispatcher `aifina_rs_call_unary(0x0302)` works with full context!
    let unary_jcs = format!(
        r#"{{
  "mchd_detached_sig_der_hex": "{}",
  "trusted_roots_der_hex": ["{}"],
  "signer_inn_fl": "770712345678",
  "signer_snils": "11223344595",
  "t_precheck_utc_iso": "2026-04-01T10:00:00Z",
  "t_tsp_utc_iso": "2026-04-01T10:00:05Z",
  "required_authority_code": "03",
  "deal_amount_minor_i64": 50000000,
  "cprr_evidence": {{ "status": "ACTIVE" }}
}}"#,
        hex::encode(&mchd_sig),
        hex::encode(&ca_cert)
    );
    let mut out_unary_jcs = AifinaRsBuffer::empty(-1);
    let mut out_unary_blob = AifinaRsBuffer::empty(-1);
    let rc_unary = aifina_rs_call_unary(
        0x0302,
        AifinaRsSlice {
            ptr: unary_jcs.as_ptr(),
            len: unary_jcs.len(),
        },
        xml_slice,
        &raw mut out_unary_jcs,
        &raw mut out_unary_blob,
    );
    assert_eq!(rc_unary, AIFINA_RS_OK);
    aifina_rs_free_buffer(out_unary_jcs);
    aifina_rs_free_buffer(out_unary_blob);

    // Major 8 + Blocker 4: End-to-end FFI `aifina_rs_unpack_1c_container` streams from file path!
    let tmp_dir = make_temp_dir("ffi_afmig")?;
    let afmig_file = tmp_dir.join("donor.afmig");
    let staging_dir = tmp_dir.join("staging");
    let payload = b"{\"acc\":\"51\",\"minor\":\"10000\"}\n";
    let payload_sha = hex::encode(Sha256::digest(payload));
    let manifest = format!(
        r#"{{
  "schema_version": "1.0.0",
  "package_format": "afmig/1",
  "files": [
    {{ "archive_path": "control_osv.jsonl", "uncompressed_bytes": {}, "row_count": 1, "sha256": "{payload_sha}" }}
  ]
}}"#,
        payload.len()
    );
    {
        let f = fs::File::create(&afmig_file).map_err(|e| e.to_string())?;
        let mut zw = ZipWriter::new(f);
        zw.start_file("manifest.json", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        zw.write_all(manifest.as_bytes())
            .map_err(|e| e.to_string())?;
        zw.start_file("control_osv.jsonl", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        zw.write_all(payload).map_err(|e| e.to_string())?;
        zw.finish().map_err(|e| e.to_string())?;
    }
    let c_container =
        CString::new(afmig_file.to_string_lossy().as_ref()).map_err(|e| e.to_string())?;
    let c_staging =
        CString::new(staging_dir.to_string_lossy().as_ref()).map_err(|e| e.to_string())?;
    let mut out_manifest = AifinaRsBuffer::empty(-1);
    let rc_afmig = aifina_rs_unpack_1c_container(
        c_container.as_ptr(),
        c_staging.as_ptr(),
        AifinaRsSlice {
            ptr: std::ptr::null(),
            len: 0,
        },
        &raw mut out_manifest,
    );
    assert_eq!(rc_afmig, AIFINA_RS_OK);
    assert!(staging_dir.join("control_osv.jsonl").exists());
    aifina_rs_free_buffer(out_manifest);

    // Round 2 Major 4: FFI `aifina_rs_unpack_1c_container` with `require_manifest=false` on an
    // unmanifested archive MUST fail closed and NEVER commit files to staging!
    let unmanifested_file = tmp_dir.join("unmanifested.afmig");
    let unmanifested_staging = tmp_dir.join("staging_unmanifested");
    {
        let f = fs::File::create(&unmanifested_file).map_err(|e| e.to_string())?;
        let mut zw = ZipWriter::new(f);
        zw.start_file("control_osv.jsonl", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        zw.write_all(payload).map_err(|e| e.to_string())?;
        zw.finish().map_err(|e| e.to_string())?;
    }
    let c_unman_container =
        CString::new(unmanifested_file.to_string_lossy().as_ref()).map_err(|e| e.to_string())?;
    let c_unman_staging =
        CString::new(unmanifested_staging.to_string_lossy().as_ref()).map_err(|e| e.to_string())?;
    let bypass_policy = br#"{"require_manifest":false}"#;
    let mut out_bypass = AifinaRsBuffer::empty(-1);
    let rc_bypass = aifina_rs_unpack_1c_container(
        c_unman_container.as_ptr(),
        c_unman_staging.as_ptr(),
        AifinaRsSlice {
            ptr: bypass_policy.as_ptr(),
            len: bypass_policy.len(),
        },
        &raw mut out_bypass,
    );
    assert_ne!(rc_bypass, AIFINA_RS_OK);
    assert!(!unmanifested_staging.join("control_osv.jsonl").exists());
    aifina_rs_free_buffer(out_bypass);

    let _ = fs::remove_dir_all(&tmp_dir);

    Ok(())
}
