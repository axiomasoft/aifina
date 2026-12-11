use super::{
    Arc, BoxFuture, CpRuntimeAuthorityIssuer, Mutex, PgStoreError, ServerSealFileAnchor,
    SigningKey, VerifiedAuthorityClaims,
};

/// External authority ledger snapshot: `(origin_lineage_id, active_lineage_id, writer_epoch, effect_seq, quarantined)`.
pub type AnchorLedgerSnapshot = (String, String, i64, i64, bool);

/// Unified external authority anchor abstraction (Cloud CP or On-Prem Vault + `seal.jcs`).
pub trait ExternalAuthorityAnchor: Send + Sync {
    /// Reads the authoritative external state for `org_id`.
    fn load_expected_state<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<AnchorLedgerSnapshot>, PgStoreError>>;

    /// Verifies that an unexpired token's claims still match the authoritative writer.
    fn assert_current_writer_authority<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
    ) -> BoxFuture<'a, Result<(), PgStoreError>>;

    /// Conditionally advances `high_water_effect_seq` strictly before external gateway send.
    fn advance_high_water_effect_seq<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
        new_effect_seq: i64,
        hlc: &'a str,
    ) -> BoxFuture<'a, Result<i64, PgStoreError>>;

    /// Promotes a reconciled DR standby node and returns `(promoted_writer_epoch, promoted_effect_seq, origin_lineage_id)`.
    fn promote_dr_writer<'a>(
        &'a self,
        org_id: &'a str,
        expected_writer_epoch: i64,
        new_active_lineage_id: &'a str,
        reconciled_effect_seq: i64,
        hlc: &'a str,
    ) -> BoxFuture<'a, Result<(i64, i64, String), PgStoreError>>;
}

impl ExternalAuthorityAnchor for CpRuntimeAuthorityIssuer {
    fn load_expected_state<'a>(
        &'a self,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<AnchorLedgerSnapshot>, PgStoreError>> {
        Box::pin(async move {
            Ok(self.load_ledger(org_id).await?.map(|s| {
                (
                    s.origin_lineage_id,
                    s.active_writer_lineage_id,
                    s.expected_writer_epoch,
                    s.high_water_effect_seq,
                    s.fenced_pitr_quarantine,
                )
            }))
        })
    }

    fn assert_current_writer_authority<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
    ) -> BoxFuture<'a, Result<(), PgStoreError>> {
        Box::pin(async move { Self::assert_current_writer_authority(self, claims).await })
    }

    fn advance_high_water_effect_seq<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
        new_effect_seq: i64,
        hlc: &'a str,
    ) -> BoxFuture<'a, Result<i64, PgStoreError>> {
        Box::pin(async move {
            Self::advance_high_water_effect_seq(
                self,
                &claims.org_id,
                claims.placement_epoch,
                claims.expected_writer_epoch,
                &claims.lineage_id,
                new_effect_seq,
                hlc,
            )
            .await
        })
    }

    fn promote_dr_writer<'a>(
        &'a self,
        org_id: &'a str,
        expected_writer_epoch: i64,
        new_active_lineage_id: &'a str,
        reconciled_effect_seq: i64,
        hlc: &'a str,
    ) -> BoxFuture<'a, Result<(i64, i64, String), PgStoreError>> {
        Box::pin(async move {
            Self::promote_dr_writer(
                self,
                org_id,
                expected_writer_epoch,
                new_active_lineage_id,
                reconciled_effect_seq,
                hlc,
            )
            .await
        })
    }
}

/// Thread-safe On-Prem external anchor adapter combining `ServerSealFileAnchor` and its signing key.
pub struct OnPremSealAnchorAdapter {
    inner: Arc<Mutex<ServerSealFileAnchor>>,
    signing_key: SigningKey,
}

impl OnPremSealAnchorAdapter {
    /// Wraps a [`ServerSealFileAnchor`] with its Ed25519 signing key.
    #[must_use]
    pub fn new(anchor: ServerSealFileAnchor, signing_key: SigningKey) -> Self {
        Self {
            inner: Arc::new(Mutex::new(anchor)),
            signing_key,
        }
    }
}

