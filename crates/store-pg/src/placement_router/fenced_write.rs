use super::{
    BoxFuture, HARD_MAX_WAIT_MS_PER_ORG, PerOrgTokenBucket, PgStoreError, PlacementRouter,
    PodTierKind, TenantCtx, TenantPrologueCtx, TenantTx, begin_write_tx,
    capture_post_commit_wal_lsn, normalize_pg19_wal_lsn, record_cmd_receipt_wal_lsn_pg19,
};

impl PlacementRouter {
    /// Executes a write operation inside a fenced [`TenantTx`]:
    /// 1. Resolves route via L1 hint (fails closed if unavailable/fenced -> 0 writes).
    /// 2. Acquires `PerOrgTokenBucket` permit on `SHARED_POD` (including on retry when a stale
    ///    `DEDICATED_DB` route reloads onto a `SHARED_POD`!).
    /// 3. Runs `TenantTx` (1-RTT 8-GUC + `assert_write_admission` with `FOR SHARE` + shared org lock).
    /// 4. On `55000 AXIOMA_PLACEMENT_FENCED`, rolls back, invalidates L1, reloads from CP, and
    ///    retries once if reloaded route is `ACTIVE` (or fails closed with 0 writes).
    /// 5. Captures post-commit normalized WAL watermark via `axioma.wal_insert_end_lsn()` strictly
    ///    AFTER commit. If LSN capture fails, invalidates the org watermark to force primary reads
    ///    and propagates `Err` (never swallows errors or returns a stale LSN!).
    pub async fn execute_fenced_write<T, F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        visible_direction_ids: &str,
        read_sensitive: bool,
        op: F,
    ) -> Result<(T, String), PgStoreError>
    where
        F: for<'tx, 'conn> FnMut(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        self.execute_fenced_write_with_admission(
            ctx,
            admission,
            false,
            visible_direction_ids,
            read_sensitive,
            op,
        )
        .await
    }

    /// Executes a fenced [`TenantTx`] write where the caller may ALREADY hold a Shared-Pod
    /// [`PerOrgTokenBucket`] permit (`already_holds_shared_permit = true`), while still
    /// guaranteeing that if a request initially admitted on a `DEDICATED_DB` (`false`) retries
    /// onto a `SHARED_POD`, a permit is acquired from `admission` before touching PG.
    pub async fn execute_fenced_write_with_admission<T, F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        visible_direction_ids: &str,
        read_sensitive: bool,
        mut op: F,
    ) -> Result<(T, String), PgStoreError>
    where
        F: for<'tx, 'conn> FnMut(
            &'tx mut TenantTx<'conn>,
        ) -> BoxFuture<'tx, Result<T, PgStoreError>>,
    {
        let org_id = ctx.org_id.as_str();
        let mut route = self.resolve(org_id).await?;

        for attempt in 0..2u8 {
            let _permit =
                if route.tier_kind == PodTierKind::SharedPod && !already_holds_shared_permit {
                    Some(
                        admission
                            .acquire_shared_pod_slot(org_id, HARD_MAX_WAIT_MS_PER_ORG)
                            .await?,
                    )
                } else {
                    None
                };

            let prologue = TenantPrologueCtx::from_tenant_ctx(
                ctx,
                route.placement_epoch,
                visible_direction_ids,
                read_sensitive,
                crate::cqrs_adapters::current_pg_sandbox_mode(),
            )?;

            let rw_pool = route.rw_pool.clone();
            match begin_write_tx(&rw_pool, &prologue).await {
                Ok(mut tx) => match op(&mut tx).await {
                    Ok(value) => {
                        let pre_commit_locks = if let Some(guard) =
                            crate::cqrs_adapters::current_pg_pre_commit_guard()
                        {
                            match guard().await {
                                Ok(locks) => locks,
                                Err(err) => {
                                    let _ = tx.rollback().await;
                                    return Err(err);
                                }
                            }
                        } else {
                            Vec::new()
                        };
                        let commit_res = tx.commit().await;
                        for lock_tx in pre_commit_locks {
                            let _ = lock_tx.commit().await;
                        }
                        match commit_res {
                            Ok(()) => match capture_post_commit_wal_lsn(&rw_pool).await {
                                Ok(lsn) => {
                                    let norm = normalize_pg19_wal_lsn(&lsn).unwrap_or(lsn);
                                    self.record_post_commit_lsn(org_id, &norm);
                                    return Ok((value, norm));
                                }
                                Err(err) => {
                                    self.mark_watermark_force_primary(org_id);
                                    return Err(PgStoreError::Backend(format!(
                                        "post-commit WAL LSN capture failed for org `{org_id}` (reads forced to primary): {err}"
                                    )));
                                }
                            },
                            Err(PgStoreError::PlacementFenced(_)) if attempt == 0 => {
                                route = self.invalidate_and_reload(org_id).await?;
                                if !self.is_route_boot_verified(
                                    org_id,
                                    &route.pod_id,
                                    route.placement_epoch,
                                ) {
                                    return Err(PgStoreError::PlacementFenced(format!(
                                        "reloaded route ({org_id}, {}, epoch={}) requires fresh external-anchor verification",
                                        route.pod_id, route.placement_epoch
                                    )));
                                }
                                continue;
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    Err(PgStoreError::PlacementFenced(_)) if attempt == 0 => {
                        let _ = tx.rollback().await;
                        route = self.invalidate_and_reload(org_id).await?;
                        if !self.is_route_boot_verified(
                            org_id,
                            &route.pod_id,
                            route.placement_epoch,
                        ) {
                            return Err(PgStoreError::PlacementFenced(format!(
                                "reloaded route ({org_id}, {}, epoch={}) requires fresh external-anchor verification",
                                route.pod_id, route.placement_epoch
                            )));
                        }
                        continue;
                    }
                    Err(err) => {
                        let _ = tx.rollback().await;
                        return Err(err);
                    }
                },
                Err(PgStoreError::PlacementFenced(_)) if attempt == 0 => {
                    route = self.invalidate_and_reload(org_id).await?;
                    if !self.is_route_boot_verified(org_id, &route.pod_id, route.placement_epoch) {
                        return Err(PgStoreError::PlacementFenced(format!(
                            "reloaded route ({org_id}, {}, epoch={}) requires fresh external-anchor verification",
                            route.pod_id, route.placement_epoch
                        )));
                    }
                    continue;
                }
                Err(err) => return Err(err),
            }
        }

        Err(PgStoreError::PlacementFenced(format!(
            "org `{org_id}` remained fenced after control-plane reload"
        )))
    }

    /// Best-effort persistence of a verified post-commit WAL LSN onto an already-`COMPLETED`
    /// `cmd_receipt` row so future peer replays can return the exact watermark in 1 read.
    pub async fn persist_cmd_receipt_wal_lsn_best_effort(
        &self,
        ctx: &TenantCtx,
        idempotency_key: &str,
        wal_lsn: &str,
    ) {
        let Some(norm) = normalize_pg19_wal_lsn(wal_lsn) else {
            return;
        };
        let org_id = ctx.org_id.as_str();
        let Ok(route) = self.resolve(org_id).await else {
            return;
        };
        if self.sqlite_pod_for(&route.pod_id).is_some() {
            return;
        }
        let Ok(prologue) = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            crate::cqrs_adapters::current_pg_sandbox_mode(),
        ) else {
            return;
        };
        if let Ok(mut tx) = begin_write_tx(&route.rw_pool, &prologue).await {
            if record_cmd_receipt_wal_lsn_pg19(tx.conn(), org_id, idempotency_key, &norm)
                .await
                .is_ok()
            {
                let _ = tx.commit().await;
            } else {
                let _ = tx.rollback().await;
            }
        }
    }
}
