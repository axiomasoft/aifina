use super::ApiState;
use crate::authz_cqrs::with_human_proof_ctx;
use crate::idempotency::StoredReceiptOutcome;
use crate::middleware::{FencedRetryableHint, PipelineRequestContext};
use crate::wire::{
    ResponseMeta, SuccessEnvelope, jcs_problem_response, jcs_problem_response_with_headers,
};
use aifina_core::{CommandReceiptId, ProblemDetails, canonicalize_jcs_string};
use aifina_ports::{CommandEnvelope, OutboxEvent};
use aifina_store_pg::{HttpTx2Bridge, PgStoreError, PgTx2Hook, with_http_tx2_bridge};
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{Response, StatusCode};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// RAII guard ensuring `active_tx_count` is decremented and that any claim which entered
/// side-effect dispatch (`Committing`) transitions to non-stealable `Ambiguous` on drop/cancel
/// (NEVER deleting the claim, so a retry cannot duplicate a potentially committed financial write).
pub(super) struct ActiveTxCommitGuard {
    state: Arc<ApiState>,
    org_id: String,
    command_key: String,
    idempotency_key: String,
    lease_token: String,
    mark_ambiguous_on_drop: bool,
}

impl ActiveTxCommitGuard {
    pub(super) fn enter(
        state: Arc<ApiState>,
        org_id: String,
        claim: &crate::middleware::ActiveIdempotencyClaim,
    ) -> Self {
        state.active_tx_count.fetch_add(1, Ordering::AcqRel);
        Self {
            state,
            org_id,
            command_key: claim.command_key.clone(),
            idempotency_key: claim.idempotency_key.clone(),
            lease_token: claim.lease_token.clone(),
            mark_ambiguous_on_drop: false,
        }
    }

    pub(super) fn arm_ambiguous(&mut self) {
        self.mark_ambiguous_on_drop = true;
    }

    pub(super) fn disarm(&mut self) {
        self.mark_ambiguous_on_drop = false;
    }
}