impl ExternalAuthorityAnchor for OnPremSealAnchorAdapter {
    fn load_expected_state<'a>(
        &'a self,
        _org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<AnchorLedgerSnapshot>, PgStoreError>> {
        Box::pin(async move {
            let mut guard = self.inner.lock().await;
            let inconsistent = guard.assert_active_and_consistent().is_err();
            let s = guard.seal();
            Ok(Some((
                s.origin_lineage_id.clone(),
                s.active_lineage_id.clone(),
                i64::try_from(s.expected_writer_epoch).unwrap_or(i64::MAX),
                i64::try_from(s.high_water_effect_seq).unwrap_or(i64::MAX),
                inconsistent,
            )))
        })
    }

    fn assert_current_writer_authority<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
    ) -> BoxFuture<'a, Result<(), PgStoreError>> {
        Box::pin(async move {
            let mut guard = self.inner.lock().await;
            guard
                .assert_active_and_consistent()
                .map_err(|e| PgStoreError::AuthorityFenced(e.to_string()))?;
            let s = guard.seal();
            // A negative claimed epoch never matches; `as u64` would wrap it.
            if s.active_lineage_id != claims.lineage_id
                || !u64::try_from(claims.expected_writer_epoch)
                    .is_ok_and(|epoch| epoch == s.expected_writer_epoch)
            {
                return Err(PgStoreError::WriterSuperseded(format!(
                    "WRITER_SUPERSEDED_BY_RECOVERY: token=({}, {}) != seal=({}, {})",
                    claims.lineage_id,
                    claims.expected_writer_epoch,
                    s.active_lineage_id,
                    s.expected_writer_epoch
                )));
            }
            Ok(())
        })
    }

    fn advance_high_water_effect_seq<'a>(
        &'a self,
        claims: &'a VerifiedAuthorityClaims,
        new_effect_seq: i64,
        _hlc: &'a str,
    ) -> BoxFuture<'a, Result<i64, PgStoreError>> {
        Box::pin(async move {
            let mut guard = self.inner.lock().await;
            let s = guard.seal().clone();
            // A negative claimed epoch never matches; `as u64` would wrap it.
            if s.active_lineage_id != claims.lineage_id
                || !u64::try_from(claims.expected_writer_epoch)
                    .is_ok_and(|epoch| epoch == s.expected_writer_epoch)
            {
                return Err(PgStoreError::WriterSuperseded(
                    "WRITER_SUPERSEDED_BY_RECOVERY".to_owned(),
                ));
            }
            let seq_u64 = u64::try_from(new_effect_seq)
                .map_err(|_| PgStoreError::Backend("negative effect_seq".to_owned()))?;
            guard
                .advance_high_water_effect_seq(seq_u64, &self.signing_key)
                .map_err(|e| PgStoreError::AuthorityFenced(e.to_string()))?;
            Ok(new_effect_seq)
        })
    }

    fn promote_dr_writer<'a>(
        &'a self,
        _org_id: &'a str,
        _expected_writer_epoch: i64,
        new_active_lineage_id: &'a str,
        reconciled_effect_seq: i64,
        _hlc: &'a str,
    ) -> BoxFuture<'a, Result<(i64, i64, String), PgStoreError>> {
        Box::pin(async move {
            let mut guard = self.inner.lock().await;
            let seq_u64 = u64::try_from(reconciled_effect_seq.max(0)).unwrap_or(0);
            let (epoch, origin) = guard
                .promote_writer(new_active_lineage_id.to_owned(), seq_u64, &self.signing_key)
                .map_err(|e| PgStoreError::AuthorityFenced(e.to_string()))?;
            let epoch_i64 = i64::try_from(epoch).unwrap_or(i64::MAX);
            let hw = i64::try_from(guard.seal().high_water_effect_seq).unwrap_or(i64::MAX);
            Ok((epoch_i64, hw, origin))
        })
    }
}
