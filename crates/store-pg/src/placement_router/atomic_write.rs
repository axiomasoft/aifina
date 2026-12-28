use super::{
    BoxFuture, Ordering, OutboxEvent, PerOrgTokenBucket, PgStoreError, PlacementRouter,
    SyncChangelogDraft, TenantCtx, TenantTx, complete_cmd_receipt_cas_pg19,
    complete_sqlite_atomic_write_tx2, enqueue_outbox_event_on_conn,
};

impl PlacementRouter {
    // Direct commands and HTTP TX2 share the production delta feed. Overlay
    // receipts stay on the branch, outside the live organization sequence.
    pub(crate) fn stage_receipt(tx: &mut TenantTx<'_>, id: &str, event: OutboxEvent) {
        if !tx.prologue().ctx.sandbox {
            tx.stage_sync_change(
                SyncChangelogDraft {
                    entity_table: "cmd_receipt".to_owned(),
                    id: id.into(),
                    op_kind: "UPSERT".to_owned(),
                    row_version: 1,
                    payload_jcs: event.payload_jcs,
                },
                event.occurred_at_utc_ms,
            );
        }
    }

    /// Executes Barrier 9 **atomic TX2 co-commit** in a SINGLE PostgreSQL transaction:
    /// 1. Acquires fenced `TenantTx` (8-GUC from verified `TenantCtx`, `FOR SHARE` on
    ///    `core_organization`, shared org advisory lock, `assert_write_admission`).
    /// 2. Runs optional pre-commit `tx_hook` inside the open PG transaction.
    /// 3. Inserts `sys_outbox` event (`enqueue_outbox_event_on_conn`).
    /// 4. Completes `cmd_receipt` via `lease_token` CAS (`complete_cmd_receipt_cas_pg19`).
    ///    If `lease_token` was stolen (`rowcount == 0`), rolls back the entire transaction so
    ///    ZERO outbox events are committed!
    /// 5. Commits atomically and captures post-commit WAL LSN strictly after `COMMIT`.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_atomic_idempotent_write<F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
        status_code: i32,
        result_jcs: &str,
        outbox_event: OutboxEvent,
        tx_hook: F,
    ) -> Result<(String, String), PgStoreError>
    where
        F: for<'tx, 'conn> Fn(&'tx mut TenantTx<'conn>) -> BoxFuture<'tx, Result<(), PgStoreError>>
            + Send
            + Sync
            + 'static,
    {
        self.execute_atomic_idempotent_write_with_result(
            ctx,
            admission,
            already_holds_shared_permit,
            idempotency_key,
            lease_token,
            status_code,
            result_jcs,
            outbox_event,
            move |tx| {
                let fut = tx_hook(tx);
                Box::pin(async move {
                    fut.await?;
                    Ok(None)
                })
            },
        )
        .await
        .map(|(id, lsn, _)| (id, lsn))
    }

    /// Finalize the HTTP receipt with a result produced inside its business transaction.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_atomic_idempotent_write_with_result<F>(
        &self,
        ctx: &TenantCtx,
        admission: &PerOrgTokenBucket,
        already_holds_shared_permit: bool,
        idempotency_key: &str,
        lease_token: &str,
        status_code: i32,
        result_jcs: &str,
        outbox_event: OutboxEvent,
        tx_hook: F,
    ) -> Result<(String, String, String), PgStoreError>
    where
        F: for<'tx, 'conn> Fn(
                &'tx mut TenantTx<'conn>,
            ) -> BoxFuture<'tx, Result<Option<String>, PgStoreError>>
            + Send
            + Sync
            + 'static,
    {
        let org_id = ctx.org_id.as_str().to_owned();
        let route = self.resolve(&org_id).await?;
        if let Some((db_path, dek)) = self.sqlite_pod_for(&route.pod_id) {
            if crate::adapters::metadata::command_ability(
                &outbox_event.topic,
                crate::current_pg_sandbox_mode(),
            )
            .is_some()
            {
                return Err(PgStoreError::PlacementFenced(
                    "Metadata HTTP writes require the admitted PostgreSQL transaction or the local authority host".into(),
                ));
            }
            match complete_sqlite_atomic_write_tx2(
                db_path,
                dek.as_ref(),
                org_id.clone(),
                idempotency_key.to_owned(),
                lease_token.to_owned(),
                status_code,
                result_jcs.to_owned(),
                outbox_event.clone(),
                ctx.clone(),
            )
            .await
            {
                Ok(receipt_id) => return Ok((receipt_id, "0/0".to_owned(), result_jcs.to_owned())),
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
                    // CP already moved org to a verified PG target pod; fall through to PG TX2.
                }
                Err(err) => return Err(err),
            }
        }
        let key = idempotency_key.to_owned();
        let tok = lease_token.to_owned();
        let res_jcs = result_jcs.to_owned();
        let hook_arc = std::sync::Arc::new(tx_hook);

        let ((receipt_id, response), post_lsn) = self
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
                    let r = res_jcs.clone();
                    let ev = outbox_event.clone();
                    let hook = std::sync::Arc::clone(&hook_arc);
                    Box::pin(async move {
                        let r = hook(tx).await?.unwrap_or(r);
                        let (status_code, r) =
                            crate::adapters::tax::response(&ev.topic, status_code, r)?;
                        enqueue_outbox_event_on_conn(tx.conn(), &ev).await?;
                        let receipt_id =
                            complete_cmd_receipt_cas_pg19(tx.conn(), &org, &k, &t, status_code, &r)
                                .await?;
                        Self::stage_receipt(tx, &receipt_id, ev);
                        Ok((receipt_id, r))
                    })
                },
            )
            .await?;
        self.persist_cmd_receipt_wal_lsn_best_effort(ctx, idempotency_key, &post_lsn)
            .await;
        Ok((receipt_id, post_lsn, response))
    }
}
