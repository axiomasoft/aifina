use super::{LocalCoreEngine, problem_from_core};
use crate::api::{CommandEnvelopeDto, CommandReceiptDto, ProblemDetailsDto};
use aifina_core::{CommandReceiptId, ProblemDetails, scan_json_strict};
use serde_json::Value;

const ENVELOPE_MARKER: &str = "__aifina_cmd_envelope_v1";

/// Extract the DTO envelope or accept the original unwrapped CommandBus payload.
pub(super) fn unpack(payload: &Value) -> Result<(Option<u64>, &Value), ProblemDetails> {
    if payload.get(ENVELOPE_MARKER) == Some(&Value::Bool(true))
        && let Some(inner) = payload.get("payload")
    {
        let version = match payload.get("expectedVersion") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_u64().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.core.invalid_expected_version",
                    "expectedVersion must be a non-negative integer",
                )
                .with_status(400)
            })?),
        };
        Ok((version, inner))
    } else {
        Ok((
            payload.get("_expectedVersion").and_then(Value::as_u64),
            payload,
        ))
    }
}

/// Reserve one signed SQLite version for the committed receipt.
pub(super) fn stored_version(version: Option<u64>) -> Result<Option<i64>, ProblemDetails> {
    version
        .map(|v| {
            i64::try_from(v)
                .ok()
                .filter(|n| *n < i64::MAX)
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.core.invalid_expected_version",
                        format!("expected_version {v} exceeds supported signed 64-bit range"),
                    )
                    .with_status(400)
                })
        })
        .transpose()
}

