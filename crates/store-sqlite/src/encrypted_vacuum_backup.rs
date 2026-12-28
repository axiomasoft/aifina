//! Self-contained encrypted `.aifina-backup` archive creator & verifier (`ADR-005`, `OPUS-Z7-10`).
//!
//! Guarantees:
//! - Hot online snapshot strictly via SQLite `VACUUM main INTO 'file:...?cipher=chacha20&key=raw:hex:...'`
//!   (zero third-party WAL streaming tools).
//! - Verifies `>= 4096` bytes, absence of plaintext `"SQLite format 3\0"` header, and
//!   `PRAGMA quick_check == 'ok'`.
//! - Archive contains: `backup-manifest.jcs.json`, `db.aifina`, `db.aifina.keystore` (strictly
//!   EXCLUDING `retention-keyring` so 152-FZ PII crypto-shredding stays effective across historical
//!   backups!), `cas/sha256/*`, `cas-manifest.jcs.json`, `regcontent/*.atcp`, `tuf-state.jcs.json`,
//!   and `external-receipts-ledger.jcs.json`.
//! - Fail-closed Zip-Slip protection strictly BEFORE extracting any file, and fail-closed
//!   `BACKUP_CAS_BLOB_MISSING_OR_CORRUPT` on missing or 1-byte-corrupted CAS blobs.

#![forbid(unsafe_code)]

