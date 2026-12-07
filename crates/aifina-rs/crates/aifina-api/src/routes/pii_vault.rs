//! P2.5 152-FZ PII Vault HTTP routes:
//! - `POST /api/v1/org/pii/subjects/{subjectId}/revoke` (`pii.subject.shred`, `HumanActorProof`,
//!   `SOD-10`, registered responsible-person RKN-179 signing credentials, write-ahead external WORM
//!   history append+fsync strictly before DB commit, RFC 9457 `423 aifina.archive.legal_hold_locked`
//!   on explicit full shred under hold)
//! - `POST /api/v1/org/pii/retention-mandates` (`pii.subject.shred`, `HumanActorProof`, registered
//!   responsible officer issues/persists an Ed25519-signed [`ScheduledRetentionMandate`] so the
//!   production expiry scheduler sweeps real organizations across restarts)
//! - `GET /api/v1/org/pii/subjects/{subjectId}` (`pii.subject.read` / `pii.statutory_archive.read`)
//! - `POST /api/v1/org/parties` (`CommandBus` + `PiiLedgerSanitizerMiddleware` -> `Физлицо #<party_id>`,
//!   strictly stripping `piiPayload` BEFORE `CommandBus` so ZERO raw PII reaches `sys_outbox` /
//!   `cmd_receipt`, strictly partitioning statutory `CORE_PII` vs operational `OPERATIONAL_PII`,
//!   zeroizing intermediate plaintext buffers, and co-committing `party_party` + `pii_vault_*` +
//!   `sys_outbox` + `cmd_receipt` atomically inside ONE transaction so failed creations NEVER cache
//!   `201 Created`)

use std::sync::Arc;

use aifina_core::{ActorKind, PrefixedUlid, ProblemDetails, canonicalize_jcs_string};
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    ArchiveReadRequest, CipherSlot, DestructionReasonCode, OperationalReadRequest,
    PiiVaultAuthzContext, PreparedSubjectBundle, RetentionBasis, ScheduledRetentionMandate,
    StatutoryArchivePurpose, SubjectCategory, partition_person_pii_payload_bytes,
};
use aifina_ports::CommandEnvelope;
use aifina_store_pg::{
    HttpTx2Bridge, PgTx2Hook, insert_person_party_and_subject_bundle_in_tx, with_http_tx2_bridge,
    with_pg_custody_context, with_pg_tx_hook,
};
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::{Zeroize, Zeroizing};

use crate::authz_cqrs::with_human_proof_ctx;
use crate::idempotency::StoredReceiptOutcome;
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
            "/api/v1/org/pii/retention-mandates",
            post(handle_register_retention_mandate),
        )
        .route(
            "/api/v1/org/pii/subjects/{subjectId}",
            get(handle_read_pii_subject),
        )
        .route("/api/v1/org/parties", post(handle_upsert_party))
}

/// Drop guard recursively wiping every [`Value::String`] inside a removed JSON subtree (`Major 7`).
struct ZeroizingJsonValueGuard(Option<Value>);

impl ZeroizingJsonValueGuard {
    fn new(val: Option<Value>) -> Self {
        Self(val)
    }

    fn as_ref(&self) -> Option<&Value> {
        self.0.as_ref()
    }
}

impl Drop for ZeroizingJsonValueGuard {
    fn drop(&mut self) {
        if let Some(ref mut v) = self.0 {
            zeroize_json_value_strings(v);
        }
    }
}

