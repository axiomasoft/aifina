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

mod retention;
use retention::handle_register_retention_mandate;
use retention::handle_revoke_pii_subject;
mod parties;
use parties::handle_upsert_party;

use std::sync::Arc;

use aifina_core::{ActorKind, ProblemDetails, canonicalize_jcs_string, ulid::generate_id};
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

async fn resolve_id(
    state: &ApiState,
    pctx: &PipelineRequestContext,
    prefix: &'static str,
    supplied: Option<&str>,
) -> Result<String, Response<Body>> {
    if let Some(id) = supplied {
        return Ok(id.to_owned());
    }
    match generate_id(prefix) {
        Ok(id) => Ok(id),
        Err(error) => {
            release_claim_best_effort(state, pctx).await;
            Err(jcs_problem_response(&error.with_correlation_id(
                pctx.tenant_ctx.correlation_id.to_string(),
            )))
        }
    }
}

pub(super) async fn release_claim_best_effort(state: &ApiState, pctx: &PipelineRequestContext) {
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
