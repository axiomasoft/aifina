use aifina_org::pii_vault::{
    AadContextParts, BlindIndexFieldKind, PiiEnvelopeCrypto, canonicalize_email,
    canonicalize_inn_fl_12, canonicalize_passport_rf, canonicalize_phone_e164,
    canonicalize_snils_11, compute_blind_index_hmac, compute_release_retain_until,
    extend_retention_deadline,
};
use aifina_ports::{ExternalRetentionKeyringPort, SubjectKeySlotRef};
use aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring;

#[test]
fn envelope_crypto_aad_kek_rotation_slot_revocation_and_blind_indexes() -> Result<(), String> {
    // 1. Two independent 32-byte DEKs + fresh nonzero 24-byte nonces + AAD binding.
    let deks = PiiEnvelopeCrypto::generate_subject_deks().map_err(|e| e.to_string())?;
    assert_ne!(
        deks.core_zeroizing().as_slice(),
        deks.opt_zeroizing().as_slice()
    );

    let aad = AadContextParts {
        org_id: "org_01J00000000000000000000001",
        subject_id: "pii_01J00000000000000000000001",
        key_id: "pii_01J00000000000000000000002",
        schema_version: 1,
    };
    let (n1, aad_str, ct1) =
        PiiEnvelopeCrypto::encrypt_payload(&deks.core_zeroizing(), &aad, b"secret-core")
            .map_err(|e| e.to_string())?;
    let (n2, _, _) =
        PiiEnvelopeCrypto::encrypt_payload(&deks.core_zeroizing(), &aad, b"secret-core")
            .map_err(|e| e.to_string())?;
    assert_eq!(
        aad_str,
        "org_01J00000000000000000000001:pii_01J00000000000000000000001:pii_01J00000000000000000000002:1"
    );
    assert_ne!(n1, [0u8; 24]);
    assert_ne!(n1, n2, "every encryption MUST use a fresh 24-byte nonce");

    // Mutating ANY of the 4 AAD components MUST fail Poly1305 authentication!
    for tampered in [
        AadContextParts {
            org_id: "org_01J00000000000000000000099",
            ..aad.clone()
        },
        AadContextParts {
            subject_id: "pii_01J00000000000000000000099",
            ..aad.clone()
        },
        AadContextParts {
            key_id: "pii_01J00000000000000000000099",
            ..aad.clone()
        },
        AadContextParts {
            schema_version: 2,
            ..aad.clone()
        },
    ] {
        assert!(
            PiiEnvelopeCrypto::decrypt_payload(&deks.core_zeroizing(), &tampered, &n1, &ct1)
                .is_err()
        );
    }
    assert!(
        PiiEnvelopeCrypto::decrypt_payload(&deks.core_zeroizing(), &aad, &[0u8; 24], &ct1).is_err()
    );

    // 2. External file keyring outside DB dir: O(1) KEK rotation + individual subject slot revocation
    //    inside the SAME quarterly bucket while Subject 2 still decrypts!
    let base = std::env::temp_dir().join(format!("aifina-p25-kr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let db_dir = base.join("db");
    std::fs::create_dir_all(&db_dir).map_err(|e| e.to_string())?;
    let kr_path = base.join("external_custody/retention.keyring.jcs");
    let keyring = FileExternalRetentionKeyring::open_outside_db_dir(kr_path, &db_dir)
        .map_err(|e| e.to_string())?;

    let s1_v1 = SubjectKeySlotRef::new(
        "org_1",
        "KEK_org_ret_2026Q4",
        "pii_sub1",
        "CORE_STATUTORY_DEK",
    );
    let s1_v2 = SubjectKeySlotRef::new(
        "org_1",
        "KEK_org_ret_2027Q1",
        "pii_sub1",
        "CORE_STATUTORY_DEK",
    );
    let s2_same_bucket = SubjectKeySlotRef::new(
        "org_1",
        "KEK_org_ret_2026Q4",
        "pii_sub2",
        "CORE_STATUTORY_DEK",
    );

    let s1_old_wrapped =
        PiiEnvelopeCrypto::wrap_dek_external(&keyring, &s1_v1, &deks.core_zeroizing())
            .map_err(|e| e.to_string())?;
    let s2_wrapped =
        PiiEnvelopeCrypto::wrap_dek_external(&keyring, &s2_same_bucket, &deks.opt_zeroizing())
            .map_err(|e| e.to_string())?;

    // O(1) KEK rotation rewraps DEK while preserving payload ciphertext & nonce bytes identically!
    let s1_rewrapped =
        PiiEnvelopeCrypto::rewrap_dek_for_kek_rotation(&keyring, &s1_v1, &s1_v2, &s1_old_wrapped)
            .map_err(|e| e.to_string())?;
    let unwrapped_v2 = PiiEnvelopeCrypto::unwrap_dek_external(&keyring, &s1_v2, &s1_rewrapped)
        .map_err(|e| e.to_string())?;
    let pt_after_rot = PiiEnvelopeCrypto::decrypt_payload(&unwrapped_v2, &aad, &n1, &ct1)
        .map_err(|e| e.to_string())?;
    assert_eq!(pt_after_rot.as_slice(), b"secret-core");

    // Blocker 5: Production shredding ONLY knows the current rotated bucket (`s1_v2` = 2027Q1)
    // and revokes `&s1_v2`. Both `s1_v2` AND the pre-rotation backup `s1_old_wrapped` (`s1_v1` =
    // 2026Q4) MUST become permanently unrecoverable, while Subject 2 in `KEK_org_ret_2026Q4`
    // STILL decrypts!
    keyring
        .revoke_subject_slot(&s1_v2)
        .map_err(|e| e.to_string())?;
    assert!(
        PiiEnvelopeCrypto::unwrap_dek_external(&keyring, &s1_v2, &s1_rewrapped).is_err(),
        "current rotated slot must fail unwrap after revocation"
    );
    assert!(
        PiiEnvelopeCrypto::unwrap_dek_external(&keyring, &s1_v1, &s1_old_wrapped).is_err(),
        "pre-rotation backup wrapped DEK MUST fail unwrap after revoking current slot (Blocker 5)"
    );
    assert!(
        keyring
            .is_subject_slot_revoked(&s1_v1)
            .map_err(|e| e.to_string())?,
        "pre-rotation slot must report revoked"
    );
    let s2_unwrapped =
        PiiEnvelopeCrypto::unwrap_dek_external(&keyring, &s2_same_bucket, &s2_wrapped)
            .map_err(|e| e.to_string())?;
    assert_eq!(s2_unwrapped.as_slice(), deks.opt_zeroizing().as_slice());

    // Also verify identical Blocker 5 pre-rotation backup revocation on InMemoryExternalRetentionKeyring!
    let mem_kr = aifina_org::pii_vault::InMemoryExternalRetentionKeyring::new();
    let mem_old = PiiEnvelopeCrypto::wrap_dek_external(&mem_kr, &s1_v1, &deks.core_zeroizing())
        .map_err(|e| e.to_string())?;
    let mem_s2 =
        PiiEnvelopeCrypto::wrap_dek_external(&mem_kr, &s2_same_bucket, &deks.opt_zeroizing())
            .map_err(|e| e.to_string())?;
    let mem_new = PiiEnvelopeCrypto::rewrap_dek_for_kek_rotation(&mem_kr, &s1_v1, &s1_v2, &mem_old)
        .map_err(|e| e.to_string())?;
    mem_kr
        .revoke_subject_slot(&s1_v2)
        .map_err(|e| e.to_string())?;
    assert!(PiiEnvelopeCrypto::unwrap_dek_external(&mem_kr, &s1_v2, &mem_new).is_err());
    assert!(PiiEnvelopeCrypto::unwrap_dek_external(&mem_kr, &s1_v1, &mem_old).is_err());
    assert_eq!(
        PiiEnvelopeCrypto::unwrap_dek_external(&mem_kr, &s2_same_bucket, &mem_s2)
            .map_err(|e| e.to_string())?
            .as_slice(),
        deks.opt_zeroizing().as_slice()
    );

    // 3. Blind indexes across all 5 canonical forms, checksum failures, equivalence, and cross-tenant separation.
    assert_eq!(
        canonicalize_snils_11("112-233-445 95").map_err(|e| e.to_string())?,
        "11223344595"
    );
    assert!(
        canonicalize_snils_11("112-233-445 96").is_err(),
        "bad SNILS checksum must fail"
    );
    assert_eq!(
        canonicalize_inn_fl_12("500100732259").map_err(|e| e.to_string())?,
        "500100732259"
    );
    assert!(
        canonicalize_inn_fl_12("500100732250").is_err(),
        "bad INN-12 checksum must fail"
    );
    assert_eq!(
        canonicalize_phone_e164("8 (999) 123-45-67").map_err(|e| e.to_string())?,
        "+79991234567"
    );
    assert_eq!(
        canonicalize_phone_e164("+7 999 123-45-67").map_err(|e| e.to_string())?,
        "+79991234567"
    );
    assert!(canonicalize_phone_e164("+1 555 123 4567").is_err());
    assert_eq!(
        canonicalize_email("  Alice.Test@Example.RU ").map_err(|e| e.to_string())?,
        "alice.test@example.ru"
    );
    assert!(canonicalize_email("not-an-email").is_err());
    assert_eq!(
        canonicalize_passport_rf("45 12 345678").map_err(|e| e.to_string())?,
        "4512:345678"
    );
    assert_eq!(
        canonicalize_passport_rf("4512-345678").map_err(|e| e.to_string())?,
        "4512:345678"
    );
    assert!(canonicalize_passport_rf("12345").is_err());

    let org_kek = [0x77u8; 32];
    let salt = b"0123456789abcdef";
    let bik_org_a_v1 =
        PiiEnvelopeCrypto::derive_bik_org("org_A", &org_kek, 1, salt).map_err(|e| e.to_string())?;
    let bik_org_b_v1 =
        PiiEnvelopeCrypto::derive_bik_org("org_B", &org_kek, 1, salt).map_err(|e| e.to_string())?;
    let bik_org_a_v2 =
        PiiEnvelopeCrypto::derive_bik_org("org_A", &org_kek, 2, salt).map_err(|e| e.to_string())?;

    let h_eq1 = compute_blind_index_hmac(
        &bik_org_a_v1,
        BlindIndexFieldKind::PhoneE164,
        "8 (999) 123-45-67",
    )
    .map_err(|e| e.to_string())?;
    let h_eq2 = compute_blind_index_hmac(
        &bik_org_a_v1,
        BlindIndexFieldKind::PhoneE164,
        "+79991234567",
    )
    .map_err(|e| e.to_string())?;
    let h_org_b = compute_blind_index_hmac(
        &bik_org_b_v1,
        BlindIndexFieldKind::PhoneE164,
        "+79991234567",
    )
    .map_err(|e| e.to_string())?;
    let h_v2 = compute_blind_index_hmac(
        &bik_org_a_v2,
        BlindIndexFieldKind::PhoneE164,
        "+79991234567",
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(h_eq1, h_eq2, "equivalent canonical forms MUST match");
    assert_ne!(
        h_eq1, h_org_b,
        "cross-tenant BIKs MUST produce distinct HMACs"
    );
    assert_ne!(
        h_eq1, h_v2,
        "distinct BIK versions MUST produce distinct HMACs"
    );

    // 4. Retention math: event release Jan 1 of (release_year + 1 + years) & monotonic extension.
    assert_eq!(
        compute_release_retain_until(2026, 5).map_err(|e| e.to_string())?,
        "2032-01-01"
    );
    assert_eq!(
        extend_retention_deadline(Some("2035-01-01"), "2032-01-01").map_err(|e| e.to_string())?,
        "2035-01-01"
    );
    assert_eq!(
        extend_retention_deadline(Some("2028-01-01"), "2032-01-01").map_err(|e| e.to_string())?,
        "2032-01-01"
    );
    let _ = std::fs::remove_dir_all(&base);
    Ok(())
}