fn zeroize_json_value_strings(val: &mut Value) {
    match val {
        Value::String(s) => s.zeroize(),
        Value::Array(items) => {
            for item in items {
                zeroize_json_value_strings(item);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                zeroize_json_value_strings(v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn estimate_value_json_bytes(val: &Value) -> usize {
    match val {
        Value::Null | Value::Bool(_) => 5,
        Value::Number(_) => 24,
        Value::String(s) => s.len().saturating_mul(2).saturating_add(4),
        Value::Array(items) => items
            .iter()
            .map(|i| estimate_value_json_bytes(i).saturating_add(1))
            .sum::<usize>()
            .saturating_add(2),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| {
                k.len()
                    .saturating_mul(2)
                    .saturating_add(estimate_value_json_bytes(v))
                    .saturating_add(5)
            })
            .sum::<usize>()
            .saturating_add(2),
    }
}

async fn release_claim_best_effort(state: &ApiState, pctx: &PipelineRequestContext) {
    let Some(claim) = pctx.idempotency_claim.as_ref() else {
        return;
    };
    if let Some(ref router) = state.placement_router {
        let _ = router
            .release_idempotency_lease_tx1(
                &pctx.tenant_ctx,
                &state.admission_control,
                pctx.held_shared_pod_permit,
                &claim.idempotency_key,
                &claim.lease_token,
            )
            .await;
    } else {
        state.idempotency.release_lease(
            pctx.tenant_ctx.org_id.as_str(),
            &claim.command_key,
            &claim.idempotency_key,
            &claim.lease_token,
        );
    }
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
        release_claim_best_effort(&state, &pctx).await;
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
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&e.to_problem_details().with_correlation_id(corr_id));
        }
    };
    let signers = vec![registered_signer.to_rkn179_signer()];
    let signer_key = registered_signer.signing_key;

    let store = match state.pii_vault.store_for_ctx(&pctx.tenant_ctx) {
        Ok(s) => s,
        Err(e) => {
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&e.to_problem_details().with_correlation_id(corr_id));
        }
    };

    // Blocker 6 invariant: `service_for_signer` attaches the write-ahead external WORM sink
    // directly to `PiiDestructionOrchestrator`, which durably appends & fsyncs external WORM
    // history STRICTLY BEFORE committing Phase 4 DB destruction state!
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
            if let Some(claim) = pctx.idempotency_claim.as_ref()
                && state.placement_router.is_none()
            {
                let cached = canonicalize_jcs_string(&env).unwrap_or_else(|_| "{}".to_owned());
                let _ = state.idempotency.commit_cas(
                    pctx.tenant_ctx.org_id.as_str(),
                    &claim.command_key,
                    &claim.idempotency_key,
                    &claim.lease_token,
                    StoredReceiptOutcome::UnaryJson {
                        status_code: StatusCode::OK.as_u16(),
                        cached_response_jcs: cached,
                    },
                );
            }
            jcs_json_response(StatusCode::OK, &env, &[])
        }
        Err(err) => {
            release_claim_best_effort(&state, &pctx).await;
            jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id))
        }
    }
}

