use super::{PgCommandBus, current_pg_sandbox_mode};
use crate::authority::{ClaimDisasterRecoveryWriterCommand, RuntimeAuthorityGuard};
use crate::licensing::ActivateAxlicInput;
use crate::sync::{
    OfflineOutboxPushItem, assert_offline_push_command_admissible, push_outbox_t14_idempotent,
};
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue};
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{CommandEnvelope, CommandReceipt};
use serde_json::{Value, json};

impl PgCommandBus {
    pub(super) async fn dispatch_special(
        &self,
        ctx: &TenantCtx,
        cmd: &CommandEnvelope,
    ) -> Result<Option<CommandReceipt>, ProblemDetails> {
        if matches!(
            cmd.command_key.as_str(),
            "lic.seat.acquire" | "lic.seat.release" | "lic.seat.evict" | "lic.seat.heartbeat"
        ) {
            let store = self
                .entitlement_store
                .clone()
                .filter(|_| !current_pg_sandbox_mode())
                .ok_or_else(|| {
                    ProblemDetails::from_code("SEAT_LEASE_INVALID", "Live licensing required")
                        .with_status(403)
                })?;
            let context = ctx.clone();
            let command = cmd.clone();
            return self
                .router
                .execute_fenced_write_with_admission(
                    ctx,
                    &self.admission,
                    self.pre_admitted_shared,
                    &ctx.visible_direction_ids,
                    ctx.read_sensitive,
                    move |tx| {
                        let (ctx, cmd, store) = (context.clone(), command.clone(), store.clone());
                        Box::pin(async move {
                            crate::licensing::seat_lease_repo::dispatch(tx, &ctx, &store, cmd)
                                .await
                                .map_err(crate::PgStoreError::LicenseProblem)
                        })
                    },
                )
                .await
                .map(|(receipt, _)| Some(receipt))
                .map_err(|e| e.to_problem_details());
        }
        if aifina_store_sqlite::adapters::scenario::sibling::direction(&cmd.command_key).is_some() {
            let context = ctx.clone();
            let command = cmd.clone();
            return self
                .router
                .execute_fenced_write_with_admission(
                    ctx,
                    &self.admission,
                    self.pre_admitted_shared,
                    &ctx.visible_direction_ids,
                    ctx.read_sensitive,
                    move |tx| {
                        let (ctx, cmd) = (context.clone(), command.clone());
                        Box::pin(async move {
                            crate::licensing::seat_lease_repo::verify_write_admission(tx, &ctx)
                                .await?;
                            crate::adapters::scenario::saga(tx, &ctx, &cmd).await
                        })
                    },
                )
                .await
                .map(|(receipt, _)| Some(receipt))
                .map_err(|e| e.to_problem_details());
        }
        if cmd.command_key == aifina_docs::adapters::hitl::COMMAND {
            return self.confirm(ctx, cmd).await.map(Some);
        }
        if cmd.command_key == "lic.envelope.override" {
            let store = self.entitlement_store.as_ref().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "PgEntitlementStore is required for lic.envelope.override",
                )
                .with_status(503)
            })?;
            let raw_json = ActivateAxlicInput::extract_raw_json(&cmd.payload)?;
            let now_secs = jiff::Timestamp::now().as_second();
            let (diag, idempotent_noop) = store
                .activate_axlic_for_ctx(ctx, &raw_json, now_secs)
                .await?;
            let data = serde_json::to_value(&diag).unwrap_or_else(|_| json!({}));
            return Ok(Some(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 200,
                data,
                idempotency_replayed: idempotent_noop,
            }));
        }

        // Major 7: Offline sync push routed strictly through CommandBus with server-side allowlist!
        if cmd.command_key == "sync.push" {
            if let Some(op_str) = cmd.payload.get("operation").and_then(Value::as_str)
                && matches!(
                    op_str,
                    "FiscalNumbering" | "PostDocument" | "ReverseEntry" | "ClosePeriod"
                )
            {
                return Err(ProblemDetails::from_code(
                    "aifina.sync.offline_authority_required",
                    format!(
                        "operation `{op_str}` requires online server authority and is forbidden via sync push"
                    ),
                ));
            }
            let item: OfflineOutboxPushItem =
                serde_json::from_value(cmd.payload.clone()).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid OfflineOutboxPushItem JSON: {e}"),
                    )
                })?;
            assert_offline_push_command_admissible(&item.command_type)?;
            let route = self
                .router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let _permit = if route.tier_kind == crate::control_plane::PodTierKind::SharedPod
                && !self.pre_admitted_shared
            {
                Some(
                    self.admission
                        .acquire_shared_pod_slot(
                            ctx.org_id.as_str(),
                            crate::token_bucket::HARD_MAX_WAIT_MS_PER_ORG,
                        )
                        .await
                        .map_err(|e| e.to_problem_details())?,
                )
            } else {
                None
            };
            let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
                ctx,
                route.placement_epoch,
                current_pg_sandbox_mode(),
            )
            .map_err(|e| e.to_problem_details())?;
            let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
                .await
                .map_err(|e| e.to_problem_details())?;
            tx.assert_write_admission()
                .await
                .map_err(|e| e.to_problem_details())?;
            crate::licensing::seat_lease_repo::verify_write_admission(&mut tx, ctx)
                .await
                .map_err(|e| e.to_problem_details())?;
            let now_ts = jiff::Timestamp::now();
            let now_ms = now_ts.as_millisecond();
            let now_secs = now_ms / 1000;
            if let Some(ref lic_store) = self.entitlement_store {
                let item_payload = serde_json::from_str(&item.command_payload_jcs)
                    .unwrap_or_else(|_| Value::Object(Default::default()));
                if let Err(err) = lic_store
                    .enforce_command_in_tx(
                        &mut tx,
                        ctx,
                        &item.command_type,
                        &item_payload,
                        now_secs,
                    )
                    .await
                {
                    let _ = tx.rollback().await;
                    if let crate::pool_factory::PgStoreError::LicenseTamperDetected {
                        account_id,
                        scope_key,
                        hwm,
                        reason,
                        problem,
                    } = err
                    {
                        lic_store
                            .persist_tamper_for_org(
                                ctx.org_id.as_str(),
                                &account_id,
                                &scope_key,
                                hwm,
                                &reason,
                                now_secs,
                            )
                            .await;
                        return Err(problem);
                    }
                    return Err(err.to_problem_details());
                }
            }
            let outcome = push_outbox_t14_idempotent(tx, &item, now_secs, now_ms).await?;
            let receipt_id = CommandReceiptId::parse(&outcome.cmd_receipt_id)
                .unwrap_or_else(|_| CommandReceiptId::generate());
            let data = serde_json::to_value(&outcome).unwrap_or_else(|_| json!({}));
            return Ok(Some(CommandReceipt {
                cmd_receipt_id: receipt_id,
                status_code: u16::try_from(outcome.status_code).unwrap_or(200),
                data,
                idempotency_replayed: outcome.replayed,
            }));
        }

        // Major 7: Disaster Recovery writer failover routed strictly through CommandBus!
        if cmd.command_key == "authority.claim_dr_writer" {
            let dr_cmd: ClaimDisasterRecoveryWriterCommand =
                serde_json::from_value(cmd.payload.clone()).map_err(|e| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid ClaimDisasterRecoveryWriterCommand JSON: {e}"),
                    )
                })?;
            let dr_ctx = self.router.authority_dr_context().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "authority anchor/gateway/owner recovery key not configured",
                )
            })?;
            let route = self
                .router
                .resolve(ctx.org_id.as_str())
                .await
                .map_err(|e| e.to_problem_details())?;
            let authority_pool = self
                .router
                .migrator_pool_for_pod(&route.pod_id)
                .or(dr_ctx.authority_pool.clone())
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        "privileged authority/migrator pool not configured for DR promotion",
                    )
                })?;
            let now_ms = jiff::Timestamp::now().as_millisecond();
            let rep = RuntimeAuthorityGuard::claim_disaster_recovery_writer(
                &route.rw_pool,
                &authority_pool,
                ctx,
                route.placement_epoch,
                dr_ctx.anchor.as_ref(),
                dr_ctx.gateway.as_ref(),
                &dr_ctx.owner_recovery_pubkey,
                &dr_cmd,
                now_ms,
            )
            .await
            .map_err(|e| e.to_problem_details())?;
            return Ok(Some(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 200,
                data: json!({
                    "originLineageId": rep.origin_lineage_id,
                    "activeLineageId": rep.active_lineage_id,
                    "promotedWriterEpoch": rep.promoted_writer_epoch.to_string(),
                    "reconciledCount": rep.reconciled_count,
                    "quarantinedCount": rep.quarantined_count,
                }),
                idempotency_replayed: false,
            }));
        }
        Ok(None)
    }
}
