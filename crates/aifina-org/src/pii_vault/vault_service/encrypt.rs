use super::*;

impl PreparedSubjectBundle {
    /// Encrypt and wrap both subject slots before the caller co-commits them.
    pub fn encrypt(
        keyring: &dyn ExternalRetentionKeyringPort,
        input: CreateSubjectInput,
    ) -> Result<Self, PiiVaultError> {
        validate_core_pii_has_no_operational_fields(input.core_pii_json.as_slice())?;
        let deks = PiiEnvelopeCrypto::generate_subject_deks()?;
        let bucket_date = input
            .effective_retain_until
            .as_deref()
            .unwrap_or(&input.creation_date_utc);
        let bucket_id = retention_bucket_for_iso_date(bucket_date)?;

        let org_s = input.org_id.as_str().to_owned();
        let (core_key, core_cipher) = Self::build_slot_key_and_cipher(
            keyring,
            &org_s,
            &input.subject_id,
            &bucket_id,
            input.kek_version,
            KeySlot::CoreStatutoryDek,
            &deks.core_zeroizing(),
            input.core_pii_json.as_slice(),
            input.created_at_ms,
        )?;
        let (opt_key, opt_cipher) = Self::build_slot_key_and_cipher(
            keyring,
            &org_s,
            &input.subject_id,
            &bucket_id,
            input.kek_version,
            KeySlot::OptOperationalDek,
            &deks.opt_zeroizing(),
            input.operational_pii_json.as_slice(),
            input.created_at_ms,
        )?;

        let subject = SubjectRecord {
            id: input.subject_id.clone(),
            org_id: org_s.clone(),
            party_id: input.party_id.clone(),
            subject_category: input.subject_category,
            vault_status: VaultStatus::Active,
            max_retention_basis: input.max_retention_basis,
            effective_retain_until: input.effective_retain_until.clone(),
            active_fz402_hold: input.active_fz402_hold,
            litigation_hold: input.litigation_hold,
            pending_destruction_op_id: None,
            pending_destruction_slot: None,
            pending_op_state_json: None,
            consent_revoked_at: None,
            shredded_at: None,
            created_at: input.created_at_ms,
        };
        let keys = vec![core_key, opt_key];
        let ciphers = vec![core_cipher, opt_cipher];

        let mut blind_indexes = Vec::new();
        for (bik_version, bik_bytes) in &input.active_biks {
            for (field_kind, raw_val) in &input.blind_index_fields {
                let hmac_hex = compute_blind_index_hmac(bik_bytes, *field_kind, raw_val.as_str())?;
                blind_indexes.push(BlindIndexRecord {
                    id: gen_pii_ulid()?,
                    org_id: org_s.clone(),
                    subject_id: input.subject_id.clone(),
                    field_kind: *field_kind,
                    bik_version: *bik_version,
                    hmac_sha256_hex: hmac_hex,
                    created_at: input.created_at_ms,
                });
            }
        }

        Ok(PreparedSubjectBundle {
            subject,
            keys,
            ciphers,
            blind_indexes,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "both AEAD slots bind the same subject and retention coordinates"
    )]
    fn build_slot_key_and_cipher(
        keyring: &dyn ExternalRetentionKeyringPort,
        org_id: &str,
        subject_id: &str,
        bucket_id: &str,
        kek_version: u32,
        key_slot: KeySlot,
        dek: &[u8; 32],
        plaintext: &[u8],
        now_ms: i64,
    ) -> Result<(VaultKeyRecord, VaultCipherRecord), PiiVaultError> {
        let key_id = gen_pii_ulid()?;
        let slot_ref = SubjectKeySlotRef::new(org_id, bucket_id, subject_id, key_slot.as_sql());
        let wrapped = PiiEnvelopeCrypto::wrap_dek_external(keyring, &slot_ref, dek)?;
        let (nonce, aad, ct) = PiiEnvelopeCrypto::encrypt_payload(
            dek,
            &AadContextParts {
                org_id,
                subject_id,
                key_id: &key_id,
                schema_version: 1,
            },
            plaintext,
        )?;
        let key = VaultKeyRecord {
            id: key_id.clone(),
            org_id: org_id.to_owned(),
            subject_id: subject_id.to_owned(),
            key_slot,
            kek_version,
            retention_bucket_id: bucket_id.to_owned(),
            wrapped_dek_blob: Some(wrapped),
            dek_sha256_hex: PiiEnvelopeCrypto::dek_sha256_hex(dek),
            active: true,
            created_at: now_ms,
            destroyed_at: None,
        };
        let cipher = VaultCipherRecord {
            id: gen_pii_ulid()?,
            org_id: org_id.to_owned(),
            subject_id: subject_id.to_owned(),
            key_id,
            key_slot,
            cipher_slot: key_slot.cipher_slot(),
            schema_version: 1,
            nonce_24b: Some(nonce.to_vec()),
            aad_context: aad,
            ciphertext_blob: Some(ct),
            updated_at: now_ms,
        };
        Ok((key, cipher))
    }
}
