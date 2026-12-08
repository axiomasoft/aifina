use super::*;

impl ThreeSlotKeystoreFile {
    /// Initializes a brand-new 3-slot keystore (`OS Vault`, `Argon2id`, `24-word BIP-39`) around a
    /// freshly CSPRNG-generated [`MasterKeyBundle`].
    pub fn initialize_new(
        canonical_db_id: &str,
        master_password: &[u8],
        os_vault: &dyn OsSecretStorePort,
    ) -> Result<(Self, MasterKeyBundle, Zeroizing<String>), KeystoreError> {
        if canonical_db_id.trim().is_empty() {
            return Err(KeystoreError::CorruptedPayload);
        }
        let bundle = MasterKeyBundle::generate_csprng()?;

        // Slot 1: OS Secret Store (CSPRNG 256-bit KEK stored in OS vault).
        let mut slot1_kek = Zeroizing::new([0u8; 32]);
        getrandom::fill(slot1_kek.as_mut())
            .map_err(|e| KeystoreError::RngFailure(e.to_string()))?;
        os_vault
            .put_kek(canonical_db_id, &slot1_kek)
            .map_err(|e| KeystoreError::OsVault(e.to_string()))?;
        let slot1 = seal_slot(
            canonical_db_id,
            SlotKind::Slot1OsVault,
            &slot1_kek,
            random_nonce_24()?,
            &bundle,
            None,
        )?;

        // Slot 2: Hardened Argon2id master password.
        let argon2_params = Argon2ParamsDto::generate_hardened()?;
        let slot2_kek = derive_argon2id_kek(master_password, &argon2_params)?;
        let slot2 = seal_slot(
            canonical_db_id,
            SlotKind::Slot2MasterPassword,
            &slot2_kek,
            random_nonce_24()?,
            &bundle,
            Some(argon2_params),
        )?;

        // Slot 3: 24-word BIP-39 Recovery Mnemonic.
        let mnemonic = generate_recovery_mnemonic_24()?;
        let slot3_kek = derive_recovery_mnemonic_kek(&mnemonic, canonical_db_id)?;
        let slot3 = seal_slot(
            canonical_db_id,
            SlotKind::Slot3RecoveryMnemonic,
            &slot3_kek,
            random_nonce_24()?,
            &bundle,
            None,
        )?;

        let keystore = Self {
            format_version: KEYSTORE_FORMAT_VERSION.to_owned(),
            canonical_db_id: canonical_db_id.to_owned(),
            slots: vec![slot1, slot2, slot3],
        };
        Ok((keystore, bundle, mnemonic))
    }

    /// Returns a reference to the requested [`KeystoreSlot`].
    pub fn find_slot(&self, kind: SlotKind) -> Result<&KeystoreSlot, KeystoreError> {
        self.slots
            .iter()
            .find(|s| s.slot_kind == kind)
            .ok_or(KeystoreError::SlotNotFound(kind))
    }

    /// Unlocks [`MasterKeyBundle`] via `SLOT_1_OS_VAULT`.
    pub fn unlock_with_os_vault(
        &self,
        os_vault: &dyn OsSecretStorePort,
    ) -> Result<MasterKeyBundle, KeystoreError> {
        let slot = self.find_slot(SlotKind::Slot1OsVault)?;
        let kek = os_vault
            .get_kek(&self.canonical_db_id)
            .map_err(|e| KeystoreError::OsVault(e.to_string()))?;
        open_slot(&self.canonical_db_id, slot, &kek)
    }

    /// Unlocks [`MasterKeyBundle`] via `SLOT_2_MASTER_PASSWORD`.
    pub fn unlock_with_master_password(
        &self,
        master_password: &[u8],
    ) -> Result<MasterKeyBundle, KeystoreError> {
        let slot = self.find_slot(SlotKind::Slot2MasterPassword)?;
        let params = slot
            .argon2
            .as_ref()
            .ok_or(KeystoreError::CorruptedPayload)?;
        let kek = derive_argon2id_kek(master_password, params)?;
        open_slot(&self.canonical_db_id, slot, &kek)
    }

    /// Unlocks [`MasterKeyBundle`] via `SLOT_3_RECOVERY_MNEMONIC` (24-word BIP-39).
    pub fn unlock_with_recovery_mnemonic(
        &self,
        mnemonic_phrase: &str,
    ) -> Result<MasterKeyBundle, KeystoreError> {
        let slot = self.find_slot(SlotKind::Slot3RecoveryMnemonic)?;
        let kek = derive_recovery_mnemonic_kek(mnemonic_phrase, &self.canonical_db_id)?;
        open_slot(&self.canonical_db_id, slot, &kek)
    }

