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

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static RESTORE_STAGING_COUNTER: AtomicU64 = AtomicU64::new(1);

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

use aifina_core::canonicalize_jcs_bytes;
use aifina_org::pii_vault::{ReplayReport, SignedWormActHistory};
use aifina_ports::ExternalRetentionKeyringPort;
use ed25519_dalek::VerifyingKey;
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
    live_conn
        .execute_batch(&sql)
        .map_err(|e| BackupError::Io(e.to_string()))?;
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

/// Creates a complete self-contained `.aifina-backup` ZIP archive from a live `sqlite3mc`
/// connection (strictly excluding `retention-keyring`).
pub fn create_backup_archive(
    live_conn: &Connection,
    backup_dek: &Zeroizing<[u8; 32]>,
    output_archive_path: &Path,
    staging_dir: &Path,
    inputs: &BackupBundleInputs<'_>,
) -> Result<BackupManifest, BackupError> {
    fs::create_dir_all(staging_dir).map_err(|e| BackupError::Io(e.to_string()))?;
    let staging_db = staging_dir.join("db.aifina");
    create_encrypted_vacuum_snapshot(live_conn, &staging_db, backup_dek)?;

    let db_bytes = fs::read(&staging_db).map_err(|e| BackupError::Io(e.to_string()))?;
    let _ = fs::remove_file(&staging_db);
    let keystore_bytes =
        fs::read(inputs.keystore_path).map_err(|e| BackupError::Io(e.to_string()))?;

    let mut payload_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut cas_blobs_manifest: BTreeMap<String, ArchiveEntryDigest> = BTreeMap::new();

    payload_files.insert("db.aifina".to_owned(), db_bytes);
    payload_files.insert("db.aifina.keystore".to_owned(), keystore_bytes);
    payload_files.insert(
        "tuf-state.jcs.json".to_owned(),
        inputs.tuf_state_jcs.to_vec(),
    );
    payload_files.insert(
        "external-receipts-ledger.jcs.json".to_owned(),
        inputs.external_receipts_ledger_jcs.to_vec(),
    );

    if let Some(cas_dir) = inputs.cas_sha256_dir
        && cas_dir.exists()
    {
        let mut entries: Vec<PathBuf> = fs::read_dir(cas_dir)
            .map_err(|e| BackupError::Io(e.to_string()))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        entries.sort();
        for blob_file in entries {
            let Some(file_name) = blob_file.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if is_forbidden_retention_keyring_name(file_name) {
                continue;
            }
            let rel = format!("cas/sha256/{file_name}");
            validate_archive_entry_path(Path::new(&rel))?;
            let data = fs::read(&blob_file).map_err(|e| BackupError::Io(e.to_string()))?;
            cas_blobs_manifest.insert(rel.clone(), digest_bytes(&data));
            payload_files.insert(rel, data);
        }
    }

    if let Some(reg_dir) = inputs.regcontent_dir
        && reg_dir.exists()
    {
        let mut entries: Vec<PathBuf> = fs::read_dir(reg_dir)
            .map_err(|e| BackupError::Io(e.to_string()))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "atcp"))
            .collect();
        entries.sort();
        for pack_file in entries {
            let Some(file_name) = pack_file.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let rel = format!("regcontent/{file_name}");
            validate_archive_entry_path(Path::new(&rel))?;
            let data = fs::read(&pack_file).map_err(|e| BackupError::Io(e.to_string()))?;
            payload_files.insert(rel, data);
        }
    }

    let cas_manifest = CasManifest {
        format_version: BACKUP_FORMAT_VERSION.to_owned(),
        blobs: cas_blobs_manifest,
    };
    let cas_manifest_bytes = canonicalize_jcs_bytes(&cas_manifest)
        .map_err(|e| BackupError::ManifestInvalid(e.to_string()))?;
    payload_files.insert("cas-manifest.jcs.json".to_owned(), cas_manifest_bytes);

    let mut entry_digests = BTreeMap::new();
    for (name, data) in &payload_files {
        if is_forbidden_retention_keyring_name(name) {
            return Err(BackupError::ForbiddenRetentionKeyring(name.clone()));
        }
        entry_digests.insert(name.clone(), digest_bytes(data));
    }

    let db_sha256_hex = entry_digests
        .get("db.aifina")
        .map(|d| d.sha256_hex.clone())
        .ok_or_else(|| BackupError::ManifestInvalid("missing db.aifina".into()))?;
    let keystore_sha256_hex = entry_digests
        .get("db.aifina.keystore")
        .map(|d| d.sha256_hex.clone())
        .ok_or_else(|| BackupError::ManifestInvalid("missing db.aifina.keystore".into()))?;
    let cas_manifest_sha256_hex = entry_digests
        .get("cas-manifest.jcs.json")
        .map(|d| d.sha256_hex.clone())
        .ok_or_else(|| BackupError::ManifestInvalid("missing cas-manifest.jcs.json".into()))?;

    let manifest = BackupManifest {
        format_version: BACKUP_FORMAT_VERSION.to_owned(),
        created_at_utc_ms: jiff::Timestamp::now().as_millisecond(),
        db_sha256_hex,
        keystore_sha256_hex,
        cas_manifest_sha256_hex,
        entries: entry_digests,
    };
    let manifest_bytes = canonicalize_jcs_bytes(&manifest)
        .map_err(|e| BackupError::ManifestInvalid(e.to_string()))?;

    if let Some(parent) = output_archive_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| BackupError::Io(e.to_string()))?;
    }
    let tmp_archive = output_archive_path.with_extension("backup.tmp");
    {
        let file = File::create(&tmp_archive).map_err(|e| BackupError::Io(e.to_string()))?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zip.start_file("backup-manifest.jcs.json", opts)
            .map_err(|e| BackupError::Io(e.to_string()))?;
        zip.write_all(&manifest_bytes)
            .map_err(|e| BackupError::Io(e.to_string()))?;

        for (name, data) in &payload_files {
            zip.start_file(name, opts)
                .map_err(|e| BackupError::Io(e.to_string()))?;
            zip.write_all(data)
                .map_err(|e| BackupError::Io(e.to_string()))?;
        }
        let finished = zip.finish().map_err(|e| BackupError::Io(e.to_string()))?;
        finished
            .sync_all()
            .map_err(|e| BackupError::Io(e.to_string()))?;
    }
    fs::rename(&tmp_archive, output_archive_path).map_err(|e| BackupError::Io(e.to_string()))?;
    Ok(manifest)
}

