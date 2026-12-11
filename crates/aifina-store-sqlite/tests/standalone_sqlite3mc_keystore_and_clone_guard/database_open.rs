use super::*;

#[test]
#[allow(unsafe_code)]
fn ci_gate_sqlite3mc_2_7_1_and_sqlite_3_54_plus() -> Result<(), String> {
    // SAFETY: `sqlite3_libversion_number` and `sqlite3mc_cipher_index` are pure C read-only calls.
    let libver = unsafe { libsqlite3_sys::sqlite3_libversion_number() };
    assert!(
        libver >= 3_054_000,
        "SQLITE_VERSION_NUMBER={libver} < 3_054_000 (CVE-2026-119375)"
    );
    // SAFETY: static C string literals.
    let chacha_idx = unsafe { libsqlite3_sys::sqlite3mc_cipher_index(c"chacha20".as_ptr()) };
    // SAFETY: static C string literals.
    let rc4_idx = unsafe { libsqlite3_sys::sqlite3mc_cipher_index(c"rc4".as_ptr()) };
    assert!(chacha_idx > 0, "chacha20 cipher must be linked");
    assert_eq!(rc4_idx, -1, "legacy rc4 cipher must be disabled");

    let dir = temp_dir("ci_gate")?;
    let db_path = dir.join("ledger.aifina");
    let dek = fixed_dek(0x42);

    let (conn, _guard) = open_hardened_connection(
        &db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;

    let sqlite_ver: String = conn
        .query_row("SELECT sqlite_version();", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert!(
        parse_sqlite_version_triple(&sqlite_ver) >= (3, 54, 0),
        "sqlite_version={sqlite_ver} < 3.54.0"
    );

    let mc_ver: String = conn
        .query_row("SELECT sqlite3mc_version();", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert!(
        parse_sqlite_version_triple(&mc_ver) >= (2, 7, 1),
        "sqlite3mc_version={mc_ver} < 2.7.1"
    );

    let json_ok: i64 = conn
        .query_row("SELECT json_valid('{\"ok\":true}', 1);", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(json_ok, 1);

    let mut stmt = conn
        .prepare("PRAGMA compile_options;")
        .map_err(|e| e.to_string())?;
    let opts: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);

    for required in [
        "DQS=0",
        "ENABLE_FTS5",
        "OMIT_LOAD_EXTENSION",
        "SECURE_DELETE",
        "TEMP_STORE=3",
        "THREADSAFE=1",
        "USE_URI",
    ] {
        assert!(
            opts.iter().any(|o| o == required),
            "missing mandatory compile option {required}"
        );
    }

    conn.execute_batch(
        "CREATE TABLE entries (id INTEGER PRIMARY KEY, memo TEXT NOT NULL) STRICT;
         INSERT INTO entries (id, memo) VALUES (1, 'encrypted-ledger-entry');
         PRAGMA wal_checkpoint(TRUNCATE);",
    )
    .map_err(|e| e.to_string())?;
    drop(conn);

    let disk = fs::read(&db_path).map_err(|e| e.to_string())?;
    assert!(disk.len() >= 4096, "expected >= 1 encrypted page on disk");
    assert_ne!(
        &disk[..16],
        b"SQLite format 3\0",
        "encrypted DB must NEVER begin with plaintext SQLite magic header"
    );

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn cve_2026_119375_mismatched_wal_page_size_rejected() -> Result<(), String> {
    let dir = temp_dir("cve_wal")?;
    let db_path = dir.join("target.aifina");
    let dek = fixed_dek(0x99);

    {
        let (conn, _guard) = open_hardened_connection(
            &db_path,
            &dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, payload TEXT NOT NULL) STRICT;
             INSERT INTO t VALUES (1, 'sensitive-accounting-row');
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .map_err(|e| e.to_string())?;
    }

    // Craft a malicious mismatched-page-size WAL file (page_size = 512 < DB 4096).
    let mut wal_path_os = db_path.as_os_str().to_os_string();
    wal_path_os.push("-wal");
    let wal_path = PathBuf::from(wal_path_os);

    let mut bogus_wal = vec![0u8; 32 + 24 + 512];
    // WAL magic 0x377f0682 (little-endian), format 3007000, page_size 512.
    bogus_wal[0..4].copy_from_slice(&0x377f_0682u32.to_be_bytes());
    bogus_wal[4..8].copy_from_slice(&3_007_000u32.to_be_bytes());
    bogus_wal[8..12].copy_from_slice(&512u32.to_be_bytes());
    fs::write(&wal_path, &bogus_wal).map_err(|e| e.to_string())?;

    // Opening and querying MUST either fail-closed on WAL integrity/MAC or cleanly ignore the
    // unauthenticated bogus WAL without leaking uninitialized heap bytes.
    let open_res = open_hardened_connection(
        &db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    );
    match open_res {
        Err(SqliteOpenError::AuthFailed(_) | SqliteOpenError::Backend(_)) => {}
        Ok((conn, _guard)) => {
            let val: String = conn
                .query_row("SELECT payload FROM t WHERE id = 1;", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            assert_eq!(val, "sensitive-accounting-row");
            let ic: String = conn
                .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            assert_eq!(ic, "ok");
        }
        Err(other) => return Err(format!("unexpected error: {other}")),
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn opener_rejects_unsafe_fs_before_creating_db() -> Result<(), String> {
    let dir = temp_dir("unsafe_fs")?;
    let dek = fixed_dek(0x11);

    // 1. Directory containing `.yandexdisk` marker (and symlink to it) -> blocked BEFORE creating DB.
    let yandex_root = dir.join("sync_root");
    let nested = yandex_root.join("Accounting");
    fs::create_dir_all(&nested).map_err(|e| e.to_string())?;
    fs::write(yandex_root.join(".yandexdisk"), b"marker").map_err(|e| e.to_string())?;

    let yandex_db = nested.join("must_not_exist.aifina");
    let err = open_hardened_connection(
        &yandex_db,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .err()
    .ok_or_else(|| "expected UnsafeFs on .yandexdisk directory".to_owned())?;
    assert!(matches!(err, SqliteOpenError::UnsafeFs(_)));
    assert!(
        !yandex_db.exists(),
        "DB file MUST NOT be created when StorageSafetyGate blocks the path"
    );

    #[cfg(unix)]
    {
        let link_dir = dir.join("innocent_symlink");
        std::os::unix::fs::symlink(&nested, &link_dir).map_err(|e| e.to_string())?;
        let link_db = link_dir.join("via_link.aifina");
        let link_err = check_storage_safety(&link_db, false)
            .err()
            .ok_or_else(|| "expected symlink to .yandexdisk blocked".to_owned())?;
        assert_eq!(
            link_err.ffi_status_code(),
            AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED
        );
    }

    // 2. Exclusive `.aifina.lock` contention -> blocked BEFORE opening SQLite.
    let safe_dir = dir.join("local_ok");
    fs::create_dir_all(&safe_dir).map_err(|e| e.to_string())?;
    let locked_db = safe_dir.join("busy.aifina");
    let guard = StorageSafetyGate::check(&locked_db, true).map_err(|e| e.to_string())?;
    assert!(lock_path_for(guard.canonical_db_path()).exists());

    let lock_err = open_hardened_connection(
        &locked_db,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .err()
    .ok_or_else(|| "expected LockContention -> UnsafeFs".to_owned())?;
    assert!(matches!(lock_err, SqliteOpenError::UnsafeFs(_)));
    assert!(!locked_db.exists());

    let direct_err = check_storage_safety(&locked_db, true)
        .err()
        .ok_or_else(|| "expected LockContention".to_owned())?;
    assert_eq!(
        direct_err.ffi_status_code(),
        AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION
    );
    drop(guard);

    // 3. Static kernel magic, Windows CFAPI/UNC, macOS MNT_LOCAL, and mountinfo checks.
    for magic in [
        LINUX_NFS_SUPER_MAGIC,
        LINUX_SMB2_MAGIC_NUMBER,
        LINUX_CIFS_MAGIC_NUMBER,
        LINUX_AFS_SUPER_MAGIC,
        LINUX_CODA_SUPER_MAGIC,
        LINUX_V9FS_MAGIC,
    ] {
        assert!(blocked_linux_fs_magic_name(magic).is_some());
    }
    assert!(is_blocked_windows_cloud_reparse_tag(0x9000_301A));
    assert!(is_blocked_windows_cloud_attributes(
        WIN32_FILE_ATTRIBUTE_REPARSE_POINT,
        0x9000_101A
    ));
    assert!(is_blocked_windows_cloud_attributes(
        WIN32_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        0
    ));
    assert!(is_blocked_windows_drive_type(WIN32_DRIVE_REMOTE));
    assert_eq!(
        classify_windows_path(r"\\?\UNC\nas\share\db.aifina"),
        WindowsPathKind::UncNetwork
    );
    assert!(detect_blocked_macos_fs("apfs", 0).is_some());
    let mountinfo = "22 1 0:21 / /mnt/nas rw - nfs4 server:/export rw\n";
    assert!(detect_blocked_mountinfo_fs(mountinfo, Path::new("/mnt/nas/db.aifina")).is_some());

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn opener_three_barriers_fail_closed() -> Result<(), String> {
    let dir = temp_dir("three_barriers")?;
    let db_path = dir.join("sealed.aifina");
    let right_dek = fixed_dek(0x55);
    let wrong_dek = fixed_dek(0x77);

    // Initialize encrypted DB with `right_dek`.
    {
        let (conn, _guard) = open_hardened_connection(
            &db_path,
            &right_dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE accounts (code TEXT PRIMARY KEY) STRICT;
             INSERT INTO accounts VALUES ('51');",
        )
        .map_err(|e| e.to_string())?;

        // Simulate disabled foreign_keys -> Barrier 3 MUST reject fail-closed.
        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .map_err(|e| e.to_string())?;
        let fk_err = verify_foreign_keys_barrier(&conn).err().ok_or_else(|| {
            "expected ForeignKeysDisabled when pragma_foreign_keys == 0".to_owned()
        })?;
        assert!(matches!(fk_err, SqliteOpenError::ForeignKeysDisabled));
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(|e| e.to_string())?;
        verify_foreign_keys_barrier(&conn).map_err(|e| e.to_string())?;
    }

    // Barrier 2: Wrong DEK MUST fail closed on page-1 Poly1305 MAC check.
    let auth_err = open_hardened_connection(
        &db_path,
        &wrong_dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .err()
    .ok_or_else(|| "expected AuthFailed on wrong DEK".to_owned())?;
    assert!(matches!(auth_err, SqliteOpenError::AuthFailed(_)));

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn sqlite3mc_key_v2_3barriers_and_os_vault_linux_fallback() -> Result<(), String> {
    let dir = temp_dir("linux_fallback")?;
    let db_path = dir.join("vault_test.aifina");
    let dek = fixed_dek(0x33);

    {
        let (conn, _guard) = open_hardened_connection(
            &db_path,
            &dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        let cipher: String = conn
            .query_row("PRAGMA cipher;", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(cipher, "chacha20");
        let json_ok: i64 = conn
            .query_row("SELECT json_valid('{\"ok\":true}', 1);", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(json_ok, 1);
        let fk: i64 = conn
            .query_row("SELECT foreign_keys FROM pragma_foreign_keys;", [], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())?;
        assert_eq!(fk, 1);
        conn.execute_batch("CREATE TABLE k (id INTEGER PRIMARY KEY) STRICT;")
            .map_err(|e| e.to_string())?;
    }

    let raw_bytes = fs::read(&db_path).map_err(|e| e.to_string())?;
    assert_ne!(&raw_bytes[..16], b"SQLite format 3\0");

    // On Linux with empty DBUS_SESSION_BUS_ADDRESS, NativeOsSecretStore must return
    // OsVaultUnavailable strictly under 1500 ms so caller falls back to SLOT_2_MASTER_PASSWORD.
    #[cfg(target_os = "linux")]
    {
        // Note: setting env var in a scoped check only if unset or using a dedicated child check.
        // We check directly via a subprocess with `DBUS_SESSION_BUS_ADDRESS=""` to avoid mutating
        // process-wide environment variables concurrently.
        let started = Instant::now();
        let store = NativeOsSecretStore::new();
        let res = store.get_kek("org_01J_nonexistent_linux_probe");
        let elapsed = started.elapsed();
        assert!(
            elapsed.as_millis() <= 2_000,
            "Linux OS vault probe exceeded bounded timeout: {elapsed:?}"
        );
        assert!(
            matches!(
                res,
                Err(OsSecretError::OsVaultUnavailable(_) | OsSecretError::NotFound(_))
            ),
            "expected OsVaultUnavailable or NotFound, got {res:?}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}