mod archive;
mod create;
pub use create::{create_backup_archive, ensure_single_org_db_scope};
pub mod org_archive;
mod restore;
pub use restore::restore_and_verify_backup;
pub use restore::restore_and_verify_backup_with_worm_replay;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static RESTORE_STAGING_COUNTER: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static COPYING_SNAPSHOT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// SQLite 3.54 copies rows to a private vacuum_<16 hex digits> schema.
/// Only the synchronous VACUUM below may authorize these destination inserts.
pub(crate) fn snapshot_destination(database: Option<&str>) -> bool {
    COPYING_SNAPSHOT.get()
        && database
            .and_then(|name| name.strip_prefix("vacuum_"))
            .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(crate) fn is_copying_snapshot() -> bool {
    COPYING_SNAPSHOT.get()
}

struct StagingDirGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingDirGuard {
    const fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    const fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn sync_dir_best_effort(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Atomically publishes a fully staged & verified sibling directory onto `target_dir` so a
/// working installation can NEVER be left with a partially replaced `(db, keystore, wal)` set.
///
/// - If `target_dir` does not yet exist: single atomic `rename(staging_dir, target_dir)`.
/// - If `target_dir` already exists:
///   - On Linux/macOS: single atomic kernel `RENAME_EXCHANGE` (`renameat2` / `renamex_np`),
///     swapping the complete verified tree in one syscall and removing the swapped-out old tree.
///   - Fallback (Windows or filesystems lacking `RENAME_EXCHANGE`): rename `target_dir` aside to a
///     unique sibling, rename `staging_dir -> target_dir`, and immediately roll back
///     `old_dir -> target_dir` if the second rename fails.
fn publish_staged_dir_atomic(
    staging_guard: &mut StagingDirGuard,
    staging_parent: &Path,
    target_dir: &Path,
) -> Result<(), BackupError> {
    let staging_dir = staging_guard.path.clone();
    if target_dir.symlink_metadata().is_err() {
        fs::rename(&staging_dir, target_dir).map_err(|e| BackupError::Io(e.to_string()))?;
        staging_guard.disarm();
        sync_dir_best_effort(staging_parent);
        return Ok(());
    }

    let target_meta =
        fs::symlink_metadata(target_dir).map_err(|e| BackupError::Io(e.to_string()))?;
    if target_meta.file_type().is_symlink() || !target_meta.is_dir() {
        return Err(BackupError::Io(format!(
            "refusing atomic restore over non-directory target '{}'",
            target_dir.display()
        )));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        use rustix::io::Errno;
        match renameat_with(CWD, &staging_dir, CWD, target_dir, RenameFlags::EXCHANGE) {
            Ok(()) => {
                // `target_dir` now atomically points to the complete verified restore (zero stale
                // `-wal`/`-shm`), and `staging_dir` points to the displaced old directory which
                // `staging_guard` removes on drop.
                sync_dir_best_effort(staging_parent);
                return Ok(());
            }
            Err(Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP) => {
                // Filesystem does not support RENAME_EXCHANGE; fall through to rollback-safe swap.
            }
            Err(err) => {
                return Err(BackupError::Io(format!(
                    "atomic RENAME_EXCHANGE failed (working installation untouched): {err}"
                )));
            }
        }
    }

    let old_dir = staging_parent.join(format!(
        ".aifina_restore_prev_{}_{}",
        std::process::id(),
        RESTORE_STAGING_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::rename(target_dir, &old_dir).map_err(|e| {
        BackupError::Io(format!(
            "failed moving existing installation aside (untouched): {e}"
        ))
    })?;
    match fs::rename(&staging_dir, target_dir) {
        Ok(()) => {
            staging_guard.disarm();
            sync_dir_best_effort(staging_parent);
            let _ = fs::remove_dir_all(&old_dir);
            sync_dir_best_effort(staging_parent);
            Ok(())
        }
        Err(pub_err) => {
            let _ = fs::rename(&old_dir, target_dir);
            sync_dir_best_effort(staging_parent);
            Err(BackupError::Io(format!(
                "atomic restore publication failed (original installation rolled back): {pub_err}"
            )))
        }
    }
}

fn write_file_atomic(dest: &Path, data: &[u8]) -> Result<(), BackupError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| BackupError::Io(e.to_string()))?;
    }
    let tmp_name = format!(
        ".{}.restore.{}.tmp",
        dest.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("artifact"),
        RESTORE_STAGING_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let tmp_path = dest.with_file_name(tmp_name);
    {
        let mut out = File::create(&tmp_path).map_err(|e| BackupError::Io(e.to_string()))?;
        out.write_all(data)
            .map_err(|e| BackupError::Io(e.to_string()))?;
        out.sync_all().map_err(|e| BackupError::Io(e.to_string()))?;
    }
    fs::rename(&tmp_path, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        BackupError::Io(e.to_string())
    })?;
    #[cfg(unix)]
    if let Some(parent) = dest.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

use ed25519_dalek::VerifyingKey;
use aifina_core::canonicalize_jcs_bytes;
use aifina_org::pii_vault::{ReplayReport, SignedWormActHistory};
use aifina_ports::ExternalRetentionKeyringPort;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::pii_vault_sqlite::reapply_worm_history_on_sqlite_conn;
use crate::standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection};

/// Backup archive format version.
pub const BACKUP_FORMAT_VERSION: &str = "aifina.backup.v1";

/// Errors produced by encrypted backup creation and restore verification.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    /// Attempted `VACUUM INTO` while a transaction is active.
    #[error("VACUUM_INTO_INSIDE_TRANSACTION")]
    VacuumInsideTransaction,
    /// Backup database file has plaintext `"SQLite format 3\\0"` header or is truncated.
    #[error("BACKUP_PLAINTEXT_HEADER_LEAK")]
    PlaintextHeaderLeak,
    /// Restored or staged database failed `PRAGMA quick_check`.
    #[error("BACKUP_QUICK_CHECK_FAILED: {0}")]
    QuickCheckFailed(String),
    /// Archive attempted Zip-Slip path traversal or contained a symlink.
    #[error("ZIP_SLIP_DETECTED: {0}")]
    ZipSlipDetected(String),
    /// Forbidden `retention-keyring` file detected inside `.aifina-backup` archive.
    #[error("BACKUP_FORBIDDEN_RETENTION_KEYRING: {0}")]
    ForbiddenRetentionKeyring(String),
    /// Required CAS blob listed in `cas-manifest.jcs.json` is missing or failed digest verification.
    #[error("BACKUP_CAS_BLOB_MISSING_OR_CORRUPT: {0}")]
    CasBlobMissingOrCorrupt(String),
    /// Required backup artifact or manifest entry is missing or failed integrity check.
    #[error("BACKUP_MANIFEST_INVALID: {0}")]
    ManifestInvalid(String),
    /// Backup contains a 152-FZ PII Vault (`pii_vault_subject`), so publishing without verified
    /// surviving WORM destruction history & pre-publication replay is forbidden (fail-closed).
    #[error("BACKUP_WORM_DESTRUCTION_REPLAY_REQUIRED: {0}")]
    WormDestructionReplayRequired(String),
    /// Surviving WORM destruction history failed signature, chain, cutoff, or replay verification.
    #[error("BACKUP_WORM_HISTORY_UNVERIFIABLE: {0}")]
    WormHistoryUnverifiable(String),
    /// Underlying SQLite or filesystem I/O error.
    #[error("backup I/O error: {0}")]
    Io(String),
}

/// Cryptographic digest metadata for a single file in the backup archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntryDigest {
    /// Exact uncompressed byte size.
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 digest.
    pub sha256_hex: String,
    /// Lowercase hex BLAKE3 digest.
    pub blake3_hex: String,
}

