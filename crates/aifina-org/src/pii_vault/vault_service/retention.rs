use super::*;

impl<S: PiiVaultStore> PiiVaultService<S> {
    /// Registers an event-driven hold under the subject lock (`FOR UPDATE` / `BEGIN IMMEDIATE`).
    pub async fn register_hold(
        &self,
        hold: &RetentionHoldRecord,
    ) -> Result<SubjectRecord, PiiVaultError> {
        self.store.register_retention_hold(hold).await
    }

    /// Releases an open hold under the subject lock (`FOR UPDATE` / `BEGIN IMMEDIATE`).
    ///
    /// Security & Major 1 invariants:
    /// - Strictly requires an authenticated human actor (0 AI) with verified fresh `HumanActorProof`.
    /// - Derives `released_by_actor_id` from `authz.actor_id` (never caller-supplied).
    /// - Derives `release_year` and `released_at_ms` from server UTC clock (`authz.now_epoch_secs`).
    /// - Derives `retain_years_after_release` strictly from the locked `pii_vault_retention_hold`
    ///   row in storage and monotonically preserves `max(current, Jan 1 of release_year + 1 + years)`.
    pub async fn release_hold(
        &self,
        authz: &PiiVaultAuthzContext,
        subject_id: &str,
        hold_id: &str,
    ) -> Result<SubjectRecord, PiiVaultError> {
        if authz.actor_kind == ActorKind::Ai {
            return Err(PiiVaultError::AiExecutionForbidden(
                "AI actors are forbidden from releasing PII retention holds".to_owned(),
            ));
        }
        if authz.actor_kind != ActorKind::Human {
            return Err(PiiVaultError::Forbidden(
                "releasing a PII retention hold requires an authenticated human actor".to_owned(),
            ));
        }
        authz.verify_human_mfa("pii.retention_hold.release")?;

        let release_year = Timestamp::from_second(authz.now_epoch_secs)
            .map_err(|e| PiiVaultError::InvalidIdentifier(format!("invalid release epoch: {e}")))?
            .to_zoned(jiff::tz::TimeZone::UTC)
            .year();
        let released_at_ms = authz.now_epoch_secs.saturating_mul(1000);

        self.store
            .release_retention_hold(
                authz.org_id.as_str(),
                subject_id,
                hold_id,
                &authz.actor_id,
                release_year,
                released_at_ms,
            )
            .await
    }

    /// Consent withdrawal (152-FZ Art. 9(2), Art. 21(5)):
    /// - Under active retention/hold: destroys `OPT_OPERATIONAL_DEK` only, clears operational
    ///   ciphertext/nonce and `PHONE_E164`/`EMAIL_NORM`, records an `OPT_OPERATIONAL_DEK` act,
    ///   and enters `RESTRICTED_LEGAL_HOLD`.
    /// - When retention expired and 0 holds: performs full `ALL_SUBJECT_KEYS` shredding.
    pub async fn withdraw_consent(
        &self,
        authz: &PiiVaultAuthzContext,
        subject_id: &str,
        signers: Vec<Rkn179Signer>,
        correlation_id: &str,
        crash_at: Option<CrashBoundary>,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        authz.verify_shred_actor_and_mfa()?;
        let today_utc = utc_date_from_epoch_secs(authz.now_epoch_secs);
        let (subj, _, _, holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), subject_id)
            .await?;
        let open_holds = holds.iter().filter(|h| h.released_at.is_none()).count();
        let target_slot = match crate::pii_vault::retention::check_full_shred_eligibility(
            &subj, open_holds, &today_utc,
        ) {
            Ok(()) => DestructionSlot::AllSubjectKeys,
            Err(PiiVaultError::LegalHoldLocked(_)) => DestructionSlot::OptOperationalDek,
            Err(other) => return Err(other),
        };
        let attribution = DestructionAuditAttribution::human(&authz.actor_id);
        self.orchestrator()
            .execute(DestructionRequest {
                authz: authz.clone(),
                subject_id: subject_id.to_owned(),
                target_slot,
                reason_code: DestructionReasonCode::ConsentRevoked215,
                signers,
                correlation_id: correlation_id.to_owned(),
                audit_attribution: attribution,
                crash_at,
            })
            .await
    }

    /// Explicit full crypto-shredding (`ALL_SUBJECT_KEYS`).
    /// Under any active hold or retention, returns RFC 9457 `423 aifina.archive.legal_hold_locked`
    /// with ZERO mutations.
    pub async fn shred_subject_all_keys(
        &self,
        authz: &PiiVaultAuthzContext,
        subject_id: &str,
        reason_code: DestructionReasonCode,
        signers: Vec<Rkn179Signer>,
        correlation_id: &str,
        crash_at: Option<CrashBoundary>,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        authz.verify_shred_actor_and_mfa()?;
        let attribution = DestructionAuditAttribution::human(&authz.actor_id);
        self.orchestrator()
            .execute(DestructionRequest {
                authz: authz.clone(),
                subject_id: subject_id.to_owned(),
                target_slot: DestructionSlot::AllSubjectKeys,
                reason_code,
                signers,
                correlation_id: correlation_id.to_owned(),
                audit_attribution: attribution,
                crash_at,
            })
            .await
    }

    /// Scheduled retention-expiry crypto-shredding (`DestructionReasonCode::RetentionExpired` ONLY).
    ///
    /// Authorized strictly by an Ed25519-signed [`ScheduledRetentionMandate`] issued by a human
    /// officer (verified against `officer_verifying_key` at `now_epoch_secs`), executed as
    /// `ActorKind::Service` with `initiator_user_id = mandate.authorized_by_officer_id` — NEVER
    /// forging a `HumanActorProof` and NEVER executable by `ActorKind::Ai`.
    #[allow(clippy::too_many_arguments)]
    pub async fn shred_expired_subject_by_schedule(
        &self,
        mandate: &ScheduledRetentionMandate,
        officer_verifying_key: &VerifyingKey,
        subject_id: &str,
        signers: Vec<Rkn179Signer>,
        correlation_id: &str,
        now_epoch_secs: i64,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        mandate.verify(&mandate.org_id, officer_verifying_key, now_epoch_secs)?;
        let service_actor_id = "svc_retention_scheduler";
        let service_ctx = PiiVaultAuthzContext {
            org_id: mandate.org_id.clone(),
            actor_id: service_actor_id.to_owned(),
            actor_kind: ActorKind::Service,
            can_read_subject: false,
            can_read_statutory_archive: false,
            can_shred_subject: true,
            human_proof: None,
            now_epoch_secs,
        };
        let attribution = DestructionAuditAttribution::scheduled_service(
            service_actor_id,
            mandate.authorized_by_officer_id.as_str(),
        );
        self.orchestrator()
            .execute(DestructionRequest {
                authz: service_ctx,
                subject_id: subject_id.to_owned(),
                target_slot: DestructionSlot::AllSubjectKeys,
                reason_code: DestructionReasonCode::RetentionExpired,
                signers,
                correlation_id: correlation_id.to_owned(),
                audit_attribution: attribution,
                crash_at: None,
            })
            .await
    }
}