/// Restores and cryptographically verifies a `.aifina-backup` archive into `target_dir`.
///
/// Fails closed with [`BackupError::WormDestructionReplayRequired`] if the backup contains a
/// 152-FZ PII Vault (`pii_vault_subject`); callers restoring a PII-Vault database MUST use
/// [`restore_and_verify_backup_with_worm_replay`] so all post-cutoff WORM destruction acts are
/// verified and reapplied strictly BEFORE atomic directory publication (`Blocker 6`).
pub fn restore_and_verify_backup(
    archive_path: &Path,
    target_dir: &Path,
    backup_dek: &Zeroizing<[u8; 32]>,
) -> Result<RestoredBackupInfo, BackupError> {
    restore_and_verify_backup_with_worm_replay(archive_path, target_dir, backup_dek, None)
}

/// Restores and cryptographically verifies a `.aifina-backup` archive into `target_dir`,
/// enforcing fail-closed pre-publication WORM destruction act replay on the isolated staged DB
/// strictly BEFORE `publish_staged_dir_atomic` touches `target_dir` (`Blocker 6`).
pub fn restore_and_verify_backup_with_worm_replay(
    archive_path: &Path,
    target_dir: &Path,
    backup_dek: &Zeroizing<[u8; 32]>,
    worm_replay: Option<&BackupWormReplayContext<'_>>,
) -> Result<RestoredBackupInfo, BackupError> {
    let file = File::open(archive_path).map_err(|e| BackupError::Io(e.to_string()))?;
    let mut zip = ZipArchive::new(file).map_err(|e| BackupError::ManifestInvalid(e.to_string()))?;

    // PASS 1: Audit ALL entries for Zip-Slip, symlinks, duplicates, and forbidden `retention-keyring`
    // strictly BEFORE extracting anything to disk.
    let mut entry_map: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| BackupError::ManifestInvalid(e.to_string()))?;
        let raw_name = entry
            .name()
            .map_err(|e| BackupError::ZipSlipDetected(e.to_string()))?
            .into_owned();
        if entry.is_symlink() || entry.enclosed_name().is_none() {
            return Err(BackupError::ZipSlipDetected(raw_name));
        }
        validate_archive_entry_path(Path::new(&raw_name))?;
        if is_forbidden_retention_keyring_name(&raw_name) {
            return Err(BackupError::ForbiddenRetentionKeyring(raw_name));
        }
        if entry.is_dir() {
            continue;
        }
        if entry_map.contains_key(&raw_name) {
            return Err(BackupError::ManifestInvalid(format!(
                "duplicate archive entry '{raw_name}'"
            )));
        }
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .map_err(|e| BackupError::Io(e.to_string()))?;
        entry_map.insert(raw_name, buf);
    }

    // PASS 2: Parse and verify `backup-manifest.jcs.json` & `cas-manifest.jcs.json` with strict
    // manifest closure (rejecting any smuggled/unlisted entry in the archive).
    let manifest_bytes = entry_map
        .get("backup-manifest.jcs.json")
        .ok_or_else(|| BackupError::ManifestInvalid("missing backup-manifest.jcs.json".into()))?;
    let manifest: BackupManifest = serde_json::from_slice(manifest_bytes)
        .map_err(|e| BackupError::ManifestInvalid(e.to_string()))?;
    if manifest.format_version != BACKUP_FORMAT_VERSION {
        return Err(BackupError::ManifestInvalid(format!(
            "unsupported backup format '{}'",
            manifest.format_version
        )));
    }

    // Reject any archive entry absent from `manifest.entries` (other than `backup-manifest.jcs.json`).
    for archive_entry_name in entry_map.keys() {
        if archive_entry_name != "backup-manifest.jcs.json"
            && !manifest.entries.contains_key(archive_entry_name)
        {
            return Err(BackupError::ManifestInvalid(format!(
                "unlisted archive entry '{archive_entry_name}' absent from backup-manifest.jcs.json"
            )));
        }
    }

    for required_entry in [
        "db.aifina",
        "db.aifina.keystore",
        "cas-manifest.jcs.json",
        "tuf-state.jcs.json",
        "external-receipts-ledger.jcs.json",
    ] {
        if !manifest.entries.contains_key(required_entry) {
            return Err(BackupError::ManifestInvalid(format!(
                "manifest missing required entry '{required_entry}'"
            )));
        }
    }

    let cas_manifest_bytes = entry_map
        .get("cas-manifest.jcs.json")
        .ok_or_else(|| BackupError::ManifestInvalid("missing cas-manifest.jcs.json".into()))?;
    let cas_manifest: CasManifest = serde_json::from_slice(cas_manifest_bytes)
        .map_err(|e| BackupError::ManifestInvalid(e.to_string()))?;

    // Verify all CAS blobs first so missing/corrupt CAS blobs emit the exact diagnostic code.
    for (cas_rel_path, expected) in &cas_manifest.blobs {
        let Some(blob_data) = entry_map.get(cas_rel_path) else {
            return Err(BackupError::CasBlobMissingOrCorrupt(format!(
                "missing CAS blob '{cas_rel_path}'"
            )));
        };
        let actual = digest_bytes(blob_data);
        if actual != *expected {
            return Err(BackupError::CasBlobMissingOrCorrupt(format!(
                "digest mismatch on '{cas_rel_path}'"
            )));
        }
    }

    // Verify every entry recorded in `backup-manifest.jcs.json` and cross-check top-level hashes.
    for (rel_path, expected) in &manifest.entries {
        validate_archive_entry_path(Path::new(rel_path))?;
        let Some(data) = entry_map.get(rel_path) else {
            if rel_path.starts_with("cas/sha256/") {
                return Err(BackupError::CasBlobMissingOrCorrupt(format!(
                    "missing CAS blob '{rel_path}'"
                )));
            }
            return Err(BackupError::ManifestInvalid(format!(
                "missing manifest entry '{rel_path}'"
            )));
        };
        let actual = digest_bytes(data);
        if actual != *expected {
            if rel_path.starts_with("cas/sha256/") {
                return Err(BackupError::CasBlobMissingOrCorrupt(format!(
                    "digest mismatch on '{rel_path}'"
                )));
            }
            return Err(BackupError::ManifestInvalid(format!(
                "digest mismatch on '{rel_path}'"
            )));
        }
        if rel_path == "db.aifina" && actual.sha256_hex != manifest.db_sha256_hex {
            return Err(BackupError::ManifestInvalid(
                "dbSha256Hex mismatch with db.aifina".into(),
            ));
        }
        if rel_path == "db.aifina.keystore" && actual.sha256_hex != manifest.keystore_sha256_hex {
            return Err(BackupError::ManifestInvalid(
                "keystoreSha256Hex mismatch with db.aifina.keystore".into(),
            ));
        }
        if rel_path == "cas-manifest.jcs.json"
            && actual.sha256_hex != manifest.cas_manifest_sha256_hex
        {
            return Err(BackupError::ManifestInvalid(
                "casManifestSha256Hex mismatch with cas-manifest.jcs.json".into(),
            ));
        }
    }

    // PASS 3: Stage ALL verified manifest entries into an isolated sibling directory on the same
    // filesystem and verify `db.aifina` decryption + `PRAGMA quick_check` strictly BEFORE touching
    // `target_dir` (M5: zero partial replacement on any I/O or verification error).
    if target_dir.file_name().is_none() {
        return Err(BackupError::Io(format!(
            "restore target_dir '{}' must have a valid directory name for atomic publication",
            target_dir.display()
        )));
    }
    let staging_parent = target_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(staging_parent).map_err(|e| BackupError::Io(e.to_string()))?;
    let staging_dir = staging_parent.join(format!(
        ".aifina_restore_staging_{}_{}",
        std::process::id(),
        RESTORE_STAGING_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&staging_dir).map_err(|e| BackupError::Io(e.to_string()))?;
    let mut staging_guard = StagingDirGuard::new(staging_dir.clone());

    let mut verified_files: Vec<(&str, &[u8])> = Vec::with_capacity(manifest.entries.len() + 1);
    verified_files.push(("backup-manifest.jcs.json", manifest_bytes.as_slice()));
    for rel_path in manifest.entries.keys() {
        let data = entry_map.get(rel_path).ok_or_else(|| {
            BackupError::ManifestInvalid(format!("missing verified entry '{rel_path}'"))
        })?;
        verified_files.push((rel_path.as_str(), data.as_slice()));
    }

    for (rel_path, data) in &verified_files {
        let staged_dest = staging_dir.join(rel_path);
        write_file_atomic(&staged_dest, data)?;
    }

    let staged_db_path = staging_dir.join("db.aifina");
    // Fail-closed key & integrity check in isolated staging dir BEFORE touching `target_dir`.
    verify_encrypted_db_file(&staged_db_path, backup_dek)?;

    // PASS 3b (Blocker 6): Check whether staged `db.aifina` contains a 152-FZ PII Vault.
    // If so, REQUIRE verified surviving WORM destruction history and replay ALL post-cutoff
    // destruction acts onto the STAGED DB strictly BEFORE publishing `target_dir`!
    let worm_replay_report = {
        let (mut staged_conn, _staged_guard) = open_hardened_connection(
            &staged_db_path,
            backup_dek,
            false,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| BackupError::QuickCheckFailed(e.to_string()))?;

        let has_pii_vault: i64 = staged_conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'pii_vault_subject'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| BackupError::QuickCheckFailed(e.to_string()))?;

        let report_opt = if has_pii_vault > 0 {
            let ctx = worm_replay.ok_or_else(|| {
                BackupError::WormDestructionReplayRequired(
                    "restored backup contains 152-FZ pii_vault_subject; refusing to publish without verified surviving WORM destruction history replay"
                        .to_owned(),
                )
            })?;
            let rep = reapply_worm_history_on_sqlite_conn(
                &mut staged_conn,
                ctx.keyring,
                ctx.required_cutoff_utc_ms,
                ctx.worm_history,
                ctx.verifying_key,
            )
            .map_err(|e| BackupError::WormHistoryUnverifiable(e.to_string()))?;
            staged_conn
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(|e| BackupError::Io(e.to_string()))?;
            Some(rep)
        } else {
            None
        };
        drop(staged_conn);
        report_opt
    };

    if worm_replay_report.is_some() {
        // Re-verify encrypted DB integrity after WORM destruction replay mutations.
        verify_encrypted_db_file(&staged_db_path, backup_dek)?;
    }

    // Ensure the staged directory contains ZERO stale `-wal` or `-shm` sidecars before publication.
    let mut staged_wal = staged_db_path.as_os_str().to_os_string();
    staged_wal.push("-wal");
    let _ = fs::remove_file(PathBuf::from(staged_wal));
    let mut staged_shm = staged_db_path.as_os_str().to_os_string();
    staged_shm.push("-shm");
    let _ = fs::remove_file(PathBuf::from(staged_shm));
    sync_dir_best_effort(&staging_dir);

    // PASS 4: All cryptographic, manifest, staging, WORM replay, and SQLite quick_check barriers
    // passed -> atomically publish the complete staged directory onto `target_dir` in one swap.
    publish_staged_dir_atomic(&mut staging_guard, staging_parent, target_dir)?;

    let restored_db_path = target_dir.join("db.aifina");
    let restored_keystore_path = target_dir.join("db.aifina.keystore");

    Ok(RestoredBackupInfo {
        manifest,
        restored_db_path,
        restored_keystore_path,
        restored_cas_blob_count: cas_manifest.blobs.len(),
        worm_replay_report,
    })
}
