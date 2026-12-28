use super::*;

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
