use super::{SqliteLocalCommandBus, receipts::replay, write_problem};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string, scan_json_strict};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope as PortsCommandEnvelope,
    CommandReceipt as PortsCommandReceipt,
};
use aifina_store_sqlite::adapters::metadata::pre_enrich;
use std::collections::BTreeMap;

impl CommandBus for SqliteLocalCommandBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: PortsCommandEnvelope,
    ) -> BoxFuture<'a, Result<PortsCommandReceipt, ProblemDetails>> {
        Box::pin(pre_enrich::scoped(async move {
            super::intake::authorize_command(ctx, &cmd.command_key)?;
            // 1. Authority write-admission gate BEFORE opening any write transaction (`ADR-015`).
            {
                let anchor = self.authority.read().unwrap_or_else(|e| e.into_inner());
                anchor.assert_write_allowed()?;
            }
            super::receipts::validate_key(&cmd.idempotency_key)?;
            let (expected_version_opt, user_payload): (Option<u64>, &serde_json::Value) =
                if let Some(obj) = cmd.payload.as_object()
                    && obj.get("__aifina_cmd_envelope_v1") == Some(&serde_json::Value::Bool(true))
                    && let Some(inner) = obj.get("payload")
                {
                    let exp = match obj.get("expectedVersion") {
                        None | Some(serde_json::Value::Null) => None,
                        Some(v) => {
                            let Some(ver) = v.as_u64() else {
                                return Err(ProblemDetails::from_code(
                                    "aifina.core.invalid_expected_version",
                                    "expectedVersion must be a non-negative integer",
                                )
                                .with_status(400));
                            };
                            Some(ver)
                        }
                    };
                    (exp, inner)
                } else {
                    let exp = cmd
                        .payload
                        .get("_expectedVersion")
                        .and_then(serde_json::Value::as_u64);
                    (exp, &cmd.payload)
                };

            aifina_pack_ru_connector::ukep::admit(
                ctx,
                &cmd.command_key,
                user_payload,
                jiff::Timestamp::now().as_millisecond(),
            )?;
            aifina_store_sqlite::adapters::ru_tks::approval::check(
                &cmd.command_key,
                ctx,
                user_payload,
                jiff::Timestamp::now().as_second(),
            )?;
            use aifina_store_sqlite::adapters::metadata::studio_revision as studio;
            let (studio_key, sandbox) =
                aifina_studio::application::overlay_sandbox::local_operation(&cmd.command_key);
            let revision = studio::admit_local(ctx, studio_key, user_payload, sandbox)?;
            let expected_version_i64: Option<i64> = match expected_version_opt {
                None => None,
                Some(v) => {
                    if v >= i64::MAX as u64 {
                        return Err(ProblemDetails::from_code(
                            "aifina.core.invalid_expected_version",
                            format!("expected_version {v} exceeds supported signed 64-bit range"),
                        )
                        .with_status(400));
                    }
                    Some(i64::try_from(v).unwrap_or(i64::MAX - 1))
                }
            };

            let payload_jcs = canonicalize_jcs_string(user_payload).map_err(|e| {
                ProblemDetails::from_code("aifina.core.invalid_payload", e.to_string())
                    .with_status(400)
            })?;
            scan_json_strict(payload_jcs.as_bytes()).map_err(|e| {
                ProblemDetails::from_code("aifina.core.invalid_payload", e.to_string())
                    .with_status(400)
                    .with_hint("Submit canonical RFC 8785 JCS without floating-point literals.")
            })?;

            let org_id_str = ctx.org_id.as_str().to_owned();
            let cmd_receipt_id_str = ctx.correlation_id.as_str().to_owned();
            let expected_version = expected_version_opt.unwrap_or(0);
            let now_ms = jiff::Timestamp::now().as_millisecond();
            let host_secret_bytes = self.authority_signing_key.as_ref().map(|sk| sk.to_bytes());
            let receipt_payload_jcs = crate::adapters::redact_receipt_payload_jcs(
                &cmd.command_key,
                &payload_jcs,
                user_payload,
                host_secret_bytes.as_ref(),
                &org_id_str,
            )?;
            pre_enrich::prepare(
                ctx,
                true,
                &cmd.command_key,
                &cmd.idempotency_key,
                user_payload,
            )
            .await?;
            use aifina_api::copilots::legal_registry as service;
            use aifina_store_sqlite::adapters::legal_evidence;
            let diligence = legal_evidence::prepare(
                &crate::adapters::NativeSemanticQuery(self.host.clone()),
                self.cas.as_ref(),
                ctx,
                &cmd,
                user_payload,
                || {
                    service::configured(crate::adapters::current_local_egress())?
                        .ok_or_else(service::unavailable)
                },
                now_ms,
            )
            .await?;
            let prepared_payload = crate::adapters::pre_tx_prepare_payroll(
                &self.host,
                self.entitlement_store.as_deref(),
                host_secret_bytes.as_ref(),
                ctx,
                &cmd.command_key,
                &cmd.idempotency_key,
                user_payload,
                now_ms,
            )
            .await?;
            let (prepared_payload, migration) = self
                .prepare_intake(ctx, &cmd.command_key, &payload_jcs, prepared_payload)
                .await?;
            let bfo = self
                .prepare_bfo(ctx, &cmd.command_key, &payload_jcs)
                .await?;
            let dispatch_payload = prepared_payload.as_ref().unwrap_or(user_payload);

            let hitl_lease = super::intake::claim_confirmation(self, ctx, &cmd).await?;
            // 4. Execute inside a serialized `BEGIN IMMEDIATE` SQLite transaction.
            let tx = self.host.begin_immediate_write().await.map_err(|e| {
                ProblemDetails::from_code("aifina.runtime.shutting_down", e.to_string())
                    .with_status(503)
                    .with_hint("Retry with the same Idempotency-Key once core is active.")
            })?;

            if let Some(receipt) =
                replay(&tx, ctx, &cmd, &receipt_payload_jcs, expected_version_i64)?
            {
                return Ok(receipt);
            }
            let (tx, admitted_lic_epoch) = self
                .admit(tx, ctx, &cmd.command_key, user_payload, now_ms / 1000)
                .await?;
            let mut studio_head = None;
            let mut tax_result = None;
            let mut aggregate_id = user_payload
                .get("docId")
                .and_then(serde_json::Value::as_str)
                .and_then(|id| aifina_core::DocumentId::parse(id).ok())
                .map_or_else(|| format!("doc_{}", &org_id_str[4..]), |id| id.to_string());
            let new_version = expected_version.saturating_add(1);
            let new_version_i64 = i64::try_from(new_version).unwrap_or(i64::MAX);

            let (new_effect_seq, doc_numbers) = {
                let conn = tx.conn().map_err(write_problem)?;
                if legal_evidence::command_ability(&cmd.command_key).is_some() {
                    let result = legal_evidence::sqlite(
                        &tx,
                        ctx,
                        &cmd.command_key,
                        user_payload,
                        &cmd.idempotency_key,
                        diligence.as_ref(),
                    )?;
                    aggregate_id = super::bfo::aggregate_id(&result)?;
                    tax_result = Some(result);
                } else if let Some(result) =
                    self.write_intake(&tx, ctx, &cmd, &payload_jcs, migration.as_ref(), now_ms)?
                {
                    if let Some(token) = &hitl_lease {
                        aifina_store_sqlite::adapters::hitl::lease::finish(
                            conn,
                            ctx,
                            &cmd.idempotency_key,
                            token,
                            &result,
                            jiff::Timestamp::now().as_millisecond(),
                        )?;
                    }
                    aggregate_id = super::bfo::aggregate_id(&result)?;
                    tax_result = Some(result);
                } else if revision {
                    let head = studio::local_change(conn, ctx, studio_key, user_payload, sandbox)?;
                    aggregate_id = head.revision_id.to_string();
                    tax_result = Some(canonicalize_jcs_string(&head).map_err(write_problem)?);
                    studio_head = Some(head);
                } else if let Some(result) = aifina_store_sqlite::adapters::journal::dispatch(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    #[derive(serde::Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct Posted {
                        entry_id: aifina_core::JournalEntryId,
                    }
                    aggregate_id = serde_json::from_str::<Posted>(&result)
                        .map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.ledger.invalid_receipt",
                                e.to_string(),
                            )
                        })?
                        .entry_id
                        .to_string();
                } else if let Some(result) = aifina_store_sqlite::adapters::settlement::dispatch(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    #[derive(serde::Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct Settled {
                        #[serde(default)]
                        entry_id: Option<aifina_core::JournalEntryId>,
                    }
                    aggregate_id = serde_json::from_str::<Settled>(&result)
                        .map_err(|e| {
                            ProblemDetails::from_code(
                                "aifina.ledger.invalid_receipt",
                                e.to_string(),
                            )
                        })?
                        .entry_id
                        .map_or_else(|| ctx.org_id.to_string(), |id| id.to_string());
                } else if let Some(result) = aifina_store_sqlite::adapters::periods::dispatch(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    let parsed: serde_json::Value = serde_json::from_str(&result).map_err(|e| {
                        ProblemDetails::from_code("aifina.ledger.invalid_receipt", e.to_string())
                    })?;
                    aggregate_id = parsed
                        .get("entryId")
                        .or_else(|| parsed.get("consentId"))
                        .or_else(|| parsed.get("cancellationId"))
                        .or_else(|| parsed.get("linkId"))
                        .or_else(|| parsed.get("lotId"))
                        .and_then(serde_json::Value::as_str)
                        .map_or_else(|| ctx.org_id.to_string(), str::to_owned);
                } else if aifina_store_sqlite::adapters::tax::command_ability(&cmd.command_key)
                    .is_some()
                {
                    let result = aifina_pack_ru_connector::bfo::with_local_artifacts(bfo, || {
                        aifina_store_sqlite::adapters::tax::command(
                            conn,
                            ctx,
                            &cmd.command_key,
                            if cmd.command_key == aifina_pack_ru_connector::ocr::INTAKE {
                                dispatch_payload
                            } else {
                                user_payload
                            },
                            &cmd.idempotency_key,
                            now_ms,
                        )
                    })?;
                    aggregate_id = super::bfo::aggregate_id(&result)?;
                    if cmd.command_key == aifina_pack_ru_connector::archive::SEAL {
                        aifina_store_sqlite::adapters::archive::retain_files(
                            conn,
                            &self.cas,
                            &ctx.org_id,
                            &aggregate_id,
                        )?;
                    }
                    tax_result = Some(result);
                } else if let Some(result) = aifina_store_sqlite::adapters::ru_vat::command(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    let value: serde_json::Value = serde_json::from_str(&result).map_err(|e| {
                        ProblemDetails::from_code("aifina.tax.invalid_receipt", e.to_string())
                    })?;
                    aggregate_id = value["aggregateId"]
                        .as_str()
                        .unwrap_or(ctx.org_id.as_str())
                        .to_owned();
                    tax_result = Some(result);
                } else if let Some(result) = aifina_store_sqlite::adapters::ru_regimes::command(
                    conn,
                    ctx,
                    &cmd.command_key,
                    user_payload,
                    &cmd.idempotency_key,
                    now_ms,
                )? {
                    let value: serde_json::Value = serde_json::from_str(&result).map_err(|e| {
                        ProblemDetails::from_code("aifina.tax.invalid_receipt", e.to_string())
                    })?;
                    aggregate_id = value["aggregateId"]
                        .as_str()
                        .unwrap_or(ctx.org_id.as_str())
                        .to_owned();
                    tax_result = Some(result);
                } else if let Some(result) =
                    aifina_store_sqlite::adapters::month_close::dispatch_or_payroll(
                        host_secret_bytes
                            .as_ref()
                            .map(crate::adapters::build_payroll_handler)
                            .as_deref(),
                        conn,
                        ctx,
                        &cmd.command_key,
                        dispatch_payload,
                        &cmd.idempotency_key,
                        now_ms,
                        admitted_lic_epoch,
                    )?
                {
                    let parsed: serde_json::Value = serde_json::from_str(&result).map_err(|e| {
                        ProblemDetails::from_code("aifina.ledger.invalid_receipt", e.to_string())
                    })?;
                    aggregate_id = parsed
                        .get("closeRunId")
                        .or_else(|| parsed.get("registerRowId"))
                        .or_else(|| parsed.get("confirmationId"))
                        .or_else(|| parsed.get("employmentId"))
                        .or_else(|| parsed.get("staffingSlotId"))
                        .or_else(|| parsed.get("efs1OutboxId"))
                        .or_else(|| parsed.get("importKey"))
                        .and_then(serde_json::Value::as_str)
                        .map_or_else(|| ctx.org_id.to_string(), str::to_owned);
                } else {
                    aifina_store_sqlite::adapters::metadata::dispatch(
                        conn,
                        ctx,
                        studio_key,
                        user_payload,
                        &cmd.idempotency_key,
                        now_ms,
                        sandbox,
                    )?;
                }
                conn.execute(
                    "INSERT INTO local_cmd_receipt
                     (org_id, idempotency_key, cmd_receipt_id, aggregate_id, expected_version, new_version, command_type, payload_jcs, committed_at_utc_ms,result_jcs)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,?10);",
                    aifina_store_sqlite::rusqlite::params![
                        &org_id_str,
                        &cmd.idempotency_key,
                        &cmd_receipt_id_str,
                        &aggregate_id,
                        expected_version_i64,
                        new_version_i64,
                        &cmd.command_key,
                        &receipt_payload_jcs,
                        now_ms, tax_result.as_deref()
                    ],
                )
                .map_err(write_problem)?;

                conn.execute(
                    "UPDATE _aifina_authority_state SET effect_seq = effect_seq + 1 WHERE id = 1;",
                    [],
                )
                .map_err(write_problem)?;

                let eff: i64 = conn
                    .query_row(
                        "SELECT effect_seq FROM _aifina_authority_state WHERE id = 1;",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(write_problem)?;

                let mut docs = BTreeMap::new();
                let mut stmt = conn
                    .prepare("SELECT series_key, last_number FROM sys_doc_sequence;")
                    .map_err(write_problem)?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .map_err(write_problem)?;
                for row in rows {
                    let (k, v) = row.map_err(write_problem)?;
                    docs.insert(k, corrupt_counter(v, "sys_doc_sequence.last_number")?);
                }
                (
                    corrupt_counter(eff, "_aifina_authority_state.effect_seq")?,
                    docs,
                )
            };

            // 6. B2 WRITE-AHEAD AUTHORITY HIGH-WATER MARK:
            //    Persist & fsync external Ed25519 `seal.jcs` STRICTLY BEFORE `tx.commit()`!
            //    - If `seal.jcs` write fails -> `tx` drops & rolls back SQLite (zero unsealed commit!).
            //    - If process crashes or `tx.commit()` fails after `seal.jcs` advances -> `seal.jcs`
            //      is ahead of SQLite, so BOTH in-process and post-crash reopen fail closed in
            //      `CLONED_INSTANCE_READ_ONLY` (HTTP 423), never allowing writes on a stale DB!
            let Some(sk) = &self.authority_signing_key else {
                drop(tx);
                return Err(ProblemDetails::from_code(
                    "aifina.storage.authority_seal_update_failed",
                    "authority signing key unavailable; refusing unsealed SQLite commit",
                )
                .with_status(423));
            };
            {
                let mut anchor = self.authority.write().unwrap_or_else(|e| e.into_inner());
                anchor.assert_write_allowed()?;
                if let Err(e) = anchor.record_commit_high_water(new_effect_seq, &doc_numbers, sk) {
                    drop(anchor);
                    drop(tx);
                    return Err(ProblemDetails::from_code(
                        "aifina.storage.authority_seal_update_failed",
                        e.to_string(),
                    )
                    .with_status(500));
                }
            }

            if let Err(e) = tx.commit() {
                let mut anchor = self.authority.write().unwrap_or_else(|e| e.into_inner());
                anchor.fence_after_commit_failure(format!(
                    "write-ahead seal.jcs advanced to effect_seq={new_effect_seq} before SQLite COMMIT failed: {e}"
                ));
                return Err(ProblemDetails::from_code(
                    "aifina.infra.sqlite_write_failed",
                    e.to_string(),
                )
                .with_status(500));
            }

            if let Some(head) = studio_head {
                aifina_studio::application::overlay_sandbox::committed(ctx, head);
            }
            Ok(PortsCommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                status_code: 200,
                data: crate::adapters::receipt_data(
                    &cmd.command_key,
                    tax_result.as_deref(),
                    serde_json::json!({
                        "aggregateId": aggregate_id,
                        "newVersion": new_version,
                        "committedAtUtcMs": now_ms,
                    }),
                )?,
                idempotency_replayed: false,
            })
        }))
    }
}

/// Converts a persisted authority counter. A negative value means the database is corrupt, and
/// sealing it as `0` would move the authority high-water mark backwards.
fn corrupt_counter(value: i64, column: &str) -> Result<u64, ProblemDetails> {
    u64::try_from(value).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.storage.authority_seal_invalid",
            format!("negative authority counter {value} in {column}"),
        )
        .with_status(423)
    })
}

#[cfg(test)]
mod counter_tests {
    use super::corrupt_counter;

    #[test]
    fn negative_counters_are_rejected_not_reset_to_zero() {
        assert_eq!(corrupt_counter(7, "effect_seq").ok(), Some(7));
        let err = corrupt_counter(-1, "effect_seq").err();
        assert_eq!(err.as_ref().map(|e| e.status), Some(423));
    }
}