/// Registers and durably persists an Ed25519-signed [`ScheduledRetentionMandate`] issued by an
/// authenticated, MFA-verified, registered responsible human officer (`Major 6`).
async fn handle_register_retention_mandate(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();
    let now_secs = current_epoch_secs(&state);
    let authz = build_authz_ctx(&state, &pctx);

    if let Err(err) = authz.verify_shred_actor_and_mfa() {
        release_claim_best_effort(&state, &pctx).await;
        return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
    }

    let registered_signer = match state
        .pii_vault
        .resolve_responsible_signer(pctx.tenant_ctx.actor_id.as_str())
    {
        Ok(s) => s,
        Err(err) => {
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
        }
    };

    let body = &pctx.parsed_body;
    let valid_from_secs = body
        .get("validFromSecs")
        .and_then(Value::as_i64)
        .unwrap_or(now_secs);
    let Some(valid_until_secs) = body.get("validUntilSecs").and_then(Value::as_i64) else {
        release_claim_best_effort(&state, &pctx).await;
        let prob = ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "retention mandate registration requires integer `validUntilSecs`",
        )
        .with_correlation_id(corr_id);
        return jcs_problem_response(&prob);
    };
    let mandate_id = body
        .get("mandateId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            PrefixedUlid::generate("mnd")
                .map_or_else(|_| format!("mnd_{now_secs}"), |u| u.to_string())
        });

    let mandate = if let Some(sig_hex) = body
        .get("signatureHex")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ScheduledRetentionMandate {
            mandate_id,
            org_id: pctx.tenant_ctx.org_id.clone(),
            authorized_by_officer_id: pctx.tenant_ctx.actor_id.clone(),
            valid_from_secs,
            valid_until_secs,
            signature_hex: sig_hex.to_owned(),
        }
    } else {
        match ScheduledRetentionMandate::issue_signed(
            mandate_id,
            pctx.tenant_ctx.org_id.clone(),
            pctx.tenant_ctx.actor_id.clone(),
            valid_from_secs,
            valid_until_secs,
            &registered_signer.signing_key,
        ) {
            Ok(m) => m,
            Err(err) => {
                release_claim_best_effort(&state, &pctx).await;
                return jcs_problem_response(
                    &err.to_problem_details().with_correlation_id(corr_id),
                );
            }
        }
    };

    if let Err(err) = state
        .pii_vault
        .register_retention_mandate(mandate.clone(), now_secs)
    {
        release_claim_best_effort(&state, &pctx).await;
        return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
    }

    let env = SuccessEnvelope {
        data: json!({
            "mandateId": mandate.mandate_id,
            "orgId": mandate.org_id.as_str(),
            "authorizedByOfficerId": mandate.authorized_by_officer_id.as_str(),
            "validFromSecs": mandate.valid_from_secs,
            "validUntilSecs": mandate.valid_until_secs,
            "signatureHex": mandate.signature_hex,
        }),
        meta: ResponseMeta {
            request_id: corr_id,
            cmd_receipt_id: pctx
                .idempotency_claim
                .as_ref()
                .map(|c| c.cmd_receipt_id.to_string()),
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    let cached_jcs = canonicalize_jcs_string(&env).unwrap_or_else(|_| "{}".to_owned());

    if let Some(claim) = pctx.idempotency_claim.as_ref() {
        if let Some(ref router) = state.placement_router {
            let cmd = CommandEnvelope {
                command_key: "org.pii.retention_mandate.register".to_owned(),
                idempotency_key: claim.idempotency_key.clone(),
                payload: json!({
                    "mandateId": mandate.mandate_id,
                    "authorizedByOfficerId": mandate.authorized_by_officer_id.as_str(),
                    "validFromSecs": mandate.valid_from_secs,
                    "validUntilSecs": mandate.valid_until_secs,
                }),
            };
            let bridge = HttpTx2Bridge::new(
                pctx.tenant_ctx.org_id.as_str().to_owned(),
                claim.idempotency_key.clone(),
                claim.lease_token.clone(),
                i32::from(StatusCode::CREATED.as_u16()),
                cached_jcs,
                pctx.held_shared_pod_permit,
                None,
            );
            if let Err(prob) = with_http_tx2_bridge(
                bridge.clone(),
                with_human_proof_ctx(
                    pctx.human_actor_proof.clone(),
                    state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
                ),
            )
            .await
            {
                if prob.code != "aifina.sys.placement_fenced" && bridge.take_committed().is_none() {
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
                return jcs_problem_response(&prob);
            }
        } else {
            let _ = state.idempotency.commit_cas(
                pctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
                StoredReceiptOutcome::UnaryJson {
                    status_code: StatusCode::CREATED.as_u16(),
                    cached_response_jcs: cached_jcs,
                },
            );
        }
    }

    jcs_json_response(StatusCode::CREATED, &env, &[])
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

struct PreparedPersonPartyWrite {
    party_id: String,
    party_kind: String,
    party_name: String,
    bundle: PreparedSubjectBundle,
    created_at_ms: i64,
}

async fn handle_upsert_party(
    State(state): State<Arc<ApiState>>,
    Extension(mut pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();

    // Blocker 2 & Major 7 invariant: MOVE raw `piiPayload` out of `pctx.parsed_body` directly
    // (0 extra plaintext clones!) into a drop-zeroizing guard strictly BEFORE CommandBus dispatch
    // so ZERO plaintext PII EVER enters `CommandBus`, `sys_outbox`, or `cmd_receipt`!
    let raw_pii_guard = ZeroizingJsonValueGuard::new(
        pctx.parsed_body
            .as_object_mut()
            .and_then(|obj| obj.remove("piiPayload")),
    );
    let mut payload = std::mem::replace(&mut pctx.parsed_body, Value::Null);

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

    let now_secs = current_epoch_secs(&state);
    let now_ms = now_secs.saturating_mul(1000);
    let today_utc = utc_date_from_epoch_secs(now_secs);

    let mut persisted_name = format!("Физлицо #{party_id}");
    let mut subject_id_opt = None;
    let prepared_person_write: Option<Arc<PreparedPersonPartyWrite>> = if kind == "person" {
        let subject_id = PrefixedUlid::generate("pii").map_or_else(
            |_| "pii_01J00000000000000000000001".to_owned(),
            |u| u.to_string(),
        );
        // Blocker 3 & Major 7 invariant: serialize raw `piiPayload` directly into a `Zeroizing<Vec<u8>>`
        // buffer, strictly partition statutory `CORE_PII` vs operational contacts (`phone`,
        // `mobilePhone`, `email`, `notes`, etc.) using the zeroizing parser, and immediately drop
        // the guarded raw JSON subtree!
        let raw_pii_bytes: Option<Zeroizing<Vec<u8>>> = match raw_pii_guard.as_ref() {
            Some(v) => {
                let mut buf =
                    Zeroizing::new(Vec::with_capacity(estimate_value_json_bytes(v).max(64)));
                if let Err(e) = serde_json::to_writer(&mut *buf, v) {
                    drop(raw_pii_guard);
                    release_claim_best_effort(&state, &pctx).await;
                    let prob = ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("failed to encode person piiPayload: {e}"),
                    )
                    .with_correlation_id(corr_id);
                    return jcs_problem_response(&prob);
                }
                Some(buf)
            }
            None => None,
        };
        drop(raw_pii_guard);

        let (core_bytes, operational_bytes, blind_fields) =
            match partition_person_pii_payload_bytes(raw_pii_bytes.as_deref().map(Vec::as_slice)) {
                Ok(p) => p,
                Err(err) => {
                    release_claim_best_effort(&state, &pctx).await;
                    return jcs_problem_response(
                        &err.to_problem_details().with_correlation_id(corr_id),
                    );
                }
            };
        drop(raw_pii_bytes);

        let bundle = match state.pii_vault.prepare_person_subject_bundle_for_ctx(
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
        ) {
            Ok(b) => b,
            Err(err) => {
                release_claim_best_effort(&state, &pctx).await;
                return jcs_problem_response(
                    &err.to_problem_details().with_correlation_id(corr_id),
                );
            }
        };

        if let Some(obj) = payload.as_object_mut() {
            // Wipe raw person name from the sanitized command payload before overwriting with surrogate.
            if let Some(mut old_name) = obj.remove("name") {
                zeroize_json_value_strings(&mut old_name);
            }
            obj.insert("partyId".to_owned(), Value::String(party_id.clone()));
            obj.insert("name".to_owned(), Value::String(persisted_name.clone()));
            obj.insert("piiSubjectId".to_owned(), Value::String(subject_id.clone()));
        }
        subject_id_opt = Some(subject_id);
        Some(Arc::new(PreparedPersonPartyWrite {
            party_id: party_id.clone(),
            party_kind: "person".to_owned(),
            party_name: persisted_name.clone(),
            bundle,
            created_at_ms: now_ms,
        }))
    } else {
        drop(raw_pii_guard);
        if let Some(n) = payload.get("name").and_then(Value::as_str) {
            persisted_name = n.to_owned();
        }
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("partyId".to_owned(), Value::String(party_id.clone()));
        }
        None
    };

    let idem_key = pctx.idempotency_claim.as_ref().map_or_else(
        || format!("idem_party_upsert_{party_id}"),
        |c| c.idempotency_key.clone(),
    );

    // Blocker 2 regression fix:
    // - On PostgreSQL: attach a `PgTx2Hook` inserting `party_party` + `pii_vault_*` inside the
    //   EXACT SAME PostgreSQL TX2 transaction as `sys_outbox` + `cmd_receipt` (`201 Created`).
    //   If either party or vault subject creation fails, PG rolls back the entire transaction
    //   and releases the TX1 lease — NEVER caching a broken `201 Created`!
    // - On standalone SQLite: run CommandBus validation, then atomically persist `party_party` +
    //   `pii_vault_*` in ONE `BEGIN IMMEDIATE` transaction, and ONLY commit the `201 Created`
    //   idempotency receipt AFTER the vault subject is durably persisted!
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
            cmd_receipt_id: pctx
                .idempotency_claim
                .as_ref()
                .map(|c| c.cmd_receipt_id.to_string()),
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    let cached_response_jcs =
        canonicalize_jcs_string(&sanitized_response_preview).unwrap_or_else(|_| "{}".to_owned());

    let pg_tx_hook: Option<PgTx2Hook> = if state.pii_vault.is_pg_backed() {
        prepared_person_write.as_ref().map(|prep| {
            let prep_arc = Arc::clone(prep);
            let hook: PgTx2Hook = Arc::new(move |tx| {
                let p = Arc::clone(&prep_arc);
                Box::pin(async move {
                    insert_person_party_and_subject_bundle_in_tx(
                        tx,
                        &p.party_id,
                        &p.party_kind,
                        &p.party_name,
                        &p.bundle.subject,
                        &p.bundle.keys,
                        &p.bundle.ciphers,
                        &p.bundle.blind_indexes,
                        p.created_at_ms,
                    )
                    .await
                })
            });
            hook
        })
    } else {
        None
    };

    let receipt = if let Some(claim) = pctx.idempotency_claim.as_ref() {
        if state.placement_router.is_some() {
            let bridge = HttpTx2Bridge::new(
                pctx.tenant_ctx.org_id.as_str().to_owned(),
                claim.idempotency_key.clone(),
                claim.lease_token.clone(),
                i32::from(StatusCode::CREATED.as_u16()),
                cached_response_jcs.clone(),
                pctx.held_shared_pod_permit,
                pg_tx_hook,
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
                    {
                        release_claim_best_effort(&state, &pctx).await;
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
                Err(prob) => {
                    release_claim_best_effort(&state, &pctx).await;
                    return jcs_problem_response(&prob.with_correlation_id(corr_id));
                }
            }
        }
    } else if let Some(hook) = pg_tx_hook {
        match with_pg_tx_hook(
            hook,
            with_human_proof_ctx(
                pctx.human_actor_proof.clone(),
                state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
            ),
        )
        .await
        {
            Ok(r) => r,
            Err(prob) => return jcs_problem_response(&prob.with_correlation_id(corr_id)),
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

    // Standalone SQLite path: persist party + vault subject atomically BEFORE committing the
    // in-memory `201 Created` idempotency receipt!
    if !state.pii_vault.is_pg_backed() {
        if let Some(ref prep) = prepared_person_write
            && let Err(err) = state
                .pii_vault
                .insert_sqlite_person_party_and_subject_bundle(
                    &pctx.tenant_ctx,
                    &prep.party_id,
                    &prep.party_kind,
                    &prep.party_name,
                    &prep.bundle,
                    prep.created_at_ms,
                )
        {
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
        }
        if let Some(claim) = pctx.idempotency_claim.as_ref()
            && state.placement_router.is_none()
        {
            let _ = state.idempotency.commit_cas(
                pctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
                StoredReceiptOutcome::UnaryJson {
                    status_code: StatusCode::CREATED.as_u16(),
                    cached_response_jcs,
                },
            );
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
