use super::{SqliteLocalCommandBus, command_envelope, intake, receipts, write_problem};
use aifina_core::{DocumentId, ProblemDetails, TenantCtx, canonicalize_jcs_string, scan_json_strict};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use serde_json::Value;
use aifina_store_sqlite::adapters::metadata::{self, pre_enrich, studio_revision};
use aifina_studio::application::overlay_sandbox;

use super::onboarding;
mod accounting;
mod authority;
mod preparation;
#[cfg(test)]
mod tenant_binding;

struct LocalCommand<'a> {
    ctx: &'a TenantCtx,
    cmd: &'a CommandEnvelope,
    payload: &'a Value,
    now_ms: i64,
}

impl CommandBus for SqliteLocalCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(pre_enrich::scoped(async move {
            intake::authorize_command(ctx, &cmd.command_key)?;
            self.authority
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .assert_write_allowed()?;
            receipts::validate_key(&cmd.idempotency_key)?;
            let client_version = super::action_recovery::active_client_version();
            super::action_recovery::enforce_write_compatibility(
                &client_version,
                &cmd.idempotency_key,
            )?;
            let (version, payload) = command_envelope::unpack(&cmd.payload)?;
            if cmd.command_key == "ledger.month_close.run" && payload.get("schemaVersion").is_some()
            {
                let schema_ver = payload
                    .get("schemaVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                aifina_ledger::domain::month_close::consent::reject_incompatible_write_version(
                    schema_ver,
                )?;
                let body_intent = payload
                    .get("intentKey")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if body_intent.is_empty() || body_intent != cmd.idempotency_key {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.intent_key_mismatch",
                        "v2 consent snapshot intentKey must match Idempotency-Key",
                    )
                    .with_status(422));
                }
            }

            aifina_store_sqlite::engines::ukep::admit(
                ctx,
                &cmd.command_key,
                payload,
                jiff::Timestamp::now().as_millisecond(),
            )?;
            aifina_store_sqlite::adapters::ru_tks::approval::check(
                &cmd.command_key,
                ctx,
                payload,
                jiff::Timestamp::now().as_second(),
            )?;
            let (studio_key, sandbox) = overlay_sandbox::local_operation(&cmd.command_key);
            let payload_jcs = canonicalize_jcs_string(payload).map_err(|e| {
                ProblemDetails::from_code("aifina.core.invalid_payload", e.to_string())
                    .with_status(400)
            })?;
            let revision = studio_revision::admit_local(ctx, studio_key, &payload_jcs, sandbox)?;
            let expected_version = command_envelope::stored_version(version)?;
            if cmd.command_key == aifina_docs::commands::SAVE
                && let (Some(env_v), Some(body_v)) = (
                    expected_version,
                    payload.get("expectedDraftRevision").and_then(Value::as_i64),
                )
                && env_v != body_v
            {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!(
                        "expectedVersion {env_v} conflicts with expectedDraftRevision {body_v}"
                    ),
                )
                .with_status(400));
            }
            scan_json_strict(payload_jcs.as_bytes()).map_err(|e| {
                ProblemDetails::from_code("aifina.core.invalid_payload", e.to_string())
                    .with_status(400)
                    .with_hint("Submit canonical RFC 8785 JCS without floating-point literals.")
            })?;

            let now_ms = jiff::Timestamp::now().as_millisecond();
            let command = LocalCommand {
                ctx,
                cmd: &cmd,
                payload,
                now_ms,
            };
            let host_secret = self
                .authority_signing_key
                .as_ref()
                .map(ed25519_dalek::SigningKey::as_bytes);
            let demo = self
                .host
                .with_tenant_reader(ctx, write_problem, onboarding::is_demo)
                .await?;
            if demo
                && !matches!(
                    cmd.command_key.as_str(),
                    onboarding::INVOICE | onboarding::RESET | onboarding::START
                )
            {
                return Err(ProblemDetails::from_code(
                    "aifina.onboarding.demo_restricted",
                    "External operations disabled",
                )
                .with_status(403));
            }
            if !demo
                && matches!(
                    cmd.command_key.as_str(),
                    onboarding::INVOICE | onboarding::RESET
                )
            {
                return Err(ProblemDetails::from_code(
                    "aifina.onboarding.demo_restricted",
                    "Demo operation requires demo context",
                )
                .with_status(403));
            }
            let receipt_payload_jcs = crate::adapters::redact_receipt_payload_jcs(
                &cmd.command_key,
                &payload_jcs,
                payload,
                host_secret,
                ctx.org_id.as_str(),
            )?;
            let prepared = command.prepare(self, &payload_jcs, host_secret).await?;

            let mut tx = self.host.begin_immediate_write().await.map_err(|e| {
                ProblemDetails::from_code("aifina.runtime.shutting_down", e.to_string())
                    .with_status(503)
                    .with_hint("Retry with the same Idempotency-Key once core is active.")
            })?;
            // Every replay path, including sibling receipts, shares this writer snapshot.
            aifina_ports::DualDbSqlTx::verify_org(&mut tx, ctx).await?;
            if demo != onboarding::is_demo(tx.conn().map_err(write_problem)?, ctx)? {
                return Err(ProblemDetails::from_code(
                    "aifina.onboarding.scope_changed",
                    "Reopen workspace",
                )
                .with_status(409));
            }
            aifina_store_sqlite::adapters::finbridge::verify_local_owner(
                &tx,
                ctx,
                &cmd.command_key,
            )?;
            if let Some(receipt) =
                receipts::replay(&tx, ctx, &cmd, &receipt_payload_jcs, expected_version)?
            {
                super::action_recovery::verify_replay_binding(
                    tx.conn().map_err(write_problem)?,
                    ctx,
                    &cmd,
                    &receipt_payload_jcs,
                )?;
                if cmd.command_key == aifina_docs::storage::POST {
                    aifina_docs::workbench::verify_post_replay(
                        &ctx.org_id,
                        &cmd.idempotency_key,
                        &payload_jcs,
                        &receipt,
                    )?;
                }
                return Ok(receipt);
            }
            if cmd.command_key == "ledger.month_close.run"
                && !super::action_recovery::month_close_write_enabled()
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.close_intake_disabled",
                    "month-close write entry is temporarily disabled; read existing outcome by key or run history",
                )
                .with_status(503)
                .with_hint("readPath=core.action_result.read; history=fin.month_close_run"));
            }
            let (tx, license_epoch) = if cmd.command_key == onboarding::START
                || (demo
                    && matches!(
                        cmd.command_key.as_str(),
                        onboarding::INVOICE | onboarding::RESET
                    )) {
                (tx, None)
            } else {
                self.admit(tx, ctx, &cmd.command_key, payload, now_ms / 1000)
                    .await?
            };
            let conn = tx.conn().map_err(write_problem)?;
            let dispatch_payload = prepared.payload.as_ref().unwrap_or(payload);
            let mut studio_head = None;
            let (aggregate_id, result_jcs) = if cmd.command_key == onboarding::START {
                let (id, result) =
                    onboarding::start(conn, ctx, payload, &cmd.idempotency_key, now_ms)?;
                let result_jcs = match result {
                    Some(value) => Some(canonicalize_jcs_string(&value).map_err(write_problem)?),
                    None => None,
                };
                (id, result_jcs)
            } else if cmd.command_key == onboarding::INVOICE {
                (
                    onboarding::invoice(conn, ctx, &cmd.idempotency_key, now_ms)?,
                    None,
                )
            } else if cmd.command_key == onboarding::RESET {
                let (id, result) = onboarding::reset(conn, ctx, now_ms)?;
                (
                    id,
                    Some(canonicalize_jcs_string(&result).map_err(write_problem)?),
                )
            } else if let Some(result) = prepared.apply_intake(&command, self, &tx, &payload_jcs)? {
                (super::bfo::aggregate_id(&result)?, Some(result))
            } else if revision {
                let head = studio_revision::local_change(conn, ctx, studio_key, payload, sandbox)?;
                let id = head.revision_id.to_string();
                let result = canonicalize_jcs_string(&head).map_err(write_problem)?;
                studio_head = Some(head);
                (id, Some(result))
            } else if let Some(id) = command.ledger_aggregate(conn)? {
                (id, None)
            } else if let Some((id, result)) =
                command.tax_receipt(conn, &self.cas, dispatch_payload, prepared.bfo)?
            {
                (id, Some(result))
            } else if aifina_store_sqlite::adapters::payroll::command_ability(&cmd.command_key).is_some()
                && let Some(result) = aifina_store_sqlite::adapters::payroll::dispatch_with_keyring(
                    host_secret
                        .map(crate::adapters::build_payroll_handler)
                        .as_deref(),
                    conn,
                    ctx,
                    &cmd.command_key,
                    dispatch_payload,
                    &cmd.idempotency_key,
                    now_ms,
                    Some(self.migration_keyring.as_ref()),
                )?
            {
                let parsed: Value = serde_json::from_str(&result).map_err(|e| {
                    ProblemDetails::from_code("aifina.payroll.invalid_receipt", e.to_string())
                })?;
                let id = [
                    "orderId",
                    "payoutId",
                    "registerRowId",
                    "confirmationId",
                    "employmentId",
                    "staffingSlotId",
                    "efs1OutboxId",
                    "importKey",
                    "inPeriodMonth",
                ]
                .iter()
                .find_map(|f| parsed.get(*f))
                .and_then(Value::as_str)
                .unwrap_or(ctx.org_id.as_str())
                .to_owned();
                (id, None)
            } else if let Some((id, result)) = command.close_or_payroll_result(
                conn,
                dispatch_payload,
                host_secret,
                license_epoch,
            )? {
                (id, result)
            } else {
                metadata::dispatch(
                    conn,
                    ctx,
                    studio_key,
                    payload,
                    &cmd.idempotency_key,
                    now_ms,
                    sandbox,
                )?;
                let id = payload
                    .get("docId")
                    .and_then(Value::as_str)
                    .and_then(|id| DocumentId::parse(id).ok())
                    .map_or_else(
                        || format!("doc_{}", &ctx.org_id.as_str()[4..]),
                        |id| id.to_string(),
                    );
                (id, None)
            };

            let new_version = result_jcs
                .as_deref()
                .filter(|_| cmd.command_key == aifina_docs::commands::SAVE)
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|v| v.get("draftRevision").and_then(Value::as_i64))
                .filter(|v| *v > 0)
                .unwrap_or_else(|| expected_version.unwrap_or(0) + 1);
            conn.execute(
                "INSERT INTO local_cmd_receipt
                 (org_id, idempotency_key, cmd_receipt_id, aggregate_id, expected_version, new_version, command_type, payload_jcs, committed_at_utc_ms, result_jcs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10);",
                aifina_store_sqlite::rusqlite::params![
                    ctx.org_id.as_str(),
                    &cmd.idempotency_key,
                    ctx.correlation_id.as_str(),
                    &aggregate_id,
                    expected_version,
                    new_version,
                    &cmd.command_key,
                    &*receipt_payload_jcs,
                    now_ms,
                    result_jcs.as_deref(),
                ],
            ).map_err(write_problem)?;
            super::action_recovery::record_attempt_meta(
                conn,
                ctx,
                &cmd,
                &receipt_payload_jcs,
                expected_version,
                new_version,
                &client_version,
                now_ms,
            )?;
            self.commit_with_seal(tx)?;
            if let Some(head) = studio_head {
                overlay_sandbox::committed(ctx, head);
            }
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 200,
                data: crate::adapters::receipt_data(
                    &cmd.command_key,
                    result_jcs.as_deref(),
                    serde_json::json!({"aggregateId": aggregate_id, "newVersion": new_version, "committedAtUtcMs": now_ms}),
                )?,
                idempotency_replayed: false,
            })
        }))
    }
}
