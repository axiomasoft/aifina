use super::{
    ClaimReceiptPg19Outcome, HARD_MAX_WAIT_MS_PER_ORG, IdempotentClaimOutcome, Ordering,
    PerOrgTokenBucket, PgStoreError, PlacementRouter, PodTierKind, TenantCtx, TenantPrologueCtx,
    begin_commit_cmd_receipt_pg19, begin_read_tx, begin_write_tx, capture_post_commit_wal_lsn,
    claim_idempotency_lease_pg19, claim_sqlite_cmd_receipt_tx1, complete_cmd_receipt_cas_pg19,
    mark_cmd_receipt_ambiguous_pg19, normalize_pg19_wal_lsn, probe_cmd_receipt_pg19,
    probe_sqlite_cmd_receipt, release_cmd_receipt_lease_pg19, release_sqlite_cmd_receipt_lease,
};

impl PlacementRouter {
    /// Barrier 6 read-only PG `cmd_receipt` probe on the primary RW pool (zero stale misses).
    ///
    /// For any `COMPLETED` receipt, guarantees a usable normalized `commit_wal_lsn >= L_commit`
    /// and advances this router's watermark monotonically (capturing a fresh primary LSN if the
    /// original writer failed post-commit LSN capture, or failing closed + forcing primary reads
    /// if LSN capture is currently unavailable).
    pub async fn probe_idempotency_receipt(
        &self,
        ctx: &TenantCtx,
        idempotency_key: &str,
        payload_sha256: &str,
    ) -> Result<Option<ClaimReceiptPg19Outcome>, PgStoreError> {
        let org_id = ctx.org_id.as_str();
        let route = self.resolve(org_id).await?;
        if let Some((db_path, dek)) = self.sqlite_pod_for(&route.pod_id) {
            return probe_sqlite_cmd_receipt(
                db_path,
                dek,
                org_id.to_owned(),
                idempotency_key.to_owned(),
                payload_sha256.to_owned(),
            )
            .await;
        }
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            crate::cqrs_adapters::current_pg_sandbox_mode(),
        )?;
        let mut tx = begin_read_tx(&route.rw_pool, &prologue).await?;
        let res = probe_cmd_receipt_pg19(tx.conn(), org_id, idempotency_key, payload_sha256).await;
        let outcome = match res {
            Ok(outcome) => {
                tx.commit().await?;
                outcome
            }
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(err);
            }
        };

        let Some(mut rec) = outcome else {
            return Ok(None);
        };

        if rec.status == "COMPLETED" {
            if let Some(norm) = rec
                .commit_wal_lsn
                .as_deref()
                .and_then(normalize_pg19_wal_lsn)
            {
                self.record_post_commit_lsn(org_id, &norm);
                rec.commit_wal_lsn = Some(norm);
            } else {
                // Receipt committed on primary BEFORE this read snapshot; any primary WAL LSN
                // captured right now is mathematically guaranteed >= L_commit.
                match capture_post_commit_wal_lsn(&route.rw_pool).await {
                    Ok(lsn) => {
                        let norm = normalize_pg19_wal_lsn(&lsn).unwrap_or(lsn);
                        self.record_post_commit_lsn(org_id, &norm);
                        rec.commit_wal_lsn = Some(norm);
                    }
                    Err(err) => {
                        self.mark_watermark_force_primary(org_id);
                        return Err(PgStoreError::Backend(format!(
                            "replay post-commit WAL LSN capture failed for org `{org_id}` (reads forced to primary): {err}"
                        )));
                    }
                }
            }
        }

        Ok(Some(rec))
    }

    /// Barrier 8 TX1 PG 19 T14 `cmd_receipt` claim / expired-lease takeover.
    #[allow(clippy::too_many_arguments)]
    pub async fn claim_idempotency_lease_tx1(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        command_type: &str,
        idempotency_key: &str,
        payload_sha256: &str,
        now_epoch_secs: i64,
        lease_ttl_secs: i64,
    ) -> Result<IdempotentClaimOutcome, PgStoreError> {
        let org_id = ctx.org_id.as_str().to_owned();
        let route = self.resolve(&org_id).await?;
        if let Some((db_path, dek)) = self.sqlite_pod_for(&route.pod_id) {
            match claim_sqlite_cmd_receipt_tx1(
                db_path,
                dek.as_ref(),
                org_id.clone(),
                command_type.to_owned(),
                idempotency_key.to_owned(),
                payload_sha256.to_owned(),
                now_epoch_secs,
                lease_ttl_secs,
            )
            .await
            {
                Ok(outcome) => return Ok(outcome),
                Err(PgStoreError::PlacementFenced(reason)) => {
                    self.sqlite_fenced_write_rejections
                        .fetch_add(1, Ordering::Relaxed);
                    let reloaded = self.invalidate_and_reload(&org_id).await?;
                    if self.sqlite_pod_for(&reloaded.pod_id).is_some()
                        || !self.is_route_boot_verified(
                            &org_id,
                            &reloaded.pod_id,
                            reloaded.placement_epoch,
                        )
                    {
                        return Err(PgStoreError::PlacementFenced(reason));
                    }
                    // CP already moved org to a verified PG target pod; fall through to PG TX1.
                }
                Err(err) => return Err(err),
            }
        }
        let cmd_t = command_type.to_owned();
        let key = idempotency_key.to_owned();
        let hash = payload_sha256.to_owned();
        let (mut outcome, post_lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let ct = cmd_t.clone();
                    let k = key.clone();
                    let h = hash.clone();
                    Box::pin(async move {
                        claim_idempotency_lease_pg19(
                            tx.conn(),
                            &org,
                            &ct,
                            &k,
                            &h,
                            now_epoch_secs,
                            lease_ttl_secs,
                        )
                        .await
                    })
                },
            )
            .await?;

        if let IdempotentClaimOutcome::AlreadyCompleted {
            ref mut commit_wal_lsn,
            ..
        } = outcome
        {
            let resolved = commit_wal_lsn
                .as_deref()
                .and_then(normalize_pg19_wal_lsn)
                .unwrap_or(post_lsn);
            self.record_post_commit_lsn(ctx.org_id.as_str(), &resolved);
            *commit_wal_lsn = Some(resolved);
        }
        Ok(outcome)
    }

    /// Releases an `IN_PROGRESS` TX1 lease on pre-dispatch failure in PostgreSQL `cmd_receipt`.
    pub async fn release_idempotency_lease_tx1(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
    ) -> Result<bool, PgStoreError> {
        let org_id = ctx.org_id.as_str();
        let route = self.resolve(org_id).await?;
        if let Some((db_path, dek)) = self.sqlite_pod_for(&route.pod_id) {
            return release_sqlite_cmd_receipt_lease(
                db_path,
                dek.as_ref(),
                org_id.to_owned(),
                idempotency_key.to_owned(),
                lease_token.to_owned(),
            )
            .await;
        }
        let _permit = if route.tier_kind == PodTierKind::SharedPod && !already_holds_shared_permit {
            Some(
                admission
                    .acquire_shared_pod_slot(org_id, HARD_MAX_WAIT_MS_PER_ORG)
                    .await?,
            )
        } else {
            None
        };
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            crate::cqrs_adapters::current_pg_sandbox_mode(),
        )?;
        let mut tx = begin_write_tx(&route.rw_pool, &prologue).await?;
        match release_cmd_receipt_lease_pg19(tx.conn(), org_id, idempotency_key, lease_token).await
        {
            Ok(released) => {
                tx.commit().await?;
                Ok(released)
            }
            Err(err) => {
                let _ = tx.rollback().await;
                Err(err)
            }
        }
    }

    /// Acquires exclusive `COMMITTING` status in PostgreSQL `cmd_receipt` before external
    /// side-effecting custody writes (streaming artifacts).
    pub async fn begin_commit_idempotency_tx2(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
    ) -> Result<String, PgStoreError> {
        let org_id = ctx.org_id.as_str().to_owned();
        let key = idempotency_key.to_owned();
        let tok = lease_token.to_owned();
        let (id, _lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let k = key.clone();
                    let t = tok.clone();
                    Box::pin(
                        async move { begin_commit_cmd_receipt_pg19(tx.conn(), &org, &k, &t).await },
                    )
                },
            )
            .await?;
        Ok(id)
    }

    /// Completes `cmd_receipt` CAS (`COMPLETED`) in PostgreSQL (for streaming artifact descriptors).
    #[allow(clippy::too_many_arguments)]
    pub async fn complete_idempotency_tx2_cas(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
        status_code: i32,
        result_jcs: &str,
    ) -> Result<(String, String), PgStoreError> {
        let org_id = ctx.org_id.as_str().to_owned();
        let key = idempotency_key.to_owned();
        let tok = lease_token.to_owned();
        let res = result_jcs.to_owned();
        let (receipt_id, post_lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let k = key.clone();
                    let t = tok.clone();
                    let r = res.clone();
                    Box::pin(async move {
                        complete_cmd_receipt_cas_pg19(tx.conn(), &org, &k, &t, status_code, &r)
                            .await
                    })
                },
            )
            .await?;
        self.persist_cmd_receipt_wal_lsn_best_effort(ctx, idempotency_key, &post_lsn)
            .await;
        Ok((receipt_id, post_lsn))
    }

    /// Marks an `IN_PROGRESS`/`COMMITTING` PG `cmd_receipt` as non-stealable `AMBIGUOUS`.
    pub async fn mark_idempotency_ambiguous(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
    ) -> Result<bool, PgStoreError> {
        let org_id = ctx.org_id.as_str().to_owned();
        let key = idempotency_key.to_owned();
        let tok = lease_token.to_owned();
        let (marked, _lsn) = self
            .execute_fenced_write_with_admission(
                ctx,
                admission,
                already_holds_shared_permit,
                ctx.visible_direction_ids.as_str(),
                ctx.read_sensitive,
                move |tx| {
                    let org = org_id.clone();
                    let k = key.clone();
                    let t = tok.clone();
                    Box::pin(async move {
                        mark_cmd_receipt_ambiguous_pg19(tx.conn(), &org, &k, &t).await
                    })
                },
            )
            .await?;
        Ok(marked)
    }
}
