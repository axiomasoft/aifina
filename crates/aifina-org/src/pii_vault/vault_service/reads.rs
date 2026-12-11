use super::*;

impl<S: PiiVaultStore> PiiVaultService<S> {
    /// Reads ordinary subject PII (`pii.subject.read`).
    /// Denied for `RESTRICTED_LEGAL_HOLD`, `CRYPTO_SHREDDED`, fenced pending operations, or
    /// unauthorized callers. Persists durable `authz_read_audit` strictly BEFORE plaintext leaves!
    pub async fn read_subject_pii(
        &self,
        authz: &PiiVaultAuthzContext,
        req: &OperationalReadRequest,
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        if !authz.can_read_subject {
            return Err(PiiVaultError::Forbidden(
                "missing pii.subject.read ability".to_owned(),
            ));
        }
        let (subject, keys, ciphers, _holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), &req.subject_id)
            .await?;
        if subject.vault_status == VaultStatus::RestrictedLegalHold {
            return Err(PiiVaultError::Forbidden(
                "subject is under RESTRICTED_LEGAL_HOLD; ordinary pii.subject.read and AI access are denied"
                    .to_owned(),
            ));
        }
        if subject.vault_status == VaultStatus::CryptoShredded {
            return Err(PiiVaultError::AlreadyShredded(format!(
                "subject {} is CRYPTO_SHREDDED",
                subject.id
            )));
        }
        check_pending_read_fence(&subject, req.cipher_slot)?;

        self.store
            .record_read_audit_durable(&PiiVaultReadAuditEntry {
                org_id: authz.org_id.as_str().to_owned(),
                actor_id: authz.actor_id.clone(),
                subject_id: subject.id.clone(),
                cipher_slot: req.cipher_slot,
                ability_key: "pii.subject.read".to_owned(),
                statutory_purpose: None,
                correlation_id: req.correlation_id.clone(),
                recorded_at_ms: authz.now_epoch_secs.saturating_mul(1000),
            })
            .await?;

        self.decrypt_slot_bytes(&subject, &keys, &ciphers, req.cipher_slot)
    }

    /// Reads statutory archive `CORE_PII` of a `RESTRICTED_LEGAL_HOLD` subject.
    /// Requires `pii.statutory_archive.read`, human actor (0 AI), verified fresh `HumanActorProof`
    /// MFA, an explicit allowed statutory purpose, and durable `authz_read_audit` BEFORE plaintext leaves.
    pub async fn read_statutory_archive_pii(
        &self,
        authz: &PiiVaultAuthzContext,
        req: &ArchiveReadRequest,
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        if authz.actor_kind == ActorKind::Ai {
            return Err(PiiVaultError::AiExecutionForbidden(
                "AI actors are strictly denied access to RESTRICTED_LEGAL_HOLD statutory archives"
                    .to_owned(),
            ));
        }
        if !authz.can_read_statutory_archive {
            return Err(PiiVaultError::Forbidden(
                "missing pii.statutory_archive.read ability".to_owned(),
            ));
        }
        authz.verify_human_mfa("pii.statutory_archive.read")?;

        let (subject, keys, ciphers, _holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), &req.subject_id)
            .await?;
        if subject.vault_status == VaultStatus::CryptoShredded {
            return Err(PiiVaultError::AlreadyShredded(format!(
                "subject {} is CRYPTO_SHREDDED",
                subject.id
            )));
        }
        check_pending_read_fence(&subject, CipherSlot::CorePii)?;

        self.store
            .record_read_audit_durable(&PiiVaultReadAuditEntry {
                org_id: authz.org_id.as_str().to_owned(),
                actor_id: authz.actor_id.clone(),
                subject_id: subject.id.clone(),
                cipher_slot: CipherSlot::CorePii,
                ability_key: "pii.statutory_archive.read".to_owned(),
                statutory_purpose: Some(format!("{:?}", req.statutory_purpose)),
                correlation_id: req.correlation_id.clone(),
                recorded_at_ms: authz.now_epoch_secs.saturating_mul(1000),
            })
            .await?;

        self.decrypt_slot_bytes(&subject, &keys, &ciphers, CipherSlot::CorePii)
    }
}

fn check_pending_read_fence(
    subject: &SubjectRecord,
    cipher_slot: CipherSlot,
) -> Result<(), PiiVaultError> {
    if let (Some(op_id), Some(pending_slot)) = (
        subject.pending_destruction_op_id.as_deref(),
        subject.pending_destruction_slot,
    ) {
        let fenced = match pending_slot {
            DestructionSlot::AllSubjectKeys => true,
            DestructionSlot::OptOperationalDek => cipher_slot == CipherSlot::OperationalPii,
        };
        if fenced {
            return Err(PiiVaultError::DestructionPendingFence(op_id.to_owned()));
        }
    }
    Ok(())
}
