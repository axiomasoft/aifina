use super::*;

impl PiiVaultRuntime {
    /// Configures the deployment's RKN Order 179 operator (and optional processor) legal details.
    pub fn configure_operator(
        &self,
        operator: Rkn179EntityDetails,
        processor: Option<Rkn179EntityDetails>,
    ) -> Result<(), PiiVaultError> {
        if operator.legal_name.trim().is_empty()
            || operator.inn.trim().is_empty()
            || operator.address.trim().is_empty()
        {
            return Err(PiiVaultError::EvidenceVerification(
                "RKN-179 operator legal_name, inn, and address must be non-empty".to_owned(),
            ));
        }
        if let Ok(mut g) = self.operator.lock() {
            *g = Some(operator);
        }
        if let Ok(mut g) = self.processor.lock() {
            *g = processor;
        }
        Ok(())
    }

    /// Sets the RKN-179 PDF signer rendering mode (default: `ControlledSignedOriginalWithCommissionNames`).
    pub fn set_signer_mode(&self, mode: Rkn179SignerEvidenceMode) {
        if let Ok(mut g) = self.signer_mode.lock() {
            *g = mode;
        }
    }

    /// Registers a responsible person / commission member authorized to sign RKN-179 destruction
    /// acts with their own real name, position, and cryptographic signing key (`Blocker 7`).
    pub fn register_responsible_signer(
        &self,
        signer: RegisteredRkn179Signer,
    ) -> Result<(), PiiVaultError> {
        let mut g = self
            .registered_signers
            .lock()
            .map_err(|_| PiiVaultError::Storage("signer registry lock poisoned".to_owned()))?;
        g.insert(signer.actor_id.clone(), signer);
        Ok(())
    }

    /// Loads and validates production responsible RKN-179 signers from a JSON config file
    /// (`Blocker 7`). Fails closed on missing file, empty list, malformed JSON, invalid `ActorId`,
    /// duplicate `actorId`, empty name/position, or missing/invalid signing key file.
    pub fn load_responsible_signers_from_file(
        &self,
        config_path: &Path,
    ) -> Result<usize, PiiVaultError> {
        let raw = fs::read(config_path).map_err(|e| {
            PiiVaultError::EvidenceVerification(format!(
                "failed to read RKN-179 signers config '{}': {e}",
                config_path.display()
            ))
        })?;
        let entries: Vec<Rkn179SignerConfigEntry> = serde_json::from_slice(&raw).map_err(|e| {
            PiiVaultError::EvidenceVerification(format!(
                "invalid RKN-179 signers config '{}': {e}",
                config_path.display()
            ))
        })?;
        if entries.is_empty() {
            return Err(PiiVaultError::EvidenceVerification(format!(
                "RKN-179 signers config '{}' must contain at least one responsible signer",
                config_path.display()
            )));
        }
        let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
        let mut validated = HashMap::with_capacity(entries.len());
        for entry in entries {
            ActorId::parse(&entry.actor_id).map_err(|e| {
                PiiVaultError::EvidenceVerification(format!(
                    "invalid actorId '{}' in RKN-179 signers config: {e}",
                    entry.actor_id
                ))
            })?;
            if validated.contains_key(&entry.actor_id) {
                return Err(PiiVaultError::EvidenceVerification(format!(
                    "duplicate actorId '{}' in RKN-179 signers config",
                    entry.actor_id
                )));
            }
            let key_path = if entry.signing_key_path.is_relative() {
                base_dir.join(&entry.signing_key_path)
            } else {
                entry.signing_key_path.clone()
            };
            let sk = load_or_init_external_signing_key(&key_path, false)?;
            let signer = RegisteredRkn179Signer::new(
                entry.actor_id.clone(),
                entry.full_name,
                entry.position,
                sk,
            )?;
            validated.insert(entry.actor_id, signer);
        }
        let count = validated.len();
        let mut g = self
            .registered_signers
            .lock()
            .map_err(|_| PiiVaultError::Storage("signer registry lock poisoned".to_owned()))?;
        for (aid, signer) in validated {
            g.insert(aid, signer);
        }
        Ok(count)
    }

    /// Returns the number of registered responsible RKN-179 signers.
    #[must_use]
    pub fn registered_signer_count(&self) -> usize {
        self.registered_signers.lock().map(|g| g.len()).unwrap_or(0)
    }

    /// Resolves a registered responsible signer by authenticated `actor_id` (fails closed if
    /// unregistered so RKN-179 evidence can never fabricate signer identities or certificates).
    pub fn resolve_responsible_signer(
        &self,
        actor_id: &str,
    ) -> Result<RegisteredRkn179Signer, PiiVaultError> {
        let g = self
            .registered_signers
            .lock()
            .map_err(|_| PiiVaultError::Storage("signer registry lock poisoned".to_owned()))?;
        g.get(actor_id).cloned().ok_or_else(|| {
            PiiVaultError::Forbidden(format!(
                "actor '{actor_id}' is not registered as a responsible RKN-179 signer with verified credentials"
            ))
        })
    }
}
