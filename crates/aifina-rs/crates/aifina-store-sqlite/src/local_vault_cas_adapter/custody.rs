use super::*;

impl aifina_ports::custody::ArchiveCustodyPort for LocalVaultCasAdapter {}

impl FileCustodyPort for LocalVaultCasAdapter {
    fn put_immutable_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        bytes: &'a [u8],
        content_type: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = hex::encode(Sha256::digest(bytes));
            let blake3_hex = blake3::hash(bytes).to_hex().to_string();
            let blob_ref = CustodyBlobRef(format!("{VAULT_URI_PREFIX}{sha256_hex}"));
            let blob_path = self.encrypted_blob_path(org_id, &sha256_hex);
            let size_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);

            let _guard = self.lock_blob(org_id, &sha256_hex)?;
            if blob_path.exists() || self.metadata_path(org_id, &sha256_hex).exists() {
                self.load_metadata(org_id, &sha256_hex)?;
                // Verify existing blob integrity before deduplicating.
                let _ = self.decrypt_blob(org_id, &sha256_hex)?;
                return Ok(CustodyPutReceipt {
                    blob_ref,
                    sha256_hex,
                    size_bytes,
                    deduplicated: true,
                });
            }

            let disk_blob = self.encrypt_content(org_id, &sha256_hex, bytes)?;
            Self::atomic_write(&blob_path, &disk_blob)?;

            let meta = CasBlobMetadata {
                org_id: org_id.as_str().to_owned(),
                sha256_hex: sha256_hex.clone(),
                blake3_hex,
                size_bytes,
                content_type: content_type.to_owned(),
                retention_until_epoch_seconds: None,
                legal_hold: false,
            };
            self.save_metadata(org_id, &meta)?;

            Ok(CustodyPutReceipt {
                blob_ref,
                sha256_hex,
                size_bytes,
                deduplicated: false,
            })
        })
    }

    fn get_blob_stream<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        range_start: Option<u64>,
        range_end_inclusive: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = parse_vault_sha256_uri(blob_ref)?;
            let plaintext = self.decrypt_blob(org_id, sha256_hex)?;
            if range_start.is_none() && range_end_inclusive.is_none() {
                return Ok(plaintext);
            }
            let len = plaintext.len();
            if len == 0 {
                return Ok(Vec::new());
            }
            let start = usize::try_from(range_start.unwrap_or(0)).unwrap_or(len);
            let end_incl =
                usize::try_from(range_end_inclusive.unwrap_or(u64::try_from(len - 1).unwrap_or(0)))
                    .unwrap_or(len - 1)
                    .min(len - 1);
            if start > end_incl || start >= len {
                return Err(ProblemDetails::from_code(
                    "aifina.core.invalid_payload",
                    "invalid byte range requested",
                )
                .with_status(416));
            }
            Ok(plaintext[start..=end_incl].to_vec())
        })
    }

    fn apply_retention_hold<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = parse_vault_sha256_uri(blob_ref)?;
            let _guard = self.lock_blob(org_id, sha256_hex)?;
            let mut meta = self.load_metadata(org_id, sha256_hex)?;
            match mode {
                CustodyHoldMode::WormRetention => {
                    let prev = meta.retention_until_epoch_seconds.unwrap_or(0);
                    meta.retention_until_epoch_seconds = Some(prev.max(retain_until_epoch_seconds));
                }
                CustodyHoldMode::LegalHold => {
                    meta.legal_hold = true;
                    let prev = meta.retention_until_epoch_seconds.unwrap_or(0);
                    meta.retention_until_epoch_seconds = Some(prev.max(retain_until_epoch_seconds));
                }
            }
            self.save_metadata(org_id, &meta)?;
            Ok(CustodyHoldReceipt {
                blob_ref: blob_ref.clone(),
                mode: if meta.legal_hold {
                    CustodyHoldMode::LegalHold
                } else {
                    mode
                },
                retain_until_epoch_seconds: meta
                    .retention_until_epoch_seconds
                    .unwrap_or(retain_until_epoch_seconds),
                locked_http_423: true,
            })
        })
    }

    fn verify_custody_integrity<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = parse_vault_sha256_uri(blob_ref)?;
            match self.decrypt_blob(org_id, sha256_hex) {
                Ok(plaintext) => {
                    let actual_sha256 = hex::encode(Sha256::digest(&plaintext));
                    let intact = actual_sha256 == sha256_hex;
                    Ok(CustodyIntegrityVerdict {
                        blob_ref: blob_ref.clone(),
                        intact,
                        expected_sha256_hex: sha256_hex.to_owned(),
                        actual_sha256_hex: actual_sha256,
                    })
                }
                Err(_) => Ok(CustodyIntegrityVerdict {
                    blob_ref: blob_ref.clone(),
                    intact: false,
                    expected_sha256_hex: sha256_hex.to_owned(),
                    actual_sha256_hex: "CORRUPT_OR_AEAD_MISMATCH".to_owned(),
                }),
            }
        })
    }

    fn delete_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = parse_vault_sha256_uri(blob_ref)?;
            let _guard = self.lock_blob(org_id, sha256_hex)?;
            let meta = self.load_metadata(org_id, sha256_hex)?;
            let now_secs = jiff::Timestamp::now().as_second();
            let under_retention = meta
                .retention_until_epoch_seconds
                .is_some_and(|until| until >= now_secs);
            if meta.legal_hold || under_retention {
                return Err(ProblemDetails::from_code(
                    "aifina.archive.legal_hold_locked",
                    format!(
                        "cannot delete {VAULT_URI_PREFIX}{sha256_hex}: active legal_hold={} retention_until={:?}",
                        meta.legal_hold, meta.retention_until_epoch_seconds
                    ),
                )
                .with_status(423)
                .with_hint(
                    "Blob is protected by WORM retention or legal hold and cannot be deleted.",
                ));
            }
            let blob_path = self.encrypted_blob_path(org_id, sha256_hex);
            if blob_path.exists() {
                fs::remove_file(&blob_path).map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.storage_io", e.to_string())
                        .with_status(500)
                })?;
            }
            let meta_path = self.metadata_path(org_id, sha256_hex);
            if meta_path.exists() {
                fs::remove_file(&meta_path).map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.storage_io", e.to_string())
                        .with_status(500)
                })?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_ports::custody::ArchiveCustodyPort;
    #[tokio::test]
    async fn archive_wiring_smoke_inclusive_hold() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let cas = LocalVaultCasAdapter::new(dir.path(), Zeroizing::new([2; 32]))?;
        let org = OrgId::generate();
        let blob = cas
            .put_immutable_blob(&org, b"detached", "application/pkcs7-signature", "test")
            .await?
            .blob_ref;
        let end = aifina_core::BusinessDate::parse("2099-12-31")?;
        cas.extend_archive_hold(&org, &blob, Some(end)).await?;
        assert_eq!(
            cas.extend_archive_hold(&org, &blob, Some(end.checked_add_days(-1)?))
                .await
                .err()
                .ok_or("expected locked custody")?
                .status,
            423
        );
        assert_eq!(
            cas.delete_blob(&org, &blob)
                .await
                .err()
                .ok_or("expected locked custody")?
                .status,
            423
        );
        assert_eq!(
            cas.get_blob_stream(&org, &blob, None, None).await?,
            b"detached"
        );
        Ok(())
    }
}
