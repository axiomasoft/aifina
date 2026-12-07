//! P2.5 152-FZ PII Vault HTTP routes:
//! - `POST /api/v1/org/pii/subjects/{subjectId}/revoke` (`pii.subject.shred`, `HumanActorProof`,
//!   `SOD-10`, registered responsible-person RKN-179 signing credentials, RFC 9457 `423
//!   aifina.archive.legal_hold_locked` on explicit full shred under hold)
//! - `GET /api/v1/org/pii/subjects/{subjectId}` (`pii.subject.read` / `pii.statutory_archive.read`)
//! - `POST /api/v1/org/parties` (`CommandBus` + `PiiLedgerSanitizerMiddleware` -> `Физлицо #<party_id>`,
//!   strictly stripping `piiPayload` BEFORE `CommandBus` so ZERO raw PII reaches `sys_outbox` /
//!   `cmd_receipt`, and strictly partitioning statutory `CORE_PII` vs operational `OPERATIONAL_PII`)

use std::sync::Arc;

use aifina_core::{
    ActorKind, PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    ArchiveReadRequest, CipherSlot, DestructionReasonCode, OperationalReadRequest,
    PiiVaultAuthzContext, RetentionBasis, StatutoryArchivePurpose, SubjectCategory,
    partition_person_pii_payload_bytes,
};
use aifina_ports::CommandEnvelope;
use aifina_store_pg::{HttpTx2Bridge, with_http_tx2_bridge, with_pg_custody_context};
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::authz_cqrs::with_human_proof_ctx;
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::pii_vault_runtime::ResolvedPiiVaultStore;
use crate::router::ApiState;
use crate::wire::{ResponseMeta, SuccessEnvelope, jcs_json_response, jcs_problem_response};

/// Builds the P2.5 152-FZ PII Vault and sanitized party HTTP routes.
pub fn pii_vault_router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/api/v1/org/pii/subjects/{subjectId}/revoke",
            post(handle_revoke_pii_subject),
        )
        .route(
            "/api/v1/org/pii/subjects/{subjectId}",
            get(handle_read_pii_subject),
        )
        .route("/api/v1/org/parties", post(handle_upsert_party))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadSubjectQuery {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    slot: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
}

fn build_authz_ctx(state: &ApiState, pctx: &PipelineRequestContext) -> PiiVaultAuthzContext {
    let now_secs = current_epoch_secs(state);
    let actor_kind = pctx.tenant_ctx.actor_kind;
    let is_human = actor_kind == ActorKind::Human;
    let snap = state
        .authz
        .compile_snapshot_for_ctx(&pctx.tenant_ctx, now_secs)
        .ok();
    let can_read_subject = is_human
        && snap
            .as_ref()
            .is_some_and(|s| s.has_effective_ability("pii.subject.read"));
    let can_read_statutory_archive = is_human
        && snap
            .as_ref()
            .is_some_and(|s| s.has_effective_ability("pii.statutory_archive.read"));
    let can_shred_subject = is_human
        && snap
            .as_ref()
            .is_some_and(|s| s.has_effective_ability("pii.subject.shred"));

    PiiVaultAuthzContext {
        org_id: pctx.tenant_ctx.org_id.clone(),
        actor_id: pctx.tenant_ctx.actor_id.to_string(),
        actor_kind,
        can_read_subject,
        can_read_statutory_archive,
        can_shred_subject,
        human_proof: pctx.human_actor_proof.clone(),
        now_epoch_secs: now_secs,
    }
}

