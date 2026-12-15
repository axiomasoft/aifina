use super::*;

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
    // This test calls the SDK adapter directly, before product-level error mapping.
    assert_eq!(del_err.code, "axioma.archive.legal_hold_locked");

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
