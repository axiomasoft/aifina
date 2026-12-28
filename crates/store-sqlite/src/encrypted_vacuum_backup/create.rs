use super::*;

/// Rejects multi-organization SQLite databases before packaging a single-organization backup.
///
/// Checks whichever tenant-scoped tables are installed in `sqlite_schema` and fails closed if
/// any row belongs to an organization other than `expected_org_id`.
pub fn ensure_single_org_db_scope(
    live_conn: &Connection,
    expected_org_id: &str,
) -> Result<(), BackupError> {
    if expected_org_id.trim().is_empty() {
        return Err(BackupError::ManifestInvalid(
            "expected_org_id must not be empty".to_owned(),
        ));
    }
    for table in [
        "doc_header",
        "doc_archive_manifest",
        "doc_archive_artifact",
        "custody_blob",
        "sys_outbox",
        "cmd_receipt",
    ] {
        let installed: bool = live_conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
                [table],
                |r| r.get(0),
            )
            .map_err(|e| BackupError::Io(e.to_string()))?;
        if !installed {
            continue;
        }
        let foreign_count: i64 = live_conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE org_id <> ?1"),
                [expected_org_id],
                |r| r.get(0),
            )
            .map_err(|e| BackupError::Io(e.to_string()))?;
        if foreign_count > 0 {
            return Err(BackupError::ManifestInvalid(format!(
                "multi-org database rejected for single-org export: table '{table}' contains {foreign_count} foreign org row(s)"
            )));
        }
    }
    Ok(())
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
            // Only sealed blobs belong in the archive; the per-blob `<sha>.lock` files that
            // `LocalVaultCasAdapter` leaves beside them are runtime state, not content.
            .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "enc"))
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

    {
        let (snapshot, _guard) = open_hardened_connection(
            &staging_db,
            backup_dek,
            true,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
        )
        .map_err(|e| BackupError::QuickCheckFailed(e.to_string()))?;
        let cas = crate::local_vault_cas_adapter::LocalVaultCasAdapter::new(
            staging_dir,
            backup_dek.clone(),
        )
        .map_err(|e| BackupError::Io(e.to_string()))?;
        archive::collect(&snapshot, &cas, &mut payload_files, &mut cas_blobs_manifest)?;
    }
    fs::remove_file(&staging_db).map_err(|e| BackupError::Io(e.to_string()))?;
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