/// Canonical `cas-manifest.jcs.json` inside `.aifina-backup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CasManifest {
    /// Format version.
    pub format_version: String,
    /// Map of archive-relative CAS path (`cas/sha256/...`) to digests.
    pub blobs: BTreeMap<String, ArchiveEntryDigest>,
}

/// Canonical `backup-manifest.jcs.json` inside `.aifina-backup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    /// Format version (`"aifina.backup.v1"`).
    pub format_version: String,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_utc_ms: i64,
    /// Canonical SHA-256 of `db.aifina`.
    pub db_sha256_hex: String,
    /// Canonical SHA-256 of `db.aifina.keystore`.
    pub keystore_sha256_hex: String,
    /// Canonical SHA-256 of `cas-manifest.jcs.json`.
    pub cas_manifest_sha256_hex: String,
    /// All archive entries mapped to their SHA-256 and BLAKE3 digests.
    pub entries: BTreeMap<String, ArchiveEntryDigest>,
}

/// Inputs bundled into a self-contained `.aifina-backup` archive.
pub struct BackupBundleInputs<'a> {
    /// Path to `<db>.aifina.keystore` (copied into `db.aifina.keystore`).
    pub keystore_path: &'a Path,
    /// Optional directory containing encrypted CAS blobs (`*.enc` under `<cas_sha256_dir>`).
    pub cas_sha256_dir: Option<&'a Path>,
    /// Optional directory containing signed regulatory `.atcp` packs.
    pub regcontent_dir: Option<&'a Path>,
    /// Canonical JSON bytes for `tuf-state.jcs.json`.
    pub tuf_state_jcs: &'a [u8],
    /// Canonical JSON bytes for `external-receipts-ledger.jcs.json`.
    pub external_receipts_ledger_jcs: &'a [u8],
}

/// Pre-publication WORM destruction replay context required whenever restoring a `.aifina-backup`
/// containing a 152-FZ PII Vault (`pii_vault_subject`).
pub struct BackupWormReplayContext<'a> {
    /// Surviving external retention keyring (outside DB dir).
    pub keyring: &'a dyn ExternalRetentionKeyringPort,
    /// Independently surviving Ed25519-signed & hash-chained WORM destruction act history.
    pub worm_history: &'a SignedWormActHistory,
    /// Required trusted cutoff UTC epoch ms through which `worm_history` MUST be valid.
    pub required_cutoff_utc_ms: i64,
    /// Trusted verifying key for `worm_history`.
    pub verifying_key: &'a VerifyingKey,
}

/// Result returned after [`restore_and_verify_backup`] or
/// [`restore_and_verify_backup_with_worm_replay`] succeeds.
#[derive(Debug, Clone)]
pub struct RestoredBackupInfo {
    /// Verified manifest read from `backup-manifest.jcs.json`.
    pub manifest: BackupManifest,
    /// Path to restored encrypted `db.aifina`.
    pub restored_db_path: PathBuf,
    /// Path to restored `db.aifina.keystore`.
    pub restored_keystore_path: PathBuf,
    /// Number of verified CAS blobs restored.
    pub restored_cas_blob_count: usize,
    /// Summary of pre-publication WORM destruction act replay (present when DB contains PII Vault).
    pub worm_replay_report: Option<ReplayReport>,
}

