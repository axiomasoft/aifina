use super::{
    EXTRA_PG_TX_HOOK, HTTP_TX2_BRIDGE, PgCommandBus,
    authority::enforce_command_bus_art86_barriers,
    current_pg_sandbox_mode,
    mutation::{MutationReceipt, TxCommand},
};
use crate::outbox::{
    IdempotentClaimOutcome, claim_idempotency_lease_pg19, complete_cmd_receipt_cas_pg19,
    enqueue_outbox_event_on_conn,
};
use crate::pool_factory::PgStoreError;
use crate::sync::SyncChangelogDraft;
use aifina_core::{
    CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, OutboxEvent};
use aifina_store_sqlite::adapters::metadata::pre_enrich;
use serde_json::{Value, json};
use std::sync::Arc;

impl CommandBus for PgCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(pre_enrich::scoped(async move {
            aifina_store_sqlite::adapters::sibling::admit_unsigned_command(&cmd.command_key)?;
            crate::adapters::finbridge::authorize(ctx, &cmd.command_key)?;
            use aifina_store_sqlite::adapters::agent_events;
            use aifina_store_sqlite::adapters::{legal_evidence, scenario};
            if let Some(ability) = legal_evidence::command_ability(&cmd.command_key) {
                if current_pg_sandbox_mode() {
                    return Err(aifina_store_sqlite::adapters::hitl::denied());
                }
                aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false)?;
            }
            if scenario::command(&cmd.command_key) {
                if current_pg_sandbox_mode() {
                    return Err(aifina_store_sqlite::adapters::hitl::denied());
                }
                aifina_tax::adapters::dispatch::authorize(
                    ctx,
                    scenario::ability(&cmd.command_key),
                    false,
                )?;
            }
            if cmd.command_key == aifina_store_sqlite::adapters::assistant_metering::WRITE {
                aifina_store_sqlite::adapters::assistant_metering::authorize()?;
            }
            if cmd.command_key == agent_events::RECORD {
                agent_events::Evidence::current(|_| ())?;
            }
            crate::adapters::ru_tks::approval::check(
                &cmd.command_key,
                ctx,
                &cmd.payload,
                jiff::Timestamp::now().as_second(),
            )?;
            if aifina_migration::opening::command(&cmd.command_key) {
                aifina_migration::opening::admit(ctx, &cmd.command_key, false)?;
                if current_pg_sandbox_mode() {
                    return Err(ProblemDetails::from_code(
                        "aifina.authz.access_denied",
                        "migration requires live organization",
                    )
                    .with_status(403));
                }
            }
            aifina_store_sqlite::engines::check_register_scope(ctx, &cmd.command_key)?;
            let tax_ability = crate::adapters::tax::command_ability(&cmd.command_key)
                .or((cmd.command_key == "coa.profile.bootstrap").then_some("ledger.coa.manage"))
                .or_else(|| crate::adapters::ru_vat::command_ability(&cmd.command_key))
                .or_else(|| crate::adapters::ru_regimes::command_ability(&cmd.command_key));
            if let Some(ability) = tax_ability {
                aifina_tax::adapters::dispatch::authorize(ctx, Some(ability), false)?;
            }
            if matches!(
                cmd.command_key.as_str(),
                "studio.schema.preview" | "studio.schema.publish" | "studio.schema.rollback"
            ) {
                let sandbox = current_pg_sandbox_mode();
                aifina_store_sqlite::adapters::metadata::studio_revision::authorize_write(
                    ctx, sandbox, false,
                )?;
                aifina_studio::application::overlay_sandbox::RevisionCommand::parse(
                    &cmd.command_key,
                    &cmd.payload,
                    sandbox,
                )?;
            }
            // Non-disableable Art. 86 NK RF (`SOD-08` cross-INN batch signing ban +
            // `ClientDirectEgressPolicy` + live `cp_partner_client_grant` MChD 003 check)
            // enforced directly at the CommandBus boundary regardless of caller transport!
            enforce_command_bus_art86_barriers(ctx, &cmd, &self.router).await?;

            aifina_store_sqlite::engines::ukep::admit(
                ctx,
                &cmd.command_key,
                &cmd.payload,
                jiff::Timestamp::now().as_millisecond(),
            )?;
            if let Some(receipt) = self.dispatch_special(ctx, &cmd).await? {
                return Ok(receipt);
            }
            let migration = if cmd.command_key == aifina_migration::ingest::staging::INGEST {
                aifina_migration::ingest::staging::authorize(ctx, false)?;
                if current_pg_sandbox_mode() {
                    return Err(ProblemDetails::from_code(
                        "aifina.authz.access_denied",
                        "migration requires live organization",
                    )
                    .with_status(403));
                }
                let custody =
                    crate::PgFileCustody::new(self.router.clone(), self.admission.clone());
                let original = canonicalize_jcs_string(&cmd.payload)
                    .map_err(aifina_tax::adapters::storage::failure)?;
                Some(
                    crate::with_pg_custody_context(
                        ctx.clone(),
                        self.pre_admitted_shared,
                        aifina_parser_worker::migration_ingest::prepare(&custody, ctx, &original),
                    )
                    .await?,
                )
            } else {
                None
            };
            let payload_jcs = canonicalize_jcs_string(&cmd.payload).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("failed to canonicalize command payload as RFC 8785 JCS: {e}"),
                )
            })?;
            let fingerprint_val = json!({
                "commandKey": &cmd.command_key,
                "orgId": ctx.org_id.as_str(),
                "payload": &cmd.payload,
            });
            let payload_sha256 = jcs_sha256_hex(&fingerprint_val).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("failed to hash command payload as RFC 8785 JCS: {e}"),
                )
            })?;

            let now_ts = jiff::Timestamp::now();
            let now_ms = now_ts.as_millisecond();
            let now_secs = now_ts.as_second();
            let org_id = ctx.org_id.as_str().to_owned();
            if !current_pg_sandbox_mode() {
                pre_enrich::prepare(
                    ctx,
                    false,
                    &cmd.command_key,
                    &cmd.idempotency_key,
                    &cmd.payload,
                )
                .await?;
            }
            let (safe_event_jcs, dispatch_payload) =
                crate::adapters::month_close::prepare_command_before_tx(
                    &self.router,
                    self.payroll_handler.as_deref(),
                    self.entitlement_store.as_deref(),
                    ctx,
                    &cmd.command_key,
                    &cmd.idempotency_key,
                    &cmd.payload,
                    &payload_jcs,
                    now_ms,
                )
                .await?;
            let dispatch_payload = if cmd.command_key == aifina_store_sqlite::engines::ocr::INTAKE {
                use aifina_store_sqlite::engines::ocr;
                let custody =
                    crate::PgFileCustody::new(self.router.clone(), self.admission.clone());
                let root = ocr::receipt_root()?;
                let facts = crate::with_pg_custody_context(
                    ctx.clone(),
                    self.pre_admitted_shared,
                    ocr::prepare(&custody, &root, ctx, &payload_jcs),
                )
                .await?;
                serde_json::to_value(facts).map_err(aifina_tax::adapters::storage::failure)?
            } else {
                dispatch_payload
            };
            let bfo = if cmd.command_key == aifina_store_sqlite::engines::bfo::GENERATE {
                if current_pg_sandbox_mode() {
                    return Err(ProblemDetails::from_code(
                        "aifina.authz.access_denied",
                        "annual statements require a live organization",
                    )
                    .with_status(403));
                }
                let read = super::PgSemanticQuery::new(self.router.clone());
                let custody =
                    crate::PgFileCustody::new(self.router.clone(), self.admission.clone());
                Some(Arc::new(
                    crate::with_pg_custody_context(
                        ctx.clone(),
                        self.pre_admitted_shared,
                        aifina_store_sqlite::engines::bfo::prepare(
                            &read,
                            &custody,
                            ctx,
                            &payload_jcs,
                        ),
                    )
                    .await?,
                ))
            } else {
                None
            };
            let diligence = if cmd.command_key == legal_evidence::REFRESH {
                let read = super::PgSemanticQuery::new(self.router.clone());
                let custody =
                    crate::PgFileCustody::new(self.router.clone(), self.admission.clone());
                crate::with_pg_custody_context(
                    ctx.clone(),
                    self.pre_admitted_shared,
                    legal_evidence::prepare(
                        &read,
                        &custody,
                        ctx,
                        &cmd,
                        &cmd.payload,
                        || {
                            self.registry.clone().ok_or_else(|| {
                                ProblemDetails::from_code(
                                    "aifina.infra.upstream_unavailable",
                                    "Registry unavailable",
                                )
                                .with_status(503)
                            })
                        },
                        now_ms,
                    ),
                )
                .await?
            } else {
                None
            };
            let event_id = CommandReceiptId::generate();
            let event = OutboxEvent {
                event_id: event_id.clone().into(),
                org_id: ctx.org_id.clone(),
                topic: aifina_studio::application::overlay_sandbox::effect_topic(
                    &cmd.command_key,
                    current_pg_sandbox_mode(),
                )
                .into_owned(),
                payload_jcs: safe_event_jcs,
                occurred_at_utc_ms: now_ms,
            };
            let is_metadata = crate::adapters::metadata::command_ability(
                &cmd.command_key,
                current_pg_sandbox_mode(),
            )
            .is_some();

            let studio_head = Arc::new(std::sync::Mutex::new(None));
            let write = Arc::new(TxCommand {
                diligence,
                studio_head: studio_head.clone(),
                migration,
                migration_keyring: self.migration_keyring.clone(),
                bfo,
                ctx: ctx.clone(),
                key: cmd.command_key.clone(),
                idempotency: cmd.idempotency_key.clone(),
                payload: dispatch_payload,
                now_ms,
                license: self.entitlement_store.clone(),
                payroll: self.payroll_handler.clone(),
                cp: self.router.cp_pool().cloned(),
            });
            let extra_hook = EXTRA_PG_TX_HOOK.try_with(Arc::clone).ok();

            // When invoked from the HTTP 9-barrier pipeline (where Barrier 8 already claimed TX1),
            // co-commit `sys_outbox` + `cmd_receipt` CAS (`lease_token`) in ONE atomic PG TX2
            // using the exact canonical HTTP response JCS and Barrier-5e permit state.
            if let Ok(bridge) = HTTP_TX2_BRIDGE.try_with(Clone::clone)
                && let Some((
                    lease_token,
                    status_code,
                    cached_response_jcs,
                    held_shared_pod_permit,
                    tx_hook,
                )) = bridge.match_claim(&org_id, &cmd.idempotency_key)
            {
                let envelope = cached_response_jcs.clone();
                let tx2_res = self
                    .router
                    .execute_atomic_idempotent_write_with_result(
                        ctx,
                        &self.admission,
                        held_shared_pod_permit,
                        &cmd.idempotency_key,
                        &lease_token,
                        status_code,
                        &cached_response_jcs,
                        event,
                        move |tx| {
                            let write = Arc::clone(&write);
                            let envelope = envelope.clone();
                            let hook = tx_hook.clone();
                            let extra = extra_hook.clone();
                            Box::pin(async move {
                                let result = write.execute(tx).await?;
                                if let Some(h) = hook {
                                    h(tx).await?;
                                }
                                if let Some(eh) = extra {
                                    eh(tx).await?;
                                }
                                match result {
                                    MutationReceipt::Domain(result) => {
                                        crate::adapters::journal::receipt_envelope(
                                            &envelope, &result,
                                        )
                                        .map(Some)
                                    }
                                    MutationReceipt::Chart(_) | MutationReceipt::Metadata => {
                                        Ok(None)
                                    }
                                }
                            })
                        },
                    )
                    .await;
                let (receipt_id_str, post_lsn, cached_response_jcs) =
                    self.command_outcome(tx2_res, &org_id, now_secs).await?;
                if let Some(head) = studio_head.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    aifina_studio::application::overlay_sandbox::committed(ctx, head);
                }
                bridge.record_committed(cached_response_jcs.clone(), post_lsn.clone());
                crate::adapters::tax::check_response(&cmd.command_key, &cached_response_jcs)?;
                return Ok(receipt(
                    &receipt_id_str,
                    event_id,
                    status_code,
                    &cached_response_jcs,
                    cmd.payload,
                    (!is_metadata).then_some(post_lsn),
                    false,
                ));
            }

            let direct_res = self
                .router
                .execute_fenced_write_with_admission(
                    ctx,
                    &self.admission,
                    self.pre_admitted_shared,
                    ctx.visible_direction_ids.as_str(),
                    ctx.read_sensitive,
                    move |tx| {
                        let ev = event.clone();
                        let sha = payload_sha256.clone();
                        let extra = extra_hook.clone();
                        let write = Arc::clone(&write);
                        Box::pin(async move {
                            let oid = write.ctx.org_id.as_str();
                            let ck = write.key.as_str();
                            let ik = write.idempotency.as_str();
                            if tax_ability.is_some() {
                                crate::adapters::tax::verify_org(tx.conn(), &write.ctx).await?;
                            }
                            let claim = claim_idempotency_lease_pg19(
                                tx.conn(),
                                oid,
                                ck,
                                ik,
                                &sha,
                                now_secs,
                                30,
                            )
                            .await?;

                            match claim {
                                IdempotentClaimOutcome::AlreadyCompleted {
                                    cmd_receipt_id,
                                    status_code,
                                    cached_response_jcs,
                                    commit_wal_lsn: _,
                                } => Ok((cmd_receipt_id, status_code, cached_response_jcs, true)),
                                IdempotentClaimOutcome::AlreadyInProgress => {
                                    Err(PgStoreError::IdempotencyInProgress(format!(
                                        "command ({oid}, {ik}) is already in progress"
                                    )))
                                }
                                IdempotentClaimOutcome::ClaimedFresh {
                                    cmd_receipt_id: _,
                                    lease_token,
                                }
                                | IdempotentClaimOutcome::StolenExpired {
                                    cmd_receipt_id: _,
                                    lease_token,
                                } => {
                                    let stored_result_jcs = match write.execute(tx).await? {
                                        MutationReceipt::Domain(result)
                                        | MutationReceipt::Chart(result) => result,
                                        MutationReceipt::Metadata => ev.payload_jcs.clone(),
                                    };
                                    if let Some(eh) = extra {
                                        eh(tx).await?;
                                    }
                                    enqueue_outbox_event_on_conn(tx.conn(), &ev).await?;
                                    let (status, stored_result_jcs) =
                                        crate::adapters::tax::response(ck, 201, stored_result_jcs)?;
                                    let completed_id = complete_cmd_receipt_cas_pg19(
                                        tx.conn(),
                                        oid,
                                        ik,
                                        &lease_token,
                                        status,
                                        &stored_result_jcs,
                                    )
                                    .await?;
                                    tx.stage_sync_change(
                                        SyncChangelogDraft {
                                            entity_table: "cmd_receipt".to_owned(),
                                            id: completed_id.clone(),
                                            op_kind: "UPSERT".to_owned(),
                                            row_version: 1,
                                            payload_jcs: ev.payload_jcs,
                                        },
                                        ev.occurred_at_utc_ms,
                                    );
                                    Ok((completed_id, status, stored_result_jcs, false))
                                }
                            }
                        })
                    },
                )
                .await;
            let (tx_outcome, post_lsn) = self
                .command_outcome(direct_res, ctx.org_id.as_str(), now_secs)
                .await?;
            let (receipt_id_str, status_code, stored_jcs, replayed) = tx_outcome;
            crate::adapters::tax::check_response(&cmd.command_key, &stored_jcs)?;
            if !replayed {
                if let Some(head) = studio_head.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    aifina_studio::application::overlay_sandbox::committed(ctx, head);
                }
                self.router
                    .persist_cmd_receipt_wal_lsn_best_effort(ctx, &cmd.idempotency_key, &post_lsn)
                    .await;
            }
            Ok(receipt(
                &receipt_id_str,
                event_id,
                status_code,
                &stored_jcs,
                cmd.payload,
                (!replayed && !is_metadata).then_some(post_lsn),
                replayed,
            ))
        }))
    }
}

fn receipt(
    id: &str,
    fallback_id: CommandReceiptId,
    status: i32,
    stored: &str,
    fallback_data: Value,
    wal_lsn: Option<String>,
    replayed: bool,
) -> CommandReceipt {
    let mut data = serde_json::from_str(stored).unwrap_or(fallback_data);
    if let (Value::Object(map), Some(lsn)) = (&mut data, wal_lsn) {
        map.insert("walLsn".into(), Value::String(lsn));
    }
    CommandReceipt {
        cmd_receipt_id: CommandReceiptId::parse(id).unwrap_or(fallback_id),
        status_code: u16::try_from(status).unwrap_or(201),
        data,
        idempotency_replayed: replayed,
    }
}