impl LocalCoreEngine {
    pub(crate) async fn dispatch_command(
        &self,
        envelope: CommandEnvelopeDto,
    ) -> Result<CommandReceiptDto, ProblemDetailsDto> {
        if envelope.org_id != self.org_id.as_str() {
            return Err(ProblemDetailsDto::from_parts(
                403,
                "urn:aifina:problem:auth:org_mismatch",
                "aifina.auth.org_mismatch",
                "Organization Boundary Mismatch",
                format!(
                    "envelope org_id '{}' does not match open core org '{}'",
                    envelope.org_id,
                    self.org_id.as_str()
                ),
                None,
            ));
        }

        // Strict Zero-Float lexical scan on incoming JCS payload before parsing JSON.
        scan_json_strict(envelope.payload_jcs.as_bytes()).map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:core:invalid_payload",
                "aifina.core.invalid_payload",
                "Invalid Command Payload",
                e.to_string(),
                Some("Submit canonical RFC 8785 JCS without floating-point literals.".to_owned()),
            )
        })?;

        let mut payload_val: serde_json::Value = serde_json::from_str(&envelope.payload_jcs)
            .map_err(|e| {
                ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:core:invalid_payload",
                    "aifina.core.invalid_payload",
                    "Invalid JSON Payload",
                    e.to_string(),
                    None,
                )
            })?;

        let correlation_id = CommandReceiptId::parse(&envelope.cmd_id).map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:core:invalid_cmd_id",
                "aifina.core.invalid_cmd_id",
                "Invalid Command ID",
                e.to_string(),
                Some("Supply a valid prefixed ULID cmd_01J...".to_owned()),
            )
        })?;

        let ctx = self.local_tenant_context(correlation_id)?;

        let import_policy = super::bank_import::active_policy();
        let has_bank_connector = crate::BANK_CONNECTOR.try_with(|_| ()).is_ok();
        super::bank_import::guard_command(
            &envelope.command_type,
            &payload_val,
            &import_policy,
            has_bank_connector,
        )
        .map_err(problem_from_core)?;
        super::bank_import::normalize_command_payload(&envelope.command_type, &mut payload_val);
        let wrapped_payload = serde_json::json!({
            (ENVELOPE_MARKER): true,
            "expectedVersion": envelope.expected_version,
            "payload": payload_val,
        });

        if envelope.command_type == "lic.envelope.override" {
            let proof_ok = envelope.actor_proof.as_ref().is_some_and(|p| {
                !p.challenge_id.trim().is_empty() && !p.signature_b64.trim().is_empty()
            });
            if !proof_ok {
                return Err(ProblemDetailsDto::from_parts(
                    403,
                    "urn:aifina:problem:authz:human-proof-required",
                    "aifina.authz.human_proof_required",
                    "HumanActorProof Required",
                    "lic.envelope.override requires a verified HumanActorProof".to_owned(),
                    None,
                ));
            }
        }

        let approval = if envelope.command_type
            == aifina_store_sqlite::adapters::ru_tks::submission_orchestrator::SUBMIT
        {
            Some(
                super::tks_approval::verify(self, &ctx, &envelope, &payload_val)
                    .await
                    .map_err(problem_from_core)?,
            )
        } else {
            None
        };
        let draft_approval = if envelope.command_type == aifina_treasury::adapters::bank::DRAFT {
            let approval = super::tks_approval::payment(&ctx, &envelope, &payload_val)
                .map_err(problem_from_core)?;
            if crate::BANK_CONNECTOR.try_with(|_| ()).is_err() {
                return Err(problem_from_core(
                    ProblemDetails::from_code(
                        "aifina.bank.unavailable",
                        "native bank gateway unavailable",
                    )
                    .with_status(503),
                ));
            }
            Some(approval)
        } else {
            None
        };
        let prediction = if envelope.command_type
            == aifina_treasury::adapters::bank::statement::CATEGORIZE
            && let Some(id) = payload_val["txId"].as_str().and_then(|s| s.parse().ok())
        {
            aifina_treasury::adapters::bank::model::Prediction::request(
                &crate::adapters::NativeSemanticQuery(self.host.clone()),
                &ctx,
                &id,
            )
            .await
        } else {
            None
        };
        let dispatch = self.dispatch_with_signing(&ctx, &envelope, &payload_val, wrapped_payload);
        let run = async {
            let receipt = match approval {
                Some(a) => a.run(dispatch).await,
                None => match prediction {
                    Some(prediction) => prediction.run(dispatch).await,
                    None => dispatch.await,
                },
            }
            .map_err(problem_from_core)?;

            self.deliver_after_commit(&ctx, &envelope, receipt.idempotency_replayed)
                .await
                .map_err(problem_from_core)?;
            Ok::<_, ProblemDetailsDto>(receipt)
        };
        let receipt = aifina_store_sqlite::engines::bank::proxyma::DRAFT_APPROVAL
            .scope(draft_approval, run)
            .await?;
        Ok(CommandReceiptDto {
            cmd_receipt_id: receipt.cmd_receipt_id.as_str().to_owned(),
            aggregate_id: receipt.data["aggregateId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| receipt.data["receiptId"].as_str())
                .or_else(|| receipt.data["attemptId"].as_str())
                .unwrap_or_default()
                .to_owned(),
            new_version: receipt.data["newVersion"].as_u64().unwrap_or(0),
            idempotency_replayed: receipt.idempotency_replayed,
            committed_at_utc_ms: receipt.data["committedAtUtcMs"].as_i64().unwrap_or(0),
        })
    }

    async fn deliver_after_commit(
        &self,
        ctx: &aifina_core::TenantCtx,
        envelope: &CommandEnvelopeDto,
        replay: bool,
    ) -> Result<(), ProblemDetails> {
        if aifina_store_sqlite::engines::edo_commands::command_ability(&envelope.command_type)
            .is_some()
        {
            self.deliver_edo(ctx, &envelope.idempotency_key).await?;
        }
        if matches!(
            envelope.command_type.as_str(),
            aifina_treasury::adapters::bank::QR
                | aifina_treasury::adapters::bank::statement::SYNC
                | aifina_treasury::statement_import::REQUEST_SYNC_COMMAND
                | aifina_treasury::adapters::bank::DRAFT
        ) && let Ok(proxy) = crate::BANK_CONNECTOR.try_with(std::sync::Arc::clone)
        {
            let store = aifina_store_sqlite::treasury::SqliteBankStore(
                self.host.clone(),
                self.authority.clone(),
            );
            let result = async {
                if replay && envelope.command_type == aifina_treasury::adapters::bank::DRAFT {
                    aifina_store_sqlite::engines::bank::proxyma::reconcile_draft(
                        &store,
                        &proxy,
                        ctx,
                        &envelope.idempotency_key,
                        jiff::Timestamp::now().as_millisecond(),
                    )
                    .await?;
                }
                aifina_store_sqlite::engines::bank::proxyma::deliver(
                    &store,
                    proxy.as_ref(),
                    ctx,
                    &envelope.idempotency_key,
                )
                .await
            }
            .await;
            self.activate_bank(ctx.to_owned(), proxy);
            result?;
        }

        Ok(())
    }
}

impl LocalCoreEngine {
    pub(super) fn activate_bank(
        &self,
        ctx: aifina_core::TenantCtx,
        proxy: std::sync::Arc<aifina_store_sqlite::engines::bank::proxyma::Proxyma>,
    ) {
        use std::sync::Arc;
        self.bank_worker.get_or_init(|| {
            let host = Arc::downgrade(&self.host);
            let authority = Arc::downgrade(&self.authority);
            tokio::spawn(async move {
                let mut cursor = None;
                let mut timer = tokio::time::interval(std::time::Duration::from_secs(5));
                timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    timer.tick().await;
                    let (Some(host), Some(authority)) = (host.upgrade(), authority.upgrade())
                    else {
                        break;
                    };
                    let store = aifina_store_sqlite::treasury::SqliteBankStore(host, authority);
                    if let Err(e) = aifina_treasury::sync_worker::sweep(
                        &store,
                        proxy.as_ref(),
                        &ctx,
                        &mut cursor,
                        || jiff::Timestamp::now().as_millisecond(),
                    )
                    .await
                    {
                        tracing::warn!(org=%ctx.org_id,code=%e.code,"bank job remains unresolved");
                    }
                }
            })
        });
    }
}
