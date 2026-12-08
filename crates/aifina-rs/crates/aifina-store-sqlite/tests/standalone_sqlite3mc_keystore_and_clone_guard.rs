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

#[path = "standalone_sqlite3mc_keystore_and_clone_guard/authority.rs"]
mod authority;
#[path = "standalone_sqlite3mc_keystore_and_clone_guard/backup.rs"]
mod backup;
#[path = "standalone_sqlite3mc_keystore_and_clone_guard/database_open.rs"]
mod database_open;
#[path = "standalone_sqlite3mc_keystore_and_clone_guard/keystore.rs"]
mod keystore;
#[path = "standalone_sqlite3mc_keystore_and_clone_guard/vault.rs"]
mod vault;
#[path = "standalone_sqlite3mc_keystore_and_clone_guard/wal.rs"]
mod wal;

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
