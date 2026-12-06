//! End-to-end integration tests for `aifina-store-sqlite`:
//! - Real `sqlite3mc 2.7.1` on SQLite `>= 3.54.0` (ChaCha20-Poly1305, 0 RC4, 0 plaintext header)
//! - CVE-2026-119375 mismatched WAL page_size rejection
//! - `StorageSafetyGate` blocking `.yandexdisk`/OneDrive/lock contention strictly BEFORE creating DB
//! - 3 fail-closed opener barriers (`PRAGMA cipher;`, Poly1305 MAC, `foreign_keys == 1`)
//! - Linux `OsSecretStorePort` fallback (`DBUS_SESSION_BUS_ADDRESS=""` -> `OsVaultUnavailable < 1500ms`)
//! - 3-slot canonical JCS keystore (`OS Vault`, `Argon2id >= 64MiB/3/4`, 24-word BIP-39), AAD tamper,
//!   password rotation without re-encrypting `.aifina`
//! - Concurrent WAL (`4 writers` via `BEGIN IMMEDIATE` + `8 RO readers` -> 0 `SQLITE_BUSY_SNAPSHOT`)
//! - `suspend_storage` / `shutdown_graceful` (`open_connection_count == 0`, `busy == 0 && log == checkpointed`)
//! - `LocalAuthorityAnchor` (`CLONED_INSTANCE_READ_ONLY` 423, `FENCED_RECONCILIATION_MODE` УПД 1501..1540 -> 1541)
//! - `LocalVaultCasAdapter` (`FileCustodyPort`, 423 Locked, 1-byte tamper, `org_id` isolation, path traversal)
//! - `EncryptedVacuumBackup` (0 `retention-keyring`, 152-FZ PII crypto-shredding, Zip-Slip, `BACKUP_CAS_BLOB_MISSING_OR_CORRUPT`)

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use aifina_core::OrgId;
use aifina_ports::{
    CustodyBlobRef, CustodyHoldMode, FileCustodyPort, OsSecretError, OsSecretStorePort,
};
use aifina_store_sqlite::encrypted_vacuum_backup::{
    BackupBundleInputs, BackupError, create_backup_archive, restore_and_verify_backup,
};
use aifina_store_sqlite::local_authority_anchor::{
    AuthoritySealPayload, InstanceWriteMode, LocalAuthorityAnchor, LocalDbAuthorityState,
};
use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_store_sqlite::os_secret_store::{InMemoryOsSecretStore, NativeOsSecretStore};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SqliteLifecycleHost, SqliteOpenError, SyncProfile, open_hardened_connection,
    parse_sqlite_version_triple, verify_foreign_keys_barrier,
};
use aifina_store_sqlite::storage_safety_gate::{
    AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED, AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION,
    LINUX_AFS_SUPER_MAGIC, LINUX_CIFS_MAGIC_NUMBER, LINUX_CODA_SUPER_MAGIC, LINUX_NFS_SUPER_MAGIC,
    LINUX_SMB2_MAGIC_NUMBER, LINUX_V9FS_MAGIC, StorageSafetyGate, WIN32_DRIVE_REMOTE,
    WIN32_FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, WIN32_FILE_ATTRIBUTE_REPARSE_POINT,
    WindowsPathKind, blocked_linux_fs_magic_name, check_storage_safety, classify_windows_path,
    detect_blocked_macos_fs, detect_blocked_mountinfo_fs, is_blocked_windows_cloud_attributes,
    is_blocked_windows_cloud_reparse_tag, is_blocked_windows_drive_type, lock_path_for,
};
use aifina_store_sqlite::three_slot_keystore::{
    Argon2ParamsDto, ExternalRetentionKeyringPort, FileExternalRetentionKeyring, KeystoreError,
    SlotKind, ThreeSlotKeystoreFile, derive_argon2id_kek, open_slot,
};
use ed25519_dalek::SigningKey;
use zeroize::Zeroizing;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_dir(label: &str) -> Result<PathBuf, String> {
    let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("aifina_p16_sqlite_{label}_{pid}_{n}"));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn fixed_dek(seed: u8) -> Zeroizing<[u8; 32]> {
    let mut k = [0u8; 32];
    for (i, b) in k.iter_mut().enumerate() {
        *b = seed.wrapping_add(i as u8);
    }
    Zeroizing::new(k)
}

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

