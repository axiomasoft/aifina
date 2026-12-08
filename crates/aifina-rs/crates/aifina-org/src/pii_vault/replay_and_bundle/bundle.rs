use super::*;

/// Portable `pii_vault_bundle` section for `Online ModeMigration` (`P2.3`, `ADR-013`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiiVaultBundle {
    /// Organization ID.
    pub org_id: String,
    /// Snapshot cutoff timestamp (UTC epoch ms).
    pub snapshot_cutoff_utc_ms: i64,
    /// Exported subject records.
    pub subjects: Vec<SubjectRecord>,
    /// Exported retention holds.
    pub holds: Vec<RetentionHoldRecord>,
    /// Exported keys rewrapped under the target contour's external keyring!
    pub rewrapped_keys: Vec<VaultKeyRecord>,
    /// Exported AEAD ciphertexts (payload bytes preserved identically!).
    pub ciphers: Vec<VaultCipherRecord>,
    /// Exported blind indexes.
    pub blind_indexes: Vec<BlindIndexRecord>,
}

/// Exports a subject's PII vault state into a [`PiiVaultBundle`], rewrapping active DEKs from
/// `source_keyring` onto `target_keyring` while preserving all `pii_vault_cipher` bytes verbatim!
pub async fn export_pii_vault_bundle<S: PiiVaultStore>(
    store: &S,
    source_keyring: &dyn ExternalRetentionKeyringPort,
    target_keyring: &dyn ExternalRetentionKeyringPort,
    org_id: &str,
    subject_ids: &[String],
    snapshot_cutoff_utc_ms: i64,
) -> Result<PiiVaultBundle, PiiVaultError> {
    let mut bundle = PiiVaultBundle {
        org_id: org_id.to_owned(),
        snapshot_cutoff_utc_ms,
        subjects: Vec::new(),
        holds: Vec::new(),
        rewrapped_keys: Vec::new(),
        ciphers: Vec::new(),
        blind_indexes: Vec::new(),
    };

    for sid in subject_ids {
        let (subj, keys, ciphers, holds) = store.load_subject_state(org_id, sid).await?;
        let blind_indexes = store.load_subject_blind_indexes(org_id, sid).await?;
        bundle.subjects.push(subj);
        bundle.holds.extend(holds);
        bundle.ciphers.extend(ciphers);
        bundle.blind_indexes.extend(blind_indexes);
        for mut k in keys {
            if k.active
                && let Some(ref wrapped) = k.wrapped_dek_blob
            {
                let slot_ref = SubjectKeySlotRef::new(
                    &k.org_id,
                    &k.retention_bucket_id,
                    &k.subject_id,
                    k.key_slot.as_sql(),
                );
                let dek =
                    PiiEnvelopeCrypto::unwrap_dek_external(source_keyring, &slot_ref, wrapped)?;
                let rewrapped =
                    PiiEnvelopeCrypto::wrap_dek_external(target_keyring, &slot_ref, &dek)?;
                k.wrapped_dek_blob = Some(rewrapped);
            }
            bundle.rewrapped_keys.push(k);
        }
    }

    Ok(bundle)
}

/// Imports a [`PiiVaultBundle`] into `target_store` and immediately executes fail-closed
/// [`reapply_post_cutoff_destruction_acts`] against the independently surviving WORM history
/// BEFORE opening the target service to traffic.
pub async fn import_pii_vault_bundle_and_reapply<S: PiiVaultStore>(
    target_store: &S,
    target_keyring: &dyn ExternalRetentionKeyringPort,
    bundle: &PiiVaultBundle,
    required_cutoff_utc_ms: i64,
    worm_history: Option<&SignedWormActHistory>,
    verifying_key: &VerifyingKey,
) -> Result<ReplayReport, PiiVaultError> {
    // Fail-closed BEFORE importing a single byte if WORM history is missing or unverifiable!
    let history = worm_history.ok_or_else(|| {
        PiiVaultError::WormHistoryUnverifiable(
            "bundle import requires verified WORM destruction history".to_owned(),
        )
    })?;
    history.verify_through_cutoff(required_cutoff_utc_ms, verifying_key)?;

    for subj in &bundle.subjects {
        let keys: Vec<VaultKeyRecord> = bundle
            .rewrapped_keys
            .iter()
            .filter(|k| k.subject_id == subj.id)
            .cloned()
            .collect();
        let ciphers: Vec<VaultCipherRecord> = bundle
            .ciphers
            .iter()
            .filter(|c| c.subject_id == subj.id)
            .cloned()
            .collect();
        let indexes: Vec<BlindIndexRecord> = bundle
            .blind_indexes
            .iter()
            .filter(|b| b.subject_id == subj.id)
            .cloned()
            .collect();
        target_store
            .insert_subject_bundle(subj, &keys, &ciphers, &indexes)
            .await?;
    }
    for h in &bundle.holds {
        let _ = target_store.register_retention_hold(h).await?;
    }

    reapply_post_cutoff_destruction_acts(
        target_store,
        target_keyring,
        &bundle.org_id,
        required_cutoff_utc_ms,
        Some(history),
        verifying_key,
    )
    .await
}
