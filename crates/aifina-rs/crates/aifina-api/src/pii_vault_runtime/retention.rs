use super::*;

impl PiiVaultRuntime {
    /// Configures the external Ed25519-signed WORM destruction history file (outside DB & backups).
    pub fn configure_worm_history_file(&self, path: PathBuf, signing_key: SigningKey) {
        if let Ok(mut g) = self.worm_history.lock() {
            *g = Some(ExternalWormHistoryConfig { path, signing_key });
        }
    }

    /// Returns the verifying key of the configured external WORM history file, if any.
    #[must_use]
    pub fn worm_history_verifying_key(&self) -> Option<VerifyingKey> {
        self.worm_history
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.signing_key.verifying_key()))
    }

    /// Initializes or checkpoints the configured external WORM history file through `cutoff_utc_ms`.
    pub fn checkpoint_worm_history(&self, cutoff_utc_ms: i64) -> Result<(), PiiVaultError> {
        let g = self
            .worm_history
            .lock()
            .map_err(|_| PiiVaultError::Storage("worm history lock poisoned".to_owned()))?;
        let Some(cfg) = g.as_ref() else {
            return Err(PiiVaultError::WormHistoryUnverifiable(
                "external WORM history file not configured".to_owned(),
            ));
        };
        let next = if cfg.path.exists() {
            let existing = SignedWormActHistory::load_from_file(&cfg.path)?;
            existing.verify_through_cutoff(
                existing.verified_through_utc_ms,
                &cfg.signing_key.verifying_key(),
            )?;
            let acts: Vec<(DestructionActRecord, String)> = existing
                .entries
                .iter()
                .map(|e| (e.act.clone(), e.journal_payload_jcs.clone()))
                .collect();
            let cutoff = existing.verified_through_utc_ms.max(cutoff_utc_ms);
            SignedWormActHistory::build_signed(cutoff, &acts, &cfg.signing_key)?
        } else {
            SignedWormActHistory::build_signed(cutoff_utc_ms, &[], &cfg.signing_key)?
        };
        next.save_atomic_jcs(&cfg.path)
    }

    /// Appends a newly committed destruction act to the external signed WORM history file (if configured).
    pub fn record_committed_act_to_worm_history(
        &self,
        act: DestructionActRecord,
        journal_payload_jcs: String,
        verified_through_utc_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let g = self
            .worm_history
            .lock()
            .map_err(|_| PiiVaultError::Storage("worm history lock poisoned".to_owned()))?;
        let Some(cfg) = g.as_ref() else {
            return Ok(());
        };
        let updated = if cfg.path.exists() {
            let existing = SignedWormActHistory::load_from_file(&cfg.path)?;
            existing.append_act_and_sign(
                act,
                journal_payload_jcs,
                verified_through_utc_ms,
                &cfg.signing_key,
            )?
        } else {
            SignedWormActHistory::build_signed(
                verified_through_utc_ms,
                &[(act, journal_payload_jcs)],
                &cfg.signing_key,
            )?
        };
        updated.save_atomic_jcs(&cfg.path)
    }

    /// Verifies the surviving external WORM destruction history through `required_cutoff_utc_ms`
    /// and replays all post-cutoff acts for `ctx.org_id` strictly BEFORE serving traffic (`Blocker 6`).
    pub async fn verify_and_replay_worm_history_for_org(
        &self,
        ctx: &TenantCtx,
        required_cutoff_utc_ms: i64,
    ) -> Result<ReplayReport, PiiVaultError> {
        let (path, vk) = {
            let g = self
                .worm_history
                .lock()
                .map_err(|_| PiiVaultError::Storage("worm history lock poisoned".to_owned()))?;
            let Some(cfg) = g.as_ref() else {
                return Err(PiiVaultError::WormHistoryUnverifiable(
                    "external WORM destruction history path is not configured; refusing to open traffic"
                        .to_owned(),
                ));
            };
            (cfg.path.clone(), cfg.signing_key.verifying_key())
        };

        let history = SignedWormActHistory::load_from_file(&path)?;
        let keyring = self.keyring();
        match self.store_for_ctx(ctx)? {
            ResolvedPiiVaultStore::Sqlite(s) => {
                reapply_post_cutoff_destruction_acts(
                    s.as_ref(),
                    keyring.as_ref(),
                    ctx.org_id.as_str(),
                    required_cutoff_utc_ms,
                    Some(&history),
                    &vk,
                )
                .await
            }
            ResolvedPiiVaultStore::Pg(p) => {
                reapply_post_cutoff_destruction_acts(
                    p.as_ref(),
                    keyring.as_ref(),
                    ctx.org_id.as_str(),
                    required_cutoff_utc_ms,
                    Some(&history),
                    &vk,
                )
                .await
            }
        }
    }

    /// Configures a persistent JSON file for Ed25519-signed [`ScheduledRetentionMandate`] records
    /// and fail-closed loads & verifies all existing persisted mandates on boot (`Major 6`).
    pub fn configure_and_load_retention_mandates_file(
        &self,
        path: PathBuf,
    ) -> Result<usize, PiiVaultError> {
        let loaded = if path.exists() {
            let raw = fs::read(&path).map_err(|e| {
                PiiVaultError::Storage(format!(
                    "failed to read persisted retention mandates '{}': {e}",
                    path.display()
                ))
            })?;
            let entries: Vec<ScheduledRetentionMandate> =
                serde_json::from_slice(&raw).map_err(|e| {
                    PiiVaultError::EvidenceVerification(format!(
                        "corrupted retention mandates file '{}': {e}",
                        path.display()
                    ))
                })?;
            let mut validated = HashMap::with_capacity(entries.len());
            for mandate in entries {
                let signer =
                    self.resolve_responsible_signer(mandate.authorized_by_officer_id.as_str())?;
                mandate.verify_signature(&mandate.org_id, &signer.verifying_key())?;
                if validated.contains_key(mandate.org_id.as_str()) {
                    return Err(PiiVaultError::EvidenceVerification(format!(
                        "duplicate retention mandate for org '{}' in '{}'",
                        mandate.org_id,
                        path.display()
                    )));
                }
                validated.insert(mandate.org_id.as_str().to_owned(), mandate);
            }
            validated
        } else {
            HashMap::new()
        };

        let count = loaded.len();
        {
            let mut p = self.retention_mandates_path.lock().map_err(|_| {
                PiiVaultError::Storage("retention mandates path lock poisoned".to_owned())
            })?;
            *p = Some(path);
        }
        {
            let mut g = self.retention_mandates.lock().map_err(|_| {
                PiiVaultError::Storage("retention mandates lock poisoned".to_owned())
            })?;
            for (org_id, mandate) in loaded {
                g.insert(org_id, mandate);
            }
        }
        Ok(count)
    }

    /// Registers a verified officer-signed [`ScheduledRetentionMandate`] for automated expiry sweeps
    /// (`Major 6`). Verifies the officer is registered and the Ed25519 signature + validity window
    /// are valid, and atomically persists to `retention_mandates_path` when configured so the
    /// scheduler survives restarts!
    pub fn register_retention_mandate(
        &self,
        mandate: ScheduledRetentionMandate,
        now_epoch_secs: i64,
    ) -> Result<(), PiiVaultError> {
        let signer = self.resolve_responsible_signer(mandate.authorized_by_officer_id.as_str())?;
        mandate.verify(&mandate.org_id, &signer.verifying_key(), now_epoch_secs)?;
        let persist_path = self
            .retention_mandates_path
            .lock()
            .map_err(|_| {
                PiiVaultError::Storage("retention mandates path lock poisoned".to_owned())
            })?
            .clone();
        let mut g = self
            .retention_mandates
            .lock()
            .map_err(|_| PiiVaultError::Storage("retention mandates lock poisoned".to_owned()))?;
        let mut next = g.clone();
        next.insert(mandate.org_id.as_str().to_owned(), mandate);
        if let Some(ref path) = persist_path {
            let mut ordered: Vec<ScheduledRetentionMandate> = next.values().cloned().collect();
            ordered.sort_by(|a, b| a.org_id.as_str().cmp(b.org_id.as_str()));
            persist_mandates_atomic_jcs(path, &ordered)?;
        }
        *g = next;
        Ok(())
    }

    /// Returns all registered scheduled retention mandates for the production expiry worker.
    #[must_use]
    pub fn registered_mandates(&self) -> Vec<ScheduledRetentionMandate> {
        self.retention_mandates
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }
}
