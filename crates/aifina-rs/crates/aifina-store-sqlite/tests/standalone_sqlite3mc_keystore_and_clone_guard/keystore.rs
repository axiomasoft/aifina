use super::*;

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