impl Drop for ActiveTxCommitGuard {
    fn drop(&mut self) {
        if self.mark_ambiguous_on_drop {
            self.state.idempotency.mark_ambiguous(
                &self.org_id,
                &self.command_key,
                &self.idempotency_key,
                &self.lease_token,
            );
        }
        self.state.active_tx_count.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) fn map_pg_store_error_to_response(err: &PgStoreError) -> Response<Body> {
    let prob = err.to_problem_details();
    let retry_after = match err {
        PgStoreError::OrgRateLimited => Some(1),
        PgStoreError::IdempotencyInProgress(_) => {
            Some(crate::idempotency::IN_PROGRESS_RETRY_AFTER_SECONDS)
        }
        _ => None,
    };
    jcs_problem_response_with_headers(&prob, retry_after, None)
}

pub(crate) async fn dispatch_idempotent_command<F>(
    state: Arc<ApiState>,
    pctx: PipelineRequestContext,
    logical_cmd: &str,
    success_status: StatusCode,
    build_data: F,
) -> Response<Body>
where
    F: FnOnce(&Value) -> Value,
{
    let Some(claim) = pctx.idempotency_claim.clone() else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "missing idempotency lease claim",
        ));
    };

    let mut tx_guard = ActiveTxCommitGuard::enter(
        Arc::clone(&state),
        pctx.tenant_ctx.org_id.to_string(),
        &claim,
    );
    let delay_ms = state.simulated_handler_delay_ms.load(Ordering::Acquire);
    if delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
    }

    let data = build_data(&pctx.parsed_body);
    let object_id = data
        .get("aggregateId")
        .or_else(|| pctx.parsed_body.get("id"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    state
        .action_attempts
        .record_pending(crate::routes::action_results::ActionAttemptRecord {
            org_id: pctx.tenant_ctx.org_id.to_string(),
            command_key: logical_cmd.to_owned(),
            idempotency_command_key: claim.command_key.clone(),
            attempt_key: claim.idempotency_key.clone(),
            actor_id: pctx.tenant_ctx.actor_id.to_string(),
            actor_kind: pctx.tenant_ctx.actor_kind,
            role_id: pctx.tenant_ctx.active_role_id.clone(),
            session_id: pctx.tenant_ctx.session_id.to_string(),
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            intent_digest: crate::routes::action_results::payload_intent_digest(&pctx.parsed_body),
            receipt_id: None,
            object_id: object_id.clone(),
            client_version: crate::routes::action_results::CORE_VERSION.to_owned(),
            response_jcs: None,
        });
    let orig_env = SuccessEnvelope {
        data,
        meta: ResponseMeta {
            request_id: pctx.tenant_ctx.correlation_id.to_string(),
            cmd_receipt_id: Some(claim.cmd_receipt_id.to_string()),
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    // Freeze the exact canonical RFC 8785 JCS body once and serve it verbatim on BOTH the
    // initial response (`X-Idempotency-Replayed: false`) and every replay (`X-Idempotency-Replayed: true`)
    // so original and replayed response bodies are strictly byte-for-byte identical.
    let frozen_jcs = match canonicalize_jcs_string(&orig_env) {
        Ok(s) => s,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("failed to canonicalize idempotent receipt response as JCS: {e}"),
            ));
        }
    };

    let cmd_env = CommandEnvelope {
        command_key: logical_cmd.to_owned(),
        idempotency_key: claim.idempotency_key.clone(),
        payload: pctx.parsed_body.clone(),
    };

    // Production PostgreSQL path: ALWAYS invoke the configured `CommandBus` (never bypassing
    // domain validation/rejections or custom bus wrappers!). When `PgCommandBus` (or a wrapper
    // delegating to it) runs under `HttpTx2Bridge`, it executes ONE atomic PG TX2 co-committing
    // `sys_outbox` + `cmd_receipt` `lease_token` CAS + post-commit WAL LSN capture. If a custom
    // non-PG `CommandBus` succeeds without committing TX2, fall through to atomic PG TX2 commit.
    if let Some(router) = &state.placement_router {
        let slow_hold_ms = state.slow_hold_ms_for_org(pctx.tenant_ctx.org_id.as_str());
        let state_for_hook = Arc::clone(&state);
        let tx_hook: Option<PgTx2Hook> = slow_hold_ms.map(|ms| {
            let st_outer = Arc::clone(&state_for_hook);
            let hook: PgTx2Hook = Arc::new(move |tx| {
                let st = Arc::clone(&st_outer);
                Box::pin(async move {
                    st.record_slow_org_pg_tx_enter();
                    let sleep_res = tx.sleep_ms_in_tx(ms).await;
                    st.record_slow_org_pg_tx_exit();
                    sleep_res?;
                    Ok(())
                })
            });
            hook
        });

        let bridge = HttpTx2Bridge::new(
            pctx.tenant_ctx.org_id.as_str().to_owned(),
            claim.idempotency_key.clone(),
            claim.lease_token.clone(),
            i32::from(success_status.as_u16()),
            frozen_jcs.clone(),
            pctx.held_shared_pod_permit,
            tx_hook.clone(),
        );

        let bus_res = with_http_tx2_bridge(
            bridge.clone(),
            with_human_proof_ctx(
                pctx.human_actor_proof.clone(),
                state.command_bus.dispatch(&pctx.tenant_ctx, cmd_env),
            ),
        )
        .await;

        let bus_receipt = match bus_res {
            Ok(receipt) => receipt,
            Err(prob) => {
                let is_fenced =
                    aifina_core::is_problem_code(&prob.code, "aifina.sys.placement_fenced");
                if !is_fenced && bridge.take_committed().is_none() {
                    let _ = router
                        .release_idempotency_lease_tx1(
                            &pctx.tenant_ctx,
                            &state.admission_control,
                            pctx.held_shared_pod_permit,
                            &claim.idempotency_key,
                            &claim.lease_token,
                        )
                        .await;
                }
                let retry_after =
                    if aifina_core::is_problem_code(&prob.code, "aifina.infra.rate_limited") {
                        Some(1)
                    } else if aifina_core::is_problem_code(
                        &prob.code,
                        "aifina.idempotency.command_in_progress",
                    ) {
                        Some(crate::idempotency::IN_PROGRESS_RETRY_AFTER_SECONDS)
                    } else {
                        None
                    };
                let mut resp = jcs_problem_response_with_headers(&prob, retry_after, None);
                if is_fenced {
                    resp.extensions_mut().insert(FencedRetryableHint {
                        org_id: pctx.tenant_ctx.org_id.to_string(),
                        tenant_ctx: Some(pctx.tenant_ctx),
                        preserved_claim: Some(claim),
                        held_shared_pod_permit: pctx.held_shared_pod_permit,
                    });
                }
                return resp;
            }
        };

        let is_journal = aifina_ledger::adapters::journal::ability(logical_cmd).is_some()
            || aifina_ledger::adapters::settlement::ability(logical_cmd).is_some()
            || aifina_ledger::adapters::periods::routing_ability(logical_cmd).is_some()
            || aifina_ledger::adapters::month_close::ability(logical_cmd).is_some()
            || aifina_store_pg::adapters::tax::command_ability(logical_cmd).is_some()
            || aifina_store_pg::adapters::ru_vat::command_ability(logical_cmd).is_some();
        let mut frozen_jcs = frozen_jcs;
        let mut object_id = object_id;
        let post_commit_lsn = if let Some(committed) = bridge.take_committed() {
            if logical_cmd == "ledger.month_close.run"
                || matches!(
                    logical_cmd,
                    aifina_store_sqlite::engines::edo_commands::SYNC
                        | aifina_store_sqlite::engines::edo_commands::REPLY
                        | crate::routes::inventory::STK_OPEN
                        | crate::routes::inventory::STK_RECORD
                        | crate::routes::inventory::STK_RETURN
                        | crate::routes::inventory::STK_APPROVE
                )
            {
                object_id = serde_json::from_str::<Value>(&committed.body_jcs)
                    .ok()
                    .and_then(|v| {
                        v.get("data")
                            .and_then(|d| d.get("closeRunId").or_else(|| d.get("aggregateId")))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .or(object_id);
            }
            if logical_cmd == aifina_bridges::sibling::deal::CREATE {
                frozen_jcs =
                    match crate::routes::sibling_deals::v2::normalize_http_receipt_jcs_if_v2(
                        &pctx.tenant_ctx,
                        success_status.as_u16(),
                        &committed.body_jcs,
                        false,
                    ) {
                        Ok(normalized) => normalized,
                        Err(prob) => {
                            tx_guard.disarm();
                            drop(tx_guard);
                            return jcs_problem_response(&prob);
                        }
                    };
            } else {
                frozen_jcs = committed.body_jcs;
            }
            committed.wal_lsn
        } else {
            if logical_cmd == aifina_store_sqlite::adapters::finbridge::service::WAKEUP {
                return jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.finbridge.storage",
                        "Wakeup transaction did not commit",
                    )
                    .with_status(503),
                );
            }
            if is_journal {
                return jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.ledger.storage_error",
                        "Journal receipt transaction unavailable",
                    )
                    .with_status(503),
                );
            }
            if logical_cmd == aifina_bridges::sibling::deal::CREATE {
                frozen_jcs =
                    match crate::routes::sibling_deals::v2::prepare_command_receipt_envelope_jcs(
                        &pctx.tenant_ctx,
                        orig_env.meta.clone(),
                        bus_receipt,
                    ) {
                        Ok(s) => s,
                        Err(prob) => {
                            let _ = router
                                .release_idempotency_lease_tx1(
                                    &pctx.tenant_ctx,
                                    &state.admission_control,
                                    pctx.held_shared_pod_permit,
                                    &claim.idempotency_key,
                                    &claim.lease_token,
                                )
                                .await;
                            return jcs_problem_response(&prob);
                        }
                    };
            }
            let payload_jcs = match canonicalize_jcs_string(&pctx.parsed_body) {
                Ok(s) => s,
                Err(e) => {
                    return jcs_problem_response(&ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("failed to canonicalize command payload as RFC 8785 JCS: {e}"),
                    ));
                }
            };
            let event = OutboxEvent {
                event_id: CommandReceiptId::generate().into(),
                org_id: pctx.tenant_ctx.org_id.clone(),
                topic: logical_cmd.to_owned(),
                payload_jcs,
                occurred_at_utc_ms: jiff::Timestamp::now().as_millisecond(),
            };
            let hook_for_fallback = tx_hook;
            match router
                .execute_atomic_idempotent_write(
                    &pctx.tenant_ctx,
                    &state.admission_control,
                    pctx.held_shared_pod_permit,
                    &claim.idempotency_key,
                    &claim.lease_token,
                    i32::from(success_status.as_u16()),
                    &frozen_jcs,
                    event,
                    move |tx| {
                        let hook = hook_for_fallback.clone();
                        Box::pin(async move {
                            if let Some(h) = hook {
                                h(tx).await?;
                            }
                            Ok(())
                        })
                    },
                )
                .await
            {
                Ok((_receipt_id, lsn)) => lsn,
                Err(err) => {
                    let is_fenced = matches!(err, PgStoreError::PlacementFenced(_));
                    let mut resp = map_pg_store_error_to_response(&err);
                    if is_fenced {
                        resp.extensions_mut().insert(FencedRetryableHint {
                            org_id: pctx.tenant_ctx.org_id.to_string(),
                            tenant_ctx: Some(pctx.tenant_ctx),
                            preserved_claim: Some(claim),
                            held_shared_pod_permit: pctx.held_shared_pod_permit,
                        });
                    }
                    return resp;
                }
            }
        };

        tx_guard.disarm();
        drop(tx_guard);
        state.action_attempts.mark_committed(
            pctx.tenant_ctx.org_id.as_str(),
            &claim.idempotency_key,
            claim.cmd_receipt_id.to_string(),
            frozen_jcs.clone(),
            object_id,
        );
        state
            .committed_business_writes
            .fetch_add(1, Ordering::AcqRel);
        return Response::builder()
            .status(success_status)
            .header(CONTENT_TYPE, crate::wire::JSON_CONTENT_TYPE)
            .header("X-Idempotency-Replayed", "false")
            .header("X-Wal-Lsn", post_commit_lsn)
            .body(Body::from(frozen_jcs.into_bytes()))
            .unwrap_or_else(|_| Response::new(Body::empty()));
    }

    if state.production_fail_closed.load(Ordering::Acquire)
        && (aifina_ledger::adapters::journal::ability(logical_cmd).is_some()
            || aifina_ledger::adapters::settlement::ability(logical_cmd).is_some()
            || aifina_ledger::adapters::periods::routing_ability(logical_cmd).is_some())
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.ledger.storage_error",
                "Journal receipt transaction unavailable",
            )
            .with_status(503),
        );
    }
    // In-memory test/standalone path: Acquire exclusive TX2 CAS lock STRICTLY BEFORE dispatching
    // any business command so a stale worker whose lease expired and was stolen can NEVER apply
    // a duplicate financial write!
    if let Err(prob) = state.idempotency.begin_commit_cas(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
    ) {
        return jcs_problem_response(&prob);
    }
    tx_guard.arm_ambiguous();

    let receipt = match with_human_proof_ctx(
        pctx.human_actor_proof.clone(),
        state.command_bus.dispatch(&pctx.tenant_ctx, cmd_env),
    )
    .await
    {
        Ok(receipt) => receipt,
        Err(prob) => return jcs_problem_response(&prob),
    };
    if logical_cmd == aifina_store_sqlite::adapters::finbridge::service::WAKEUP
        && receipt.data["status"] != "QUEUED"
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.finbridge.storage",
                "Missing durable wakeup receipt",
            )
            .with_status(503),
        );
    }
    let (effective_status, frozen_jcs, object_id) =
        if logical_cmd == aifina_bridges::sibling::deal::CREATE {
            let updated_object_id = receipt
                .data
                .get("invoiceId")
                .or_else(|| receipt.data.get("aggregateId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or(object_id);
            let raw = match crate::routes::sibling_deals::v2::prepare_command_receipt_envelope_jcs(
                &pctx.tenant_ctx,
                orig_env.meta,
                receipt,
            ) {
                Ok(raw) => raw,
                Err(prob) => return jcs_problem_response(&prob),
            };
            (status, raw, updated_object_id)
        } else if logical_cmd == aifina_docs::storage::POST
        || logical_cmd == "ledger.month_close.run"
        || logical_cmd == crate::routes::tax_returns::COMPILE_COMMAND
        || logical_cmd == aifina_store_pg::adapters::ru_tks::submission_orchestrator::SUBMIT
        || aifina_migration::opening::command(logical_cmd)
        || aifina_assets::adapters::sql::command_ability(logical_cmd).is_some()
        || matches!(
            logical_cmd,
            aifina_migration::ingest::staging::INGEST
                | aifina_store_sqlite::engines::ocr::INTAKE
                | aifina_store_sqlite::engines::archive::PACKAGE
                | aifina_store_sqlite::engines::archive::SEAL
                | aifina_docs::handoff::SUBMIT
                | aifina_docs::handoff::RETURN
                | crate::routes::inventory::STK_OPEN
                | crate::routes::inventory::STK_RECORD
                | crate::routes::inventory::STK_RETURN
                | crate::routes::inventory::STK_APPROVE
                | aifina_store_sqlite::engines::edo_commands::SYNC
                | aifina_store_sqlite::engines::edo_commands::REPLY
                | aifina_treasury::adapters::sql::treasury_requests::CREATE
                | aifina_treasury::adapters::sql::treasury_requests::APPROVE
                | aifina_treasury::adapters::sql::treasury_requests::CANCEL
                | aifina_treasury::adapters::sql::treasury_requests::REPLACE
                | aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REJECT
                | aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REREVIEW
                | aifina_treasury::adapters::sql::treasury_requests::ESCALATION_CANCEL_REPLACE
                | aifina_treasury::adapters::sql::treasury_requests::SETTLE
                | aifina_treasury::adapters::sql::treasury_requests::BATCH
                | aifina_treasury::adapters::sql::treasury_requests::MANAGE
                | aifina_treasury::adapters::sql::treasury_requests::PUBLISH
                | aifina_treasury::adapters::sql::treasury_requests::DEFERRAL_REQUEST
                | aifina_treasury::adapters::sql::treasury_requests::DEFERRAL_DECIDE
                | aifina_treasury::adapters::sql::forecast::GENERATE
                | aifina_treasury::adapters::bank::acquiring::RECONCILE
                | aifina_treasury::adapters::bank::statement::IMPORT
                | aifina_treasury::adapters::bank::statement::CATEGORIZE
                | aifina_treasury::adapters::bank::statement::ARTICLE_REVISE
                | aifina_treasury::adapters::bank::statement::DISPUTE_OPEN
                | aifina_treasury::adapters::bank::statement::DISPUTE_DECIDE
                | aifina_treasury::adapters::bank::statement::SELECTION_REVIEW_CREATE
                | aifina_treasury::adapters::bank::statement::SELECTION_ACCEPT
                | aifina_treasury::adapters::bank::statement::POSTING_QUEUE_ENQUEUE
                | aifina_treasury::adapters::bank::statement::POSTING_BATCH_POST
                | aifina_treasury::statement_import::STAGE_FILE_COMMAND
                | aifina_treasury::statement_import::ACCEPT_COMMAND
        )
    {
        let updated_object_id = receipt
            .data
            .get("closeRunId")
            .or_else(|| receipt.data.get("aggregateId"))
            .or_else(|| receipt.data.get("disputeId"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or(object_id);
        if logical_cmd == crate::routes::tax_returns::COMPILE_COMMAND
            && let Err(problem) = aifina_store_sqlite::engines::bank::storage::check_receipt_value(
                logical_cmd,
                &receipt.data,
            )
        {
            let mut body = serde_json::to_value(&problem).unwrap_or_else(|_| serde_json::json!({}));
            if let Some(obj) = body.as_object_mut() {
                for field in ["aggregateId", "outcome", "controlProtocol"] {
                    if let Some(val) = receipt.data.get(field) {
                        obj.insert(field.to_owned(), val.clone());
                    }
                }
            }
            let raw = match canonicalize_jcs_string(&body) {
                Ok(raw) => raw,
                Err(e) => {
                    return jcs_problem_response(&ProblemDetails::from_code(
                        "aifina.tax.invalid_context",
                        e.to_string(),
                    ));
                }
            };
            (
                StatusCode::from_u16(problem.status).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY),
                raw,
                updated_object_id,
            )
        } else {
            let raw = match canonicalize_jcs_string(&SuccessEnvelope {
                data: receipt.data,
                meta: orig_env.meta,
            }) {
                Ok(raw) => raw,
                Err(e) => {
                    return jcs_problem_response(&ProblemDetails::from_code(
                        "aifina.bank.invalid_receipt",
                        e.to_string(),
                    ));
                }
            };
            (success_status, raw, updated_object_id)
        }
    } else {
        (success_status, frozen_jcs, object_id)
    };
    let commit_res = state.idempotency.commit_cas(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
        StoredReceiptOutcome::UnaryJson {
            status_code: effective_status.as_u16(),
            cached_response_jcs: frozen_jcs.clone(),
        },
    );

    match commit_res {
        Ok(receipt_id) => {
            tx_guard.disarm();
            drop(tx_guard);
            state.action_attempts.mark_committed(
                pctx.tenant_ctx.org_id.as_str(),
                &claim.idempotency_key,
                receipt_id.to_string(),
                frozen_jcs.clone(),
                object_id,
            );
            state
                .committed_business_writes
                .fetch_add(1, Ordering::AcqRel);
            Response::builder()
                .status(effective_status)
                .header(CONTENT_TYPE, crate::wire::JSON_CONTENT_TYPE)
                .header("X-Idempotency-Replayed", "false")
                .body(Body::from(frozen_jcs.into_bytes()))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}