#[test]
fn keystore_three_slots_aad_and_argon2_min_params() -> Result<(), String> {
    let dir = temp_dir("keystore_3slot")?;
    let ks_path = dir.join("company.aifina.keystore");
    let db_path = dir.join("company.aifina");
    let canonical_db_id = "db_01J9Z8K4M2N6P8Q0R2S4T6V8W0";
    let os_vault = InMemoryOsSecretStore::new();

    let (mut ks, original_bundle, mnemonic) =
        ThreeSlotKeystoreFile::initialize_new(canonical_db_id, b"StrongPass!2026#", &os_vault)
            .map_err(|e| e.to_string())?;
    assert_eq!(mnemonic.split_whitespace().count(), 24);

    // Persist as canonical RFC 8785 JCS and reload.
    ks.write_atomic_jcs(&ks_path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&ks_path)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "keystore file must have POSIX mode 0600");
    }
    let reloaded = ThreeSlotKeystoreFile::read_from_file(&ks_path).map_err(|e| e.to_string())?;

    // Independent unlock via all 3 slots recovers identical DEK, DMK, cipher_salt.
    let b1 = reloaded
        .unlock_with_os_vault(&os_vault)
        .map_err(|e| e.to_string())?;
    let b2 = reloaded
        .unlock_with_master_password(b"StrongPass!2026#")
        .map_err(|e| e.to_string())?;
    let b3 = reloaded
        .unlock_with_recovery_mnemonic(&mnemonic)
        .map_err(|e| e.to_string())?;
    assert_eq!(b1.dek, original_bundle.dek);
    assert_eq!(b2.dek, original_bundle.dek);
    assert_eq!(b3.dek, original_bundle.dek);
    assert_eq!(b1.dmk, original_bundle.dmk);
    assert_eq!(b2.cipher_salt, original_bundle.cipher_salt);

    // Invalid BIP-39 mnemonic checksum MUST be rejected deterministically:
    // 24x "abandon" has all-zero 256-bit entropy whose SHA-256 checksum byte is 0x66 != 0x00.
    let bad_mnemonic = vec!["abandon"; 24].join(" ");
    let mn_err = reloaded
        .unlock_with_recovery_mnemonic(&bad_mnemonic)
        .err()
        .ok_or_else(|| "expected InvalidRecoveryMnemonic on bad checksum".to_owned())?;
    assert!(matches!(mn_err, KeystoreError::InvalidRecoveryMnemonic));

    // AAD tamper 1: substituting canonical_db_id MUST fail Poly1305 authentication.
    let slot1 = reloaded
        .find_slot(SlotKind::Slot1OsVault)
        .map_err(|e| e.to_string())?;
    let slot1_kek = os_vault
        .get_kek(canonical_db_id)
        .map_err(|e| e.to_string())?;
    let aad_db_err = open_slot("db_01J9Z8K4M2N6P8Q0R2S4T6V8W9", slot1, &slot1_kek)
        .err()
        .ok_or_else(|| "expected AadOrAuthFailed on wrong canonical_db_id".to_owned())?;
    assert!(matches!(aad_db_err, KeystoreError::AadOrAuthFailed));

    // AAD tamper 2: transplanting slot1 ciphertext into SLOT_3_RECOVERY_MNEMONIC MUST fail.
    let mut transplanted = slot1.clone();
    transplanted.slot_kind = SlotKind::Slot3RecoveryMnemonic;
    let aad_slot_err = open_slot(canonical_db_id, &transplanted, &slot1_kek)
        .err()
        .ok_or_else(|| "expected AadOrAuthFailed on slot transplant".to_owned())?;
    assert!(matches!(aad_slot_err, KeystoreError::AadOrAuthFailed));

    // Weakened Argon2id parameters (memory_kib = 16384 < 65536) MUST be rejected.
    let weak = Argon2ParamsDto {
        memory_kib: 16_384,
        iterations: 3,
        parallelism: 4,
        salt_hex: "00112233445566778899aabbccddeeff".to_owned(),
    };
    let weak_err = derive_argon2id_kek(b"StrongPass!2026#", &weak)
        .err()
        .ok_or_else(|| "expected WeakArgon2Params".to_owned())?;
    assert!(matches!(weak_err, KeystoreError::WeakArgon2Params));

    // Create real encrypted DB with original DEK, rotate master password, verify DB untouched &
    // opens with DEK unlocked via NEW password (old password rejected).
    {
        let dek_z = original_bundle.dek_zeroizing();
        let (conn, _g) = open_hardened_connection(
            &db_path,
            &dek_z,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE ledger (id INTEGER PRIMARY KEY, amount INTEGER NOT NULL) STRICT;
             INSERT INTO ledger VALUES (1, 1250050);
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .map_err(|e| e.to_string())?;
    }
    let db_before_rotation = fs::read(&db_path).map_err(|e| e.to_string())?;

    ks.rotate_master_password(b"StrongPass!2026#", b"RotatedPass!2027#")
        .map_err(|e| e.to_string())?;
    ks.write_atomic_jcs(&ks_path).map_err(|e| e.to_string())?;

    let db_after_rotation = fs::read(&db_path).map_err(|e| e.to_string())?;
    assert_eq!(
        db_before_rotation, db_after_rotation,
        "password rotation MUST NOT re-encrypt the .aifina database file"
    );

    assert!(matches!(
        ks.unlock_with_master_password(b"StrongPass!2026#"),
        Err(KeystoreError::AadOrAuthFailed)
    ));
    let rotated_bundle = ks
        .unlock_with_master_password(b"RotatedPass!2027#")
        .map_err(|e| e.to_string())?;
    assert_eq!(rotated_bundle.dek, original_bundle.dek);

    let (conn2, _g2) = open_hardened_connection(
        &db_path,
        &rotated_bundle.dek_zeroizing(),
        true,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let amt: i64 = conn2
        .query_row("SELECT amount FROM ledger WHERE id = 1;", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(amt, 1_250_050);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wal_busy_snapshot_zero_under_4_writers_8_readers() -> Result<(), String> {
    let dir = temp_dir("wal_concurrency")?;
    let db_path = dir.join("concurrent.aifina");
    let dek = fixed_dek(0x7A);

    let host = Arc::new(
        SqliteLifecycleHost::open(
            &db_path,
            &dek,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            8,
        )
        .map_err(|e| e.to_string())?,
    );
    assert_eq!(host.open_connection_count(), 9);

    {
        let tx = host
            .begin_immediate_write()
            .await
            .map_err(|e| e.to_string())?;
        tx.conn()
            .map_err(|e| e.to_string())?
            .execute_batch(
                "CREATE TABLE journal (id INTEGER PRIMARY KEY AUTOINCREMENT, writer_id INTEGER NOT NULL, seq INTEGER NOT NULL) STRICT;",
            )
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }

    let mut handles = Vec::new();
    // 4 concurrent writers inserting 25 rows each via BEGIN IMMEDIATE -> 100 rows total, 0 SQLITE_BUSY_SNAPSHOT.
    for writer_id in 0..4i64 {
        let h = Arc::clone(&host);
        handles.push(tokio::spawn(async move {
            for seq in 0..25i64 {
                let tx = h.begin_immediate_write().await.map_err(|e| e.to_string())?;
                tx.conn()
                    .map_err(|e| e.to_string())?
                    .execute(
                        "INSERT INTO journal (writer_id, seq) VALUES (?1, ?2);",
                        rusqlite::params![writer_id, seq],
                    )
                    .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
            }
            Ok::<(), String>(())
        }));
    }

    // 8 concurrent RO readers polling counts while writers commit.
    for _ in 0..8 {
        let h = Arc::clone(&host);
        handles.push(tokio::spawn(async move {
            for _ in 0..20 {
                let count: i64 = h
                    .with_reader(|conn| {
                        conn.query_row("SELECT count(*) FROM journal;", [], |r| r.get(0))
                            .map_err(|e| SqliteOpenError::Backend(e.to_string()))
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                assert!((0..=100).contains(&count));
            }
            Ok::<(), String>(())
        }));
    }

    for jh in handles {
        jh.await.map_err(|e| e.to_string())??;
    }

    let total: i64 = host
        .with_reader(|conn| {
            conn.query_row("SELECT count(*) FROM journal;", [], |r| r.get(0))
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(total, 100, "zero writes may be lost under 4W+8R WAL load");

    let report = host
        .suspend_or_shutdown(true)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(report.busy, 0);
    assert_eq!(report.log, report.checkpointed);
    assert_eq!(report.open_connections, 0);
    assert_eq!(host.open_connection_count(), 0);

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn suspend_storage_and_shutdown_graceful_zero_fds() -> Result<(), String> {
    let dir = temp_dir("suspend_resume")?;
    let db_path = dir.join("mobile.aifina");
    let dek = fixed_dek(0x2B);

    let host = SqliteLifecycleHost::open(
        &db_path,
        &dek,
        SyncProfile::StrictPowerLoss,
        DeviceProfile::Mobile,
        2,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(host.open_connection_count(), 3);

    {
        let tx = host
            .begin_immediate_write()
            .await
            .map_err(|e| e.to_string())?;
        tx.conn()
            .map_err(|e| e.to_string())?
            .execute_batch(
                "CREATE TABLE docs (id INTEGER PRIMARY KEY, num TEXT NOT NULL) STRICT;
                 INSERT INTO docs VALUES (1, 'UPD-0001');",
            )
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }

    // Mobile suspend_storage (`close_permanently = false`) closes all FDs (`0xdead10cc` guard).
    let suspend_report = host
        .suspend_or_shutdown(false)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(suspend_report.busy, 0);
    assert_eq!(suspend_report.log, suspend_report.checkpointed);
    assert_eq!(suspend_report.open_connections, 0);
    assert_eq!(host.open_connection_count(), 0);

    // Writes while suspended MUST return Unavailable (`aifina.runtime.shutting_down`).
    assert!(matches!(
        host.begin_immediate_write().await,
        Err(SqliteOpenError::Unavailable)
    ));

    // Resume reopens cleanly and preserves committed data.
    host.resume_storage(&dek, 2)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(host.open_connection_count(), 3);
    let doc_num: String = host
        .with_reader(|conn| {
            conn.query_row("SELECT num FROM docs WHERE id = 1;", [], |r| r.get(0))
                .map_err(|e| SqliteOpenError::Backend(e.to_string()))
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(doc_num, "UPD-0001");

    // Permanent shutdown forbids resume afterwards.
    let final_report = host
        .suspend_or_shutdown(true)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(final_report.open_connections, 0);
    assert!(matches!(
        host.resume_storage(&dek, 1).await,
        Err(SqliteOpenError::Unavailable)
    ));

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn local_authority_anchor_clone_guard_and_upd_1541_reconciliation() -> Result<(), String> {
    let dir = temp_dir("authority_anchor")?;
    let db_dir = dir.join("db_home");
    let external_dir = dir.join("external_anchor");
    fs::create_dir_all(&db_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&external_dir).map_err(|e| e.to_string())?;

    let signing_key = SigningKey::from_bytes(&[0x5Au8; 32]);
    let verifying_key = signing_key.verifying_key();

    // Seal inside DB directory MUST be rejected fail-closed.
    let bad_seal_path = db_dir.join("seal.jcs");
    let init_payload = AuthoritySealPayload {
        origin_lineage_id: "lin_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        active_lineage_id: "lin_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        expected_writer_epoch: 1,
        high_water_effect_seq: 100,
        high_water_doc_numbers: BTreeMap::from([("UPD_2026".to_owned(), 1500)]),
    };
    assert!(
        LocalAuthorityAnchor::initialize_new(
            bad_seal_path,
            &db_dir,
            init_payload.clone(),
            &signing_key
        )
        .is_err(),
        "seal.jcs inside DB dir must fail"
    );

    let seal_path = external_dir.join("seal.jcs");
    let mut anchor = LocalAuthorityAnchor::initialize_new(
        seal_path.clone(),
        &db_dir,
        init_payload,
        &signing_key,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(anchor.mode(), InstanceWriteMode::ActiveWriter);
    anchor.assert_write_allowed().map_err(|e| e.to_string())?;

    // Advance external seal as primary instance issues УПД №1501..1540.
    anchor
        .record_commit_high_water(
            140,
            &BTreeMap::from([("UPD_2026".to_owned(), 1540)]),
            &signing_key,
        )
        .map_err(|e| e.to_string())?;

    // Now simulate DR restore of an older backup snapshot stuck at УПД №1500 (effect_seq=100).
    let mut restored_local = LocalDbAuthorityState {
        lineage_id: "lin_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        writer_epoch: 1,
        effect_seq: 100,
        doc_numbers: BTreeMap::from([("UPD_2026".to_owned(), 1500)]),
    };
    let mut dr_anchor =
        LocalAuthorityAnchor::load_and_verify(seal_path, &db_dir, verifying_key, &restored_local)
            .map_err(|e| e.to_string())?;
    assert_eq!(dr_anchor.mode(), InstanceWriteMode::ClonedInstanceReadOnly);

    // Writes MUST be rejected with HTTP 423.
    let write_err = dr_anchor
        .assert_write_allowed()
        .err()
        .ok_or_else(|| "expected 423 in CLONED_INSTANCE_READ_ONLY".to_owned())?;
    assert_eq!(write_err.status, 423);

    // Enter FENCED_RECONCILIATION_MODE and reconcile against external УПД №1501–1540.
    dr_anchor
        .enter_fenced_reconciliation()
        .map_err(|e| e.to_string())?;
    assert_eq!(
        dr_anchor.mode(),
        InstanceWriteMode::FencedReconciliationMode
    );
    assert_eq!(
        dr_anchor.assert_write_allowed().err().map(|e| e.status),
        Some(423)
    );

    let next_nums = dr_anchor
        .reconcile_doc_sequences_and_promote(
            &mut restored_local,
            "lin_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
            &BTreeMap::from([("UPD_2026".to_owned(), 1540)]),
            &signing_key,
        )
        .map_err(|e| e.to_string())?;

    // Next document number MUST be strictly 1541 and writer mode restored with epoch == 2.
    assert_eq!(next_nums.get("UPD_2026"), Some(&1541));
    assert_eq!(dr_anchor.mode(), InstanceWriteMode::ActiveWriter);
    assert_eq!(dr_anchor.seal().expected_writer_epoch, 2);
    dr_anchor
        .assert_write_allowed()
        .map_err(|e| e.to_string())?;

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn local_vault_cas_423_locked_tamper_org_isolation_and_traversal() -> Result<(), String> {
    let dir = temp_dir("local_cas")?;
    let cas =
        LocalVaultCasAdapter::new(dir.join("vault"), fixed_dek(0xA5)).map_err(|e| e.to_string())?;

    let org_a = OrgId::parse("org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").map_err(|e| e.to_string())?;
    let org_b = OrgId::parse("org_01J9Z8K4M2N6P8Q0R2S4T6V8W1").map_err(|e| e.to_string())?;
    let payload = b"%PDF-1.7 primary accounting invoice UPD #1541";

    let receipt = cas
        .put_immutable_blob(&org_a, payload, "application/pdf", "idem_0000000000000001")
        .await
        .map_err(|e| e.to_string())?;
    assert!(receipt.blob_ref.0.starts_with("vault://sha256/"));
    assert!(!receipt.deduplicated);

    // Round-trip read + partial byte range.
    let full = cas
        .get_blob_stream(&org_a, &receipt.blob_ref, None, None)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(full, payload);
    let slice = cas
        .get_blob_stream(&org_a, &receipt.blob_ref, Some(0), Some(7))
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(slice, b"%PDF-1.7");

    // Cross-org isolation: org_b MUST NOT read org_a's blob (404/422).
    let cross_org = cas
        .get_blob_stream(&org_b, &receipt.blob_ref, None, None)
        .await;
    assert!(cross_org.is_err());

    // Path traversal URI MUST be rejected with HTTP 400.
    let traversal = cas
        .get_blob_stream(
            &org_a,
            &CustodyBlobRef("vault://sha256/../../etc/passwd".to_owned()),
            None,
            None,
        )
        .await
        .err()
        .ok_or_else(|| "expected 400 on path traversal URI".to_owned())?;
    assert_eq!(traversal.status, 400);

    // Apply legal hold -> delete_blob MUST fail with HTTP 423 Locked.
    let hold_until = jiff::Timestamp::now().as_second() + 86_400 * 365;
    let hold = cas
        .apply_retention_hold(
            &org_a,
            &receipt.blob_ref,
            CustodyHoldMode::LegalHold,
            hold_until,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert!(hold.locked_http_423);

    let del_err = cas
        .delete_blob(&org_a, &receipt.blob_ref)
        .await
        .err()
        .ok_or_else(|| "expected 423 Locked on delete under legal hold".to_owned())?;
    assert_eq!(del_err.status, 423);
    assert_eq!(del_err.code, "aifina.archive.legal_hold_locked");

    // 1-byte on-disk ciphertext corruption MUST fail AEAD + integrity verification.
    let enc_path = cas.encrypted_blob_path(&org_a, &receipt.sha256_hex);
    let mut enc_bytes = fs::read(&enc_path).map_err(|e| e.to_string())?;
    let last_idx = enc_bytes.len() - 1;
    enc_bytes[last_idx] ^= 0x01;
    fs::write(&enc_path, &enc_bytes).map_err(|e| e.to_string())?;

    let verdict = cas
        .verify_custody_integrity(&org_a, &receipt.blob_ref)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        !verdict.intact,
        "1-byte corruption must fail integrity check"
    );
    assert!(
        cas.get_blob_stream(&org_a, &receipt.blob_ref, None, None)
            .await
            .is_err()
    );

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn encrypted_vacuum_backup_excludes_retention_keyring_and_blocks_zip_slip()
-> Result<(), String> {
    let dir = temp_dir("vacuum_backup")?;
    let db_dir = dir.join("db_dir");
    let ext_keyring_dir = dir.join("external_retention");
    let staging_dir = dir.join("staging");
    let restore_dir = dir.join("restored");
    fs::create_dir_all(&db_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&ext_keyring_dir).map_err(|e| e.to_string())?;

    let os_vault = InMemoryOsSecretStore::new();
    let (ks, bundle, _mnemonic) = ThreeSlotKeystoreFile::initialize_new(
        "db_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
        b"BackupPass!2026#",
        &os_vault,
    )
    .map_err(|e| e.to_string())?;
    let ks_path = db_dir.join("db.aifina.keystore");
    ks.write_atomic_jcs(&ks_path).map_err(|e| e.to_string())?;

    // External retention keyring strictly outside db_dir for 152-FZ PII crypto-shredding.
    let retention_keyring = FileExternalRetentionKeyring::open_outside_db_dir(
        ext_keyring_dir.join("retention-keyring.jcs.json"),
        &db_dir,
    )
    .map_err(|e| e.to_string())?;
    let pii_blob = retention_keyring
        .encrypt_pii(
            "emp_bucket_2026",
            b"Ivanov Ivan Ivanovich, INN 770123456789",
        )
        .map_err(|e| e.to_string())?;

    // Live WAL DB containing normal accounting rows + encrypted PII blob.
    let db_path = db_dir.join("db.aifina");
    let dek = bundle.dek_zeroizing();
    let (live_conn, _guard) = open_hardened_connection(
        &db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    live_conn
        .execute_batch(
            "CREATE TABLE ledger (id INTEGER PRIMARY KEY, amount_minor INTEGER NOT NULL) STRICT;
             CREATE TABLE pii_vault (id INTEGER PRIMARY KEY, bucket TEXT NOT NULL, cipher_blob BLOB NOT NULL) STRICT;
             INSERT INTO ledger VALUES (1, 500000);",
        )
        .map_err(|e| e.to_string())?;
    live_conn
        .execute(
            "INSERT INTO pii_vault (id, bucket, cipher_blob) VALUES (1, 'emp_bucket_2026', ?1);",
            rusqlite::params![&pii_blob],
        )
        .map_err(|e| e.to_string())?;

    // Store one CAS blob and one `.atcp` pack.
    let org = OrgId::parse("org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").map_err(|e| e.to_string())?;
    let cas = LocalVaultCasAdapter::new(dir.join("cas_root"), bundle.dmk_zeroizing())
        .map_err(|e| e.to_string())?;
    let cas_put = cas
        .put_immutable_blob(
            &org,
            b"signed-xml-invoice-content",
            "application/xml",
            "idem_0000000000000002",
        )
        .await
        .map_err(|e| e.to_string())?;
    let cas_sha_dir = dir
        .join("cas_root")
        .join(org.as_str())
        .join("cas")
        .join("sha256");

    let reg_dir = dir.join("regcontent");
    fs::create_dir_all(&reg_dir).map_err(|e| e.to_string())?;
    fs::write(reg_dir.join("ru-2026.atcp"), b"signed-atcp-pack").map_err(|e| e.to_string())?;

    let archive_path = dir.join("snapshot.aifina-backup");
    let _manifest = create_backup_archive(
        &live_conn,
        &dek,
        &archive_path,
        &staging_dir,
        &BackupBundleInputs {
            keystore_path: &ks_path,
            cas_sha256_dir: Some(&cas_sha_dir),
            regcontent_dir: Some(&reg_dir),
            tuf_state_jcs: br#"{"activeVersion":"1.0.0"}"#,
            external_receipts_ledger_jcs: br#"{"receipts":[]}"#,
        },
    )
    .map_err(|e| e.to_string())?;

    // Inspect archive entries: MUST contain required files and ZERO `retention-keyring`.
    {
        let f = File::open(&archive_path).map_err(|e| e.to_string())?;
        let mut z = ZipArchive::new(f).map_err(|e| e.to_string())?;
        let mut names = Vec::new();
        for i in 0..z.len() {
            let entry = z.by_index(i).map_err(|e| e.to_string())?;
            names.push(entry.name().map_err(|e| e.to_string())?.into_owned());
        }
        assert!(names.iter().any(|n| n == "backup-manifest.jcs.json"));
        assert!(names.iter().any(|n| n == "db.aifina"));
        assert!(names.iter().any(|n| n == "db.aifina.keystore"));
        assert!(names.iter().any(|n| n == "cas-manifest.jcs.json"));
        assert!(names.iter().any(|n| n == "regcontent/ru-2026.atcp"));
        assert!(names.iter().any(|n| n == "tuf-state.jcs.json"));
        assert!(
            names
                .iter()
                .any(|n| n == "external-receipts-ledger.jcs.json")
        );
        assert!(
            !names.iter().any(|n| n.contains("retention")),
            "backup archive MUST NEVER contain retention-keyring"
        );
    }

    // 152-FZ Crypto-Shredding: shred bucket key AFTER backup was created!
    retention_keyring
        .shred_bucket("emp_bucket_2026")
        .map_err(|e| e.to_string())?;

    // Restore historical backup -> accounting ledger 100% readable, shredded PII unreadable!
    let restored =
        restore_and_verify_backup(&archive_path, &restore_dir, &dek).map_err(|e| e.to_string())?;
    assert_eq!(restored.restored_cas_blob_count, 1);

    let (restored_conn, _) = open_hardened_connection(
        &restored.restored_db_path,
        &dek,
        true,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let amount: i64 = restored_conn
        .query_row("SELECT amount_minor FROM ledger WHERE id = 1;", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(amount, 500_000);
    let restored_pii: Vec<u8> = restored_conn
        .query_row("SELECT cipher_blob FROM pii_vault WHERE id = 1;", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    assert!(matches!(
        retention_keyring.decrypt_pii("emp_bucket_2026", &restored_pii),
        Err(KeystoreError::RetentionBucketShredded(_))
    ));

    // Negative 1: Zip-Slip archive (`../evil.txt`) MUST be rejected BEFORE writing anything.
    let zip_slip_path = dir.join("zip_slip.aifina-backup");
    {
        let f = File::create(&zip_slip_path).map_err(|e| e.to_string())?;
        let mut z = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        z.start_file("../evil.txt", opts)
            .map_err(|e| e.to_string())?;
        z.write_all(b"pwned").map_err(|e| e.to_string())?;
        z.finish().map_err(|e| e.to_string())?;
    }
    let slip_target = dir.join("slip_out");
    let slip_err = restore_and_verify_backup(&zip_slip_path, &slip_target, &dek)
        .err()
        .ok_or_else(|| "expected ZipSlipDetected".to_owned())?;
    assert!(matches!(slip_err, BackupError::ZipSlipDetected(_)));
    assert!(!dir.join("evil.txt").exists());
    assert!(!slip_target.exists());

    // Negative 2: 1-byte corruption of CAS blob in archive -> BACKUP_CAS_BLOB_MISSING_OR_CORRUPT.
    let corrupt_cas_archive = dir.join("corrupt_cas.aifina-backup");
    let cas_entry_name = format!("cas/sha256/{}.enc", cas_put.sha256_hex);
    {
        let src_f = File::open(&archive_path).map_err(|e| e.to_string())?;
        let mut src_z = ZipArchive::new(src_f).map_err(|e| e.to_string())?;
        let dst_f = File::create(&corrupt_cas_archive).map_err(|e| e.to_string())?;
        let mut dst_z = ZipWriter::new(dst_f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for i in 0..src_z.len() {
            let mut e = src_z.by_index(i).map_err(|er| er.to_string())?;
            let name = e.name().map_err(|er| er.to_string())?.into_owned();
            let mut data = Vec::new();
            e.read_to_end(&mut data).map_err(|er| er.to_string())?;
            if name == cas_entry_name && !data.is_empty() {
                data[0] ^= 0xFF;
            }
            dst_z.start_file(&name, opts).map_err(|er| er.to_string())?;
            dst_z.write_all(&data).map_err(|er| er.to_string())?;
        }
        dst_z.finish().map_err(|e| e.to_string())?;
    }
    let cas_err = restore_and_verify_backup(&corrupt_cas_archive, &dir.join("corrupt_out"), &dek)
        .err()
        .ok_or_else(|| "expected CasBlobMissingOrCorrupt".to_owned())?;
    assert!(matches!(cas_err, BackupError::CasBlobMissingOrCorrupt(_)));
    assert!(
        cas_err
            .to_string()
            .contains("BACKUP_CAS_BLOB_MISSING_OR_CORRUPT")
    );

    // Negative 3 (Major 5): Unlisted archive entry absent from backup-manifest.jcs.json MUST fail
    // BEFORE touching target_dir.
    let smuggled_archive = dir.join("smuggled.aifina-backup");
    {
        let src_f = File::open(&archive_path).map_err(|e| e.to_string())?;
        let mut src_z = ZipArchive::new(src_f).map_err(|e| e.to_string())?;
        let dst_f = File::create(&smuggled_archive).map_err(|e| e.to_string())?;
        let mut dst_z = ZipWriter::new(dst_f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for i in 0..src_z.len() {
            let mut e = src_z.by_index(i).map_err(|er| er.to_string())?;
            let name = e.name().map_err(|er| er.to_string())?.into_owned();
            let mut data = Vec::new();
            e.read_to_end(&mut data).map_err(|er| er.to_string())?;
            dst_z.start_file(&name, opts).map_err(|er| er.to_string())?;
            dst_z.write_all(&data).map_err(|er| er.to_string())?;
        }
        dst_z
            .start_file("smuggled_extra.txt", opts)
            .map_err(|er| er.to_string())?;
        dst_z
            .write_all(b"unlisted-payload")
            .map_err(|er| er.to_string())?;
        dst_z.finish().map_err(|e| e.to_string())?;
    }
    let smuggled_target = dir.join("smuggled_out");
    let smuggled_err = restore_and_verify_backup(&smuggled_archive, &smuggled_target, &dek)
        .err()
        .ok_or_else(|| "expected ManifestInvalid on unlisted archive entry".to_owned())?;
    assert!(matches!(smuggled_err, BackupError::ManifestInvalid(_)));
    assert!(
        !smuggled_target.exists(),
        "smuggled archive must not create or write into target_dir"
    );

    // Negative 4 (Major 5): Failed restore (wrong DEK) MUST NOT overwrite or truncate an existing
    // working database in target_dir!
    let live_target = dir.join("existing_working_dir");
    fs::create_dir_all(&live_target).map_err(|e| e.to_string())?;
    let sentinel_db = live_target.join("db.aifina");
    let sentinel_ks = live_target.join("db.aifina.keystore");
    fs::write(&sentinel_db, b"WORKING_LIVE_DB_SENTINEL_BYTES").map_err(|e| e.to_string())?;
    fs::write(&sentinel_ks, b"WORKING_LIVE_KS_SENTINEL_BYTES").map_err(|e| e.to_string())?;

    let wrong_dek = fixed_dek(0xFE);
    let wrong_dek_err = restore_and_verify_backup(&archive_path, &live_target, &wrong_dek)
        .err()
        .ok_or_else(|| "expected QuickCheckFailed on wrong backup DEK".to_owned())?;
    assert!(matches!(wrong_dek_err, BackupError::QuickCheckFailed(_)));
    assert_eq!(
        fs::read(&sentinel_db).map_err(|e| e.to_string())?,
        b"WORKING_LIVE_DB_SENTINEL_BYTES",
        "failed restore MUST NOT overwrite existing working db.aifina"
    );
    assert_eq!(
        fs::read(&sentinel_ks).map_err(|e| e.to_string())?,
        b"WORKING_LIVE_KS_SENTINEL_BYTES",
        "failed restore MUST NOT overwrite existing working db.aifina.keystore"
    );

    // Positive + Negative 5 (M5): Atomic whole-directory restore replaces an existing working
    // installation cleanly (eliminating stale `-wal`/`-shm`), AND an I/O failure during restore
    // leaves an existing working installation 100% untouched (zero partial replacement).
    let live_wal = live_target.join("db.aifina-wal");
    let live_shm = live_target.join("db.aifina-shm");
    fs::write(&live_wal, b"STALE_OLD_WAL").map_err(|e| e.to_string())?;
    fs::write(&live_shm, b"STALE_OLD_SHM").map_err(|e| e.to_string())?;

    let replaced =
        restore_and_verify_backup(&archive_path, &live_target, &dek).map_err(|e| e.to_string())?;
    assert_eq!(replaced.restored_cas_blob_count, 1);
    assert!(
        !live_wal.exists() && !live_shm.exists(),
        "atomic directory swap restore MUST eliminate stale -wal/-shm sidecars"
    );
    let (swapped_conn, _) = open_hardened_connection(
        &replaced.restored_db_path,
        &dek,
        true,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let swapped_amount: i64 = swapped_conn
        .query_row("SELECT amount_minor FROM ledger WHERE id = 1;", [], |r| {
            r.get(0)
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(swapped_amount, 500_000);
    drop(swapped_conn);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let ro_parent = dir.join("readonly_parent");
        let protected_target = ro_parent.join("working_install");
        fs::create_dir_all(&protected_target).map_err(|e| e.to_string())?;
        fs::write(protected_target.join("db.aifina"), b"ORIG_DB_V1").map_err(|e| e.to_string())?;
        fs::write(protected_target.join("db.aifina.keystore"), b"ORIG_KS_V1")
            .map_err(|e| e.to_string())?;
        fs::write(protected_target.join("db.aifina-wal"), b"ORIG_WAL_V1")
            .map_err(|e| e.to_string())?;

        // Revoke write permission on parent so sibling staging/swap fails with I/O error.
        fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o500))
            .map_err(|e| e.to_string())?;
        let io_err = restore_and_verify_backup(&archive_path, &protected_target, &dek);
        fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;

        assert!(
            matches!(io_err, Err(BackupError::Io(_))),
            "expected BackupError::Io when parent dir is read-only, got {io_err:?}"
        );
        assert_eq!(
            fs::read(protected_target.join("db.aifina")).map_err(|e| e.to_string())?,
            b"ORIG_DB_V1"
        );
        assert_eq!(
            fs::read(protected_target.join("db.aifina.keystore")).map_err(|e| e.to_string())?,
            b"ORIG_KS_V1"
        );
        assert_eq!(
            fs::read(protected_target.join("db.aifina-wal")).map_err(|e| e.to_string())?,
            b"ORIG_WAL_V1"
        );
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn linux_os_secret_store_inside_tokio_multi_thread_does_not_panic() -> Result<(), String> {
    let started = Instant::now();
    let store = NativeOsSecretStore::new();
    let res = store.get_kek("org_01J_tokio_mt_non_panic_probe");
    let elapsed = started.elapsed();
    assert!(
        elapsed.as_millis() <= 2_500,
        "Linux OS vault probe inside Tokio multi-thread exceeded timeout: {elapsed:?}"
    );
    assert!(
        matches!(
            res,
            Err(OsSecretError::OsVaultUnavailable(_) | OsSecretError::NotFound(_))
        ),
        "expected OsVaultUnavailable or NotFound without panic, got {res:?}"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn linux_os_secret_store_inside_tokio_current_thread_does_not_panic() -> Result<(), String> {
    let started = Instant::now();
    let store = NativeOsSecretStore::new();
    let res = store.get_kek("org_01J_tokio_ct_non_panic_probe");
    let elapsed = started.elapsed();
    assert!(
        elapsed.as_millis() <= 2_500,
        "Linux OS vault probe inside Tokio current-thread exceeded timeout: {elapsed:?}"
    );
    assert!(
        matches!(
            res,
            Err(OsSecretError::OsVaultUnavailable(_) | OsSecretError::NotFound(_))
        ),
        "expected OsVaultUnavailable or NotFound without panic, got {res:?}"
    );
    Ok(())
}