/// Executes an online encrypted snapshot via `VACUUM main INTO 'file:...?cipher=chacha20&key=raw:hex:...'`.
///
/// `live_conn` MUST be outside any active transaction (`is_autocommit() == true`) and
/// `staging_bak_path` MUST NOT already exist.
pub fn create_encrypted_vacuum_snapshot(
    live_conn: &Connection,
    staging_bak_path: &Path,
    backup_dek: &Zeroizing<[u8; 32]>,
) -> Result<(), BackupError> {
    if !live_conn.is_autocommit() {
        return Err(BackupError::VacuumInsideTransaction);
    }
    if let Some(parent) = staging_bak_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| BackupError::Io(e.to_string()))?;
    }
    if staging_bak_path.exists() {
        fs::remove_file(staging_bak_path).map_err(|e| BackupError::Io(e.to_string()))?;
    }

    live_conn
        .execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
        .map_err(|e| BackupError::Io(e.to_string()))?;

    let mut hex_bak = Zeroizing::new(String::with_capacity(64));
    for b in backup_dek.iter() {
        use std::fmt::Write;
        let _ = write!(&mut *hex_bak, "{b:02x}");
    }

    // RFC 3986 URI escaping for SQLite URI filename inside SQL string literal.
    let raw_path = staging_bak_path
        .to_str()
        .ok_or_else(|| BackupError::Io("non-utf8 staging path".to_owned()))?
        .replace('\\', "/");
    let mut uri_path = String::with_capacity(raw_path.len() + 8);
    for ch in raw_path.chars() {
        match ch {
            '%' => uri_path.push_str("%25"),
            '?' => uri_path.push_str("%3F"),
            '#' => uri_path.push_str("%23"),
            '\'' => uri_path.push_str("''"),
            c => uri_path.push(c),
        }
    }
    let scheme = if uri_path.starts_with('/') {
        "file:"
    } else {
        "file:///"
    };
    let sql = Zeroizing::new(format!(
        "VACUUM main INTO '{scheme}{uri_path}?cipher=chacha20&key=raw:hex:{}';",
        hex_bak.as_str()
    ));
    {
        struct SnapshotScope;
        impl Drop for SnapshotScope {
            fn drop(&mut self) {
                COPYING_SNAPSHOT.set(false);
            }
        }
        COPYING_SNAPSHOT.set(true);
        let _scope = SnapshotScope;
        live_conn
            .execute_batch(&sql)
            .map_err(|e| BackupError::Io(e.to_string()))?;
    }
    drop(sql);
    drop(hex_bak);

    verify_encrypted_db_file(staging_bak_path, backup_dek)
}

fn verify_encrypted_db_file(db_path: &Path, dek: &Zeroizing<[u8; 32]>) -> Result<(), BackupError> {
    let head = fs::read(db_path).map_err(|e| BackupError::Io(e.to_string()))?;
    if head.len() < 4096 || &head[..16] == b"SQLite format 3\0" {
        return Err(BackupError::PlaintextHeaderLeak);
    }
    let (verify_conn, _) = open_hardened_connection(
        db_path,
        dek,
        true,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| BackupError::QuickCheckFailed(e.to_string()))?;
    let qc: String = verify_conn
        .query_row("PRAGMA quick_check;", [], |r| r.get(0))
        .map_err(|e| BackupError::QuickCheckFailed(e.to_string()))?;
    if qc != "ok" {
        return Err(BackupError::QuickCheckFailed(qc));
    }
    Ok(())
}

/// Fail-closed Zip-Slip path validator for archive entries (`.aifina-backup` and TUF `.aup`).
pub fn validate_archive_entry_path(rel: &Path) -> Result<(), BackupError> {
    let raw = rel.to_string_lossy();
    if raw.is_empty() || raw.contains('\\') || raw.contains('\0') {
        return Err(BackupError::ZipSlipDetected(raw.into_owned()));
    }
    if rel.is_absolute() {
        return Err(BackupError::ZipSlipDetected(rel.display().to_string()));
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => {}
            Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_)
            | Component::CurDir => {
                return Err(BackupError::ZipSlipDetected(rel.display().to_string()));
            }
        }
    }
    Ok(())
}

fn is_forbidden_retention_keyring_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("retention-keyring") || lower.contains("retention_keyring")
}

fn digest_bytes(bytes: &[u8]) -> ArchiveEntryDigest {
    ArchiveEntryDigest {
        size_bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        sha256_hex: hex::encode(Sha256::digest(bytes)),
        blake3_hex: blake3::hash(bytes).to_hex().to_string(),
    }
}
