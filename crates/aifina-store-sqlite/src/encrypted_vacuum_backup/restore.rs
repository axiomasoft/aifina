use super::*;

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

        let cas = crate::local_vault_cas_adapter::LocalVaultCasAdapter::new(
            &staging_dir,
            backup_dek.clone(),
        )
        .map_err(|e| BackupError::Io(e.to_string()))?;
        archive::verify(&staged_conn, &cas, &entry_map, &cas_manifest)?;
        if cas_manifest
            .blobs
            .keys()
            .any(|k| k.starts_with("cas/sha256/org_"))
        {
            write_file_atomic(
                &staging_dir.join(crate::adapters::archive::RESTORE_MARKER),
                b"",
            )?;
        }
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