async fn handle_revoke_pii_subject(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(subject_id): AxumPath<String>,
) -> Response<Body> {
    let body = pctx.parsed_body.clone();
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();

    if pctx.tenant_ctx.actor_kind == ActorKind::Ai {
        let prob = ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "pii.subject.shred is ai_forbidden = true (human execution only)",
        )
        .with_correlation_id(corr_id);
        return jcs_problem_response(&prob);
    }

    let authz = build_authz_ctx(&state, &pctx);
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("full_shred");

    // Blocker 7: Resolve registered responsible person's real name, position, and signing key.
    // Fails closed if caller is not registered (NEVER fabricates certificate references!).
    let registered_signer = match state
        .pii_vault
        .resolve_responsible_signer(pctx.tenant_ctx.actor_id.as_str())
    {
        Ok(s) => s,
        Err(e) => {
            return jcs_problem_response(&e.to_problem_details().with_correlation_id(corr_id));
        }
    };
    let signers = vec![registered_signer.to_rkn179_signer()];
    let signer_key = registered_signer.signing_key;

    let store = match state.pii_vault.store_for_ctx(&pctx.tenant_ctx) {
        Ok(s) => s,
        Err(e) => {
            return jcs_problem_response(&e.to_problem_details().with_correlation_id(corr_id));
        }
    };

    let outcome_res = with_pg_custody_context(
        pctx.tenant_ctx.clone(),
        pctx.held_shared_pod_permit,
        async {
            match store {
                ResolvedPiiVaultStore::Sqlite(s) => {
                    match state.pii_vault.service_for_signer(
                        s,
                        Arc::clone(&state.custody),
                        signer_key,
                    ) {
                        Ok(svc) => {
                            if mode == "consent_withdrawal" {
                                svc.withdraw_consent(&authz, &subject_id, signers, &corr_id, None)
                                    .await
                            } else {
                                svc.shred_subject_all_keys(
                                    &authz,
                                    &subject_id,
                                    DestructionReasonCode::ConsentRevoked215,
                                    signers,
                                    &corr_id,
                                    None,
                                )
                                .await
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
                ResolvedPiiVaultStore::Pg(p) => {
                    match state.pii_vault.service_for_signer(
                        p,
                        Arc::clone(&state.custody),
                        signer_key,
                    ) {
                        Ok(svc) => {
                            if mode == "consent_withdrawal" {
                                svc.withdraw_consent(&authz, &subject_id, signers, &corr_id, None)
                                    .await
                            } else {
                                svc.shred_subject_all_keys(
                                    &authz,
                                    &subject_id,
                                    DestructionReasonCode::ConsentRevoked215,
                                    signers,
                                    &corr_id,
                                    None,
                                )
                                .await
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
            }
        },
    )
    .await;

    match outcome_res {
        Ok(outcome) => {
            if let Some(ref ev) = outcome.evidence {
                let now_ms = current_epoch_secs(&state).saturating_mul(1000);
                if let Err(worm_err) = state.pii_vault.record_committed_act_to_worm_history(
                    outcome.act.clone(),
                    ev.journal_extract_jcs.clone(),
                    now_ms,
                ) {
                    return jcs_problem_response(
                        &worm_err.to_problem_details().with_correlation_id(corr_id),
                    );
                }
            }
            let env = SuccessEnvelope {
                data: json!({
                    "subjectId": outcome.subject.id,
                    "vaultStatus": outcome.subject.vault_status.as_sql(),
                    "actNumber": outcome.act.act_number,
                    "destroyedSlot": outcome.act.destroyed_slot.as_sql(),
                    "destroyedKeySha256": outcome.act.destroyed_key_sha256,
                    "retainActUntil": outcome.act.retain_act_until,
                    "vaulterPdfaNodeRef": outcome.act.vaulter_pdfa_node_ref,
                    "journalExtractNodeRef": outcome.act.journal_extract_node_ref,
                    "idempotentReplay": outcome.idempotent_replay,
                }),
                meta: ResponseMeta {
                    request_id: corr_id,
                    cmd_receipt_id: None,
                    idempotency_replayed: outcome.idempotent_replay,
                    policy_epoch: pctx.tenant_ctx.policy_epoch,
                    next_cursor: None,
                },
            };
            jcs_json_response(StatusCode::OK, &env, &[])
        }
        Err(err) => jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id)),
    }
}

async fn handle_read_pii_subject(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(subject_id): AxumPath<String>,
    Query(query): Query<ReadSubjectQuery>,
) -> Response<Body> {
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();
    let authz = build_authz_ctx(&state, &pctx);
    let store = match state.pii_vault.store_for_ctx(&pctx.tenant_ctx) {
        Ok(s) => s,
        Err(e) => {
            return jcs_problem_response(&e.to_problem_details().with_correlation_id(corr_id));
        }
    };

    let is_archive = query.mode.as_deref() == Some("archive");
    let read_res = if is_archive {
        let Some(purpose) = parse_archive_purpose(query.purpose.as_deref()) else {
            let prob = ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "statutory archive read requires an explicit allowed statutory purpose",
            )
            .with_status(403)
            .with_correlation_id(corr_id);
            return jcs_problem_response(&prob);
        };
        let req = ArchiveReadRequest {
            subject_id: subject_id.clone(),
            statutory_purpose: purpose,
            correlation_id: corr_id.clone(),
        };
        match store {
            ResolvedPiiVaultStore::Sqlite(s) => {
                state
                    .pii_vault
                    .service_for_read_or_create(s, Arc::clone(&state.custody))
                    .read_statutory_archive_pii(&authz, &req)
                    .await
            }
            ResolvedPiiVaultStore::Pg(p) => {
                state
                    .pii_vault
                    .service_for_read_or_create(p, Arc::clone(&state.custody))
                    .read_statutory_archive_pii(&authz, &req)
                    .await
            }
        }
    } else {
        let cipher_slot = if query.slot.as_deref() == Some("OPERATIONAL_PII") {
            CipherSlot::OperationalPii
        } else {
            CipherSlot::CorePii
        };
        let req = OperationalReadRequest {
            subject_id: subject_id.clone(),
            cipher_slot,
            correlation_id: corr_id.clone(),
        };
        match store {
            ResolvedPiiVaultStore::Sqlite(s) => {
                state
                    .pii_vault
                    .service_for_read_or_create(s, Arc::clone(&state.custody))
                    .read_subject_pii(&authz, &req)
                    .await
            }
            ResolvedPiiVaultStore::Pg(p) => {
                state
                    .pii_vault
                    .service_for_read_or_create(p, Arc::clone(&state.custody))
                    .read_subject_pii(&authz, &req)
                    .await
            }
        }
    };

    match read_res {
        Ok(plain_bytes) => {
            let payload_val: Value =
                serde_json::from_slice(&plain_bytes).unwrap_or_else(|_| json!({}));
            let env = SuccessEnvelope {
                data: json!({
                    "subjectId": subject_id,
                    "payload": payload_val,
                }),
                meta: ResponseMeta {
                    request_id: corr_id,
                    cmd_receipt_id: None,
                    idempotency_replayed: false,
                    policy_epoch: pctx.tenant_ctx.policy_epoch,
                    next_cursor: None,
                },
            };
            jcs_json_response(StatusCode::OK, &env, &[])
        }
        Err(err) => jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id)),
    }
}

async fn handle_upsert_party(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();
    let mut payload = pctx.parsed_body.clone();
    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("org")
        .to_owned();
    let party_id = payload
        .get("partyId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            PrefixedUlid::generate("pty").map_or_else(
                |_| "pty_01J00000000000000000000001".to_owned(),
                |u| u.to_string(),
            )
        });

    // Blocker 2 invariant: REMOVE raw `piiPayload` strictly BEFORE dispatching through CommandBus
    // so ZERO plaintext PII EVER enters `CommandBus`, `sys_outbox`, or `cmd_receipt`!
    let raw_pii_payload = payload
        .as_object_mut()
        .and_then(|obj| obj.remove("piiPayload"));

    let mut persisted_name = format!("Физлицо #{party_id}");
    let mut subject_id_opt = None;
    let partitioned_person = if kind == "person" {
        let subject_id = PrefixedUlid::generate("pii").map_or_else(
            |_| "pii_01J00000000000000000000001".to_owned(),
            |u| u.to_string(),
        );
        // Blocker 3 invariant: strictly partition statutory CORE_PII vs operational contacts
        // (`phone`, `email`, `notes`, etc.) BEFORE persisting anything!
        let raw_pii_bytes = raw_pii_payload
            .as_ref()
            .and_then(|v| canonicalize_jcs_bytes(v).ok())
            .map(zeroize::Zeroizing::new);
        let partitioned =
            match partition_person_pii_payload_bytes(raw_pii_bytes.as_deref().map(Vec::as_slice)) {
                Ok(p) => p,
                Err(err) => {
                    return jcs_problem_response(
                        &err.to_problem_details().with_correlation_id(corr_id),
                    );
                }
            };
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("partyId".to_owned(), Value::String(party_id.clone()));
            obj.insert("name".to_owned(), Value::String(persisted_name.clone()));
            obj.insert("piiSubjectId".to_owned(), Value::String(subject_id.clone()));
        }
        subject_id_opt = Some(subject_id);
        Some(partitioned)
    } else {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("partyId".to_owned(), Value::String(party_id.clone()));
        }
        if let Some(n) = pctx.parsed_body.get("name").and_then(Value::as_str) {
            persisted_name = n.to_owned();
        }
        None
    };

    let idem_key = pctx.idempotency_claim.as_ref().map_or_else(
        || format!("idem_party_upsert_{party_id}"),
        |c| c.idempotency_key.clone(),
    );

    // Dispatch sanitized CommandEnvelope through shared CommandBus (0 raw PII in outbox!).
    // When running behind Barrier 8 on PostgreSQL, co-commit `sys_outbox` + `cmd_receipt` CAS
    // atomically via `HttpTx2Bridge` using the sanitized response JCS (0 raw PII in cmd_receipt!).
    let cmd = CommandEnvelope {
        command_key: "org.party.upsert".to_owned(),
        idempotency_key: idem_key,
        payload,
    };
    let sanitized_response_preview = SuccessEnvelope {
        data: json!({
            "partyId": party_id,
            "kind": kind,
            "name": persisted_name,
            "piiSubjectId": subject_id_opt,
        }),
        meta: ResponseMeta {
            request_id: corr_id.clone(),
            cmd_receipt_id: None,
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    let cached_response_jcs =
        canonicalize_jcs_string(&sanitized_response_preview).unwrap_or_else(|_| "{}".to_owned());

    let receipt = if let Some(claim) = pctx.idempotency_claim.as_ref() {
        let bridge = HttpTx2Bridge::new(
            pctx.tenant_ctx.org_id.as_str().to_owned(),
            claim.idempotency_key.clone(),
            claim.lease_token.clone(),
            i32::from(StatusCode::CREATED.as_u16()),
            cached_response_jcs,
            pctx.held_shared_pod_permit,
            None,
        );
        match with_http_tx2_bridge(
            bridge.clone(),
            with_human_proof_ctx(
                pctx.human_actor_proof.clone(),
                state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
            ),
        )
        .await
        {
            Ok(r) => r,
            Err(prob) => {
                if prob.code != "aifina.sys.placement_fenced"
                    && bridge.take_committed().is_none()
                    && let Some(ref router) = state.placement_router
                {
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
                return jcs_problem_response(&prob.with_correlation_id(corr_id));
            }
        }
    } else {
        match with_human_proof_ctx(
            pctx.human_actor_proof.clone(),
            state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
        )
        .await
        {
            Ok(r) => r,
            Err(prob) => return jcs_problem_response(&prob.with_correlation_id(corr_id)),
        }
    };

    let now_secs = current_epoch_secs(&state);
    let now_ms = now_secs.saturating_mul(1000);
    let today_utc = utc_date_from_epoch_secs(now_secs);

    if let (Some(subject_id), Some((core_bytes, operational_bytes, blind_fields))) =
        (subject_id_opt.as_ref(), partitioned_person)
    {
        if let Err(err) = state
            .pii_vault
            .insert_party_for_ctx(
                &pctx.tenant_ctx,
                &party_id,
                "person",
                &persisted_name,
                Some(subject_id),
                now_ms,
            )
            .await
        {
            return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
        }

        if let Err(err) = state
            .pii_vault
            .create_person_subject_for_ctx(
                &pctx.tenant_ctx,
                Arc::clone(&state.custody),
                subject_id.clone(),
                Some(party_id.clone()),
                SubjectCategory::GphContractor,
                RetentionBasis::Fz402Nk5y,
                Some("2032-01-01".to_owned()),
                true,
                false,
                core_bytes,
                operational_bytes,
                blind_fields,
                now_ms,
                today_utc,
            )
            .await
        {
            return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
        }
    }

    let env = SuccessEnvelope {
        data: json!({
            "partyId": party_id,
            "kind": kind,
            "name": persisted_name,
            "piiSubjectId": subject_id_opt,
        }),
        meta: ResponseMeta {
            request_id: corr_id,
            cmd_receipt_id: Some(receipt.cmd_receipt_id.to_string()),
            idempotency_replayed: receipt.idempotency_replayed,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    jcs_json_response(StatusCode::CREATED, &env, &[])
}

fn parse_archive_purpose(raw: Option<&str>) -> Option<StatutoryArchivePurpose> {
    match raw? {
        "NDFL6_REPORT" => Some(StatutoryArchivePurpose::Ndfl6Report),
        "EFS1_REPORT" => Some(StatutoryArchivePurpose::Efs1Report),
        "FNS_DEMAND_ART93" => Some(StatutoryArchivePurpose::FnsDemandArt93),
        "ARCHIVE_125FZ_INSPECTION" => Some(StatutoryArchivePurpose::Archive125FzInspection),
        "LITIGATION_EVIDENCE" => Some(StatutoryArchivePurpose::LitigationEvidence),
        _ => None,
    }
}