    /// Rotates ONLY `SLOT_2_MASTER_PASSWORD` without touching or re-encrypting the `.aifina` DB.
    pub fn rotate_master_password(
        &mut self,
        current_password: &[u8],
        new_password: &[u8],
    ) -> Result<(), KeystoreError> {
        let bundle = self.unlock_with_master_password(current_password)?;
        self.set_master_password(&bundle, new_password)
    }

    /// Re-wraps ONLY `SLOT_2_MASTER_PASSWORD` for an already-unlocked [`MasterKeyBundle`].
    pub fn set_master_password(
        &mut self,
        bundle: &MasterKeyBundle,
        new_password: &[u8],
    ) -> Result<(), KeystoreError> {
        let new_params = Argon2ParamsDto::generate_hardened()?;
        let new_kek = derive_argon2id_kek(new_password, &new_params)?;
        let new_slot = seal_slot(
            &self.canonical_db_id,
            SlotKind::Slot2MasterPassword,
            &new_kek,
            random_nonce_24()?,
            bundle,
            Some(new_params),
        )?;
        if let Some(existing) = self
            .slots
            .iter_mut()
            .find(|s| s.slot_kind == SlotKind::Slot2MasterPassword)
        {
            *existing = new_slot;
            Ok(())
        } else {
            Err(KeystoreError::SlotNotFound(SlotKind::Slot2MasterPassword))
        }
    }

    /// Rebinds ONLY `SLOT_1_OS_VAULT` with a fresh CSPRNG KEK stored in `os_vault` without
    /// touching or re-encrypting the `.aifina` DB (used after AD reset or OS vault recovery).
    pub fn rebind_os_vault(
        &mut self,
        bundle: &MasterKeyBundle,
        os_vault: &dyn OsSecretStorePort,
    ) -> Result<(), KeystoreError> {
        let mut slot1_kek = Zeroizing::new([0u8; 32]);
        getrandom::fill(slot1_kek.as_mut())
            .map_err(|e| KeystoreError::RngFailure(e.to_string()))?;
        os_vault
            .put_kek(&self.canonical_db_id, &slot1_kek)
            .map_err(|e| KeystoreError::OsVault(e.to_string()))?;
        let new_slot = seal_slot(
            &self.canonical_db_id,
            SlotKind::Slot1OsVault,
            &slot1_kek,
            random_nonce_24()?,
            bundle,
            None,
        )?;
        if let Some(existing) = self
            .slots
            .iter_mut()
            .find(|s| s.slot_kind == SlotKind::Slot1OsVault)
        {
            *existing = new_slot;
            Ok(())
        } else {
            self.slots.push(new_slot);
            Ok(())
        }
    }

    /// Atomically persists the keystore in canonical RFC 8785 JCS (`tmp + fsync + rename`,
    /// POSIX mode `0600`).
    pub fn write_atomic_jcs(&self, path: &Path) -> Result<(), KeystoreError> {
        let jcs_bytes =
            canonicalize_jcs_bytes(self).map_err(|e| KeystoreError::Io(e.to_string()))?;
        if let Some(parent) = path.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent).map_err(|e| KeystoreError::Io(e.to_string()))?;
        }
        let tmp_path = path.with_extension("keystore.tmp");
        {
            let mut file = File::create(&tmp_path).map_err(|e| KeystoreError::Io(e.to_string()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o600))
                    .map_err(|e| KeystoreError::Io(e.to_string()))?;
            }
            file.write_all(&jcs_bytes)
                .map_err(|e| KeystoreError::Io(e.to_string()))?;
            file.sync_all()
                .map_err(|e| KeystoreError::Io(e.to_string()))?;
        }
        fs::rename(&tmp_path, path).map_err(|e| KeystoreError::Io(e.to_string()))?;
        #[cfg(unix)]
        if let Some(parent) = path.parent()
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    /// Loads and validates a keystore from a canonical JCS file.
    pub fn read_from_file(path: &Path) -> Result<Self, KeystoreError> {
        let bytes = fs::read(path).map_err(|e| KeystoreError::Io(e.to_string()))?;
        let ks: Self =
            serde_json::from_slice(&bytes).map_err(|_| KeystoreError::CorruptedPayload)?;
        if ks.format_version != KEYSTORE_FORMAT_VERSION {
            return Err(KeystoreError::CorruptedPayload);
        }
        Ok(ks)
    }
}
