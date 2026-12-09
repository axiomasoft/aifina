use super::*;

/// Opens `bundle.bundle_path` EXACTLY ONCE, verifies its exact byte size and SHA-256 digest
/// against the TUF-verified metadata in `bundle` (`B3`: eliminates staging TOCTOU), audits all
/// archive entries for Zip-Slip on that verified byte buffer, and extracts into `dest_slot_dir`,
/// returning a map of normalized relative file paths to their SHA-256 digests.
pub(super) fn extract_verified_aup_to_slot(
    bundle: &VerifiedAupBundle,
    dest_slot_dir: &Path,
) -> Result<BTreeMap<PathBuf, [u8; 32]>, LauncherError> {
    if bundle.sha256_hex.len() != 64 || !bundle.sha256_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(TufVerifyError::DigestMismatch {
            expected: bundle.sha256_hex.clone(),
            actual: "<invalid-expected-sha256>".to_owned(),
        }
        .into());
    }

    // Single-open read bounded strictly to `bundle.size_bytes + 1` to detect size inflation/swap.
    let file = File::open(&bundle.bundle_path).map_err(|e| LauncherError::Io(e.to_string()))?;
    let mut archive_bytes = Vec::new();
    file.take(bundle.size_bytes.saturating_add(1))
        .read_to_end(&mut archive_bytes)
        .map_err(|e| LauncherError::Io(e.to_string()))?;

    let actual_len = archive_bytes.len() as u64;
    if actual_len != bundle.size_bytes {
        return Err(TufVerifyError::SizeMismatch {
            expected: bundle.size_bytes,
            actual: actual_len,
        }
        .into());
    }

    let actual_sha256 = hex::encode(Sha256::digest(&archive_bytes));
    if !actual_sha256.eq_ignore_ascii_case(&bundle.sha256_hex) {
        return Err(TufVerifyError::DigestMismatch {
            expected: bundle.sha256_hex.clone(),
            actual: actual_sha256,
        }
        .into());
    }

    // Audit & extract strictly from the digest-verified in-memory slice (zero path reopen!).
    audit_archive_reader_no_zip_slip(Cursor::new(&archive_bytes))?;

    if dest_slot_dir.exists() {
        fs::remove_dir_all(dest_slot_dir).map_err(|e| LauncherError::Io(e.to_string()))?;
    }
    fs::create_dir_all(dest_slot_dir).map_err(|e| LauncherError::Io(e.to_string()))?;

    let mut extracted_files = BTreeMap::new();
    let mut zip = ZipArchive::new(Cursor::new(&archive_bytes))
        .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| TufVerifyError::MetadataInvalid(e.to_string()))?;
        let Some(rel) = entry.enclosed_name() else {
            let name = entry
                .name()
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| "<invalid-utf8>".to_owned());
            return Err(TufVerifyError::ZipSlipDetected(name).into());
        };
        let out_path = dest_slot_dir.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| LauncherError::Io(e.to_string()))?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| LauncherError::Io(e.to_string()))?;
        }
        // The audit already bounded the declared sizes; a lying header must not inflate past them.
        let declared = entry.size();
        let mut buf = Vec::new();
        (&mut entry)
            .take(declared.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        if buf.len() as u64 > declared {
            return Err(TufVerifyError::ArchiveLimitExceeded(format!(
                "entry `{}` inflated beyond its declared {declared} bytes",
                rel.display()
            ))
            .into());
        }
        let entry_digest: [u8; 32] = Sha256::digest(&buf).into();
        let mut out = File::create(&out_path).map_err(|e| LauncherError::Io(e.to_string()))?;
        out.write_all(&buf)
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let perm = mode & 0o777;
            if perm != 0 {
                let _ = out.set_permissions(fs::Permissions::from_mode(perm));
            }
        }
        out.sync_all()
            .map_err(|e| LauncherError::Io(e.to_string()))?;
        extracted_files.insert(rel, entry_digest);
    }
    Ok(extracted_files)
}

/// Ensures `db_path` is 100% self-contained (zero uncheckpointed `-wal` frames) before taking
/// the single-file pre-migration snapshot (`B4`):
/// - Plaintext SQLite DB: runs `PRAGMA wal_checkpoint(TRUNCATE);` directly under `lock_guard`.
/// - Encrypted `sqlite3mc` DB with `checkpoint_dek`: runs `PRAGMA wal_checkpoint(TRUNCATE);` via
///   `checkpoint_wal_truncate_with_lock` without ever releasing `lock_guard`.
/// - Encrypted DB with non-empty `-wal` and no DEK: fails closed with `LauncherError::CoreBusy`
///   so a split `(db, wal)` snapshot can never be created or partially restored on crash.
pub(super) fn ensure_self_contained_db_before_snapshot(
    db_path: &Path,
    lock_guard: &StorageSafetyGuard,
    checkpoint_dek: Option<&Zeroizing<[u8; 32]>>,
) -> Result<(), LauncherError> {
    let db_wal = wal_sidecar_path(db_path);
    let db_shm = shm_sidecar_path(db_path);

    let mut header = [0u8; 16];
    let is_plaintext_sqlite = File::open(db_path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok()
        && &header == b"SQLite format 3\0";

    if is_plaintext_sqlite {
        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|e| LauncherError::Io(format!("SQLite WAL checkpoint open failed: {e}")))?;
        let (busy, log, checkpointed): (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|e| {
                LauncherError::Io(format!("PRAGMA wal_checkpoint(TRUNCATE) failed: {e}"))
            })?;
        drop(conn);
        if busy != 0 || log != checkpointed {
            return Err(LauncherError::CoreBusy(format!(
                "WAL checkpoint incomplete before snapshot: busy={busy}, log={log}, checkpointed={checkpointed}"
            )));
        }
    } else if let Some(dek) = checkpoint_dek {
        match checkpoint_wal_truncate_with_lock(db_path, dek, lock_guard) {
            Ok(_) => {}
            Err(SqliteOpenError::WalCheckpointIncomplete {
                busy,
                log,
                checkpointed,
            }) => {
                return Err(LauncherError::CoreBusy(format!(
                    "encrypted WAL checkpoint incomplete before snapshot: busy={busy}, log={log}, checkpointed={checkpointed}"
                )));
            }
            Err(e) => {
                return Err(LauncherError::Io(format!(
                    "encrypted WAL checkpoint failed before snapshot: {e}"
                )));
            }
        }
    }

    if db_wal.exists() {
        let wal_len = fs::metadata(&db_wal)
            .map_err(|e| LauncherError::Io(e.to_string()))?
            .len();
        if wal_len > 0 {
            return Err(LauncherError::CoreBusy(format!(
                "uncheckpointed -wal sidecar ({wal_len} bytes) present; flush WAL via shutdown_graceful / PRAGMA wal_checkpoint(TRUNCATE) before applying update"
            )));
        }
        let _ = fs::remove_file(&db_wal);
    }
    if db_shm.exists() {
        let _ = fs::remove_file(&db_shm);
    }
    #[cfg(unix)]
    if let Some(parent) = db_path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}
