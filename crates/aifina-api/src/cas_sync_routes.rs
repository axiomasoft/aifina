//! P2.3 HTTP routes for Resumable 1 MiB CAS (`HEAD`/`PATCH`/`Range`),
//! Offline Sync (`GET /api/v1/sync/deltas`, `POST /api/v1/sync/push` via `CommandBus`), and
//! Disaster Recovery Writer Claim (`POST /api/v1/authority/claim-dr-writer` via `CommandBus`).

use std::collections::HashMap;
use std::sync::Arc;

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_ports::CommandEnvelope;
use aifina_store_pg::{
    ClaimDisasterRecoveryWriterCommand, OfflineOutboxPushItem, OfflinePushOutcome, PullCursor,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, assert_offline_push_command_admissible,
    compute_tenant_cas_oid, derive_tenant_cas_salt, pull_tenant_deltas,
};

fn cas_tenant_master_salt() -> &'static [u8; 32] {
    static MASTER: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    MASTER.get_or_init(|| {
        let mut seed = [0u8; 32];
        let _ = getrandom::fill(&mut seed);
        seed
    })
}

/// Computes the per-tenant HMAC-SHA256 CAS OID for a content digest (`0` cross-tenant oracle).
pub(crate) fn tenant_hmac_cas_oid(tenant_id: &str, content_blake3_hex: &str) -> String {
    let salt = derive_tenant_cas_salt(cas_tenant_master_salt(), tenant_id);
    compute_tenant_cas_oid(&salt, content_blake3_hex.to_ascii_lowercase().as_bytes())
}
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};

use crate::middleware::PipelineRequestContext;
use crate::middleware::fenced_write_retry::RawCasChunkBytes;
use crate::router::ApiState;
use crate::wire::{JSON_CONTENT_TYPE, jcs_json_response, jcs_problem_response};

/// Initiates or deduplicates a resumable 1 MiB CAS upload session (`POST /api/v1/cas/uploads`).
pub(crate) async fn handle_cas_init_upload(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let Some(upload_id) = pctx.parsed_body.get("uploadId").and_then(|v| v.as_str()) else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "missing string `uploadId`",
        ));
    };
    let Some(blake3_hex) = pctx
        .parsed_body
        .get("expectedBlake3Hex")
        .and_then(|v| v.as_str())
    else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "missing string `expectedBlake3Hex`",
        ));
    };
    let total_bytes = match pctx.parsed_body.get("totalBytes") {
        Some(v) if v.as_str().and_then(|s| s.parse::<u64>().ok()).is_some() => {
            v.as_str().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0)
        }
        Some(v) if v.as_u64().is_some() => v.as_u64().unwrap_or(0),
        _ => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "missing valid `totalBytes`",
            ));
        }
    };

    let tenant_cas_oid = tenant_hmac_cas_oid(pctx.tenant_ctx.tenant_id.as_str(), blake3_hex);
    match state.cas_store.init_upload(
        pctx.tenant_ctx.org_id.as_str(),
        upload_id,
        blake3_hex,
        total_bytes,
    ) {
        Ok(meta) => jcs_json_response(
            StatusCode::CREATED,
            &meta,
            &[("X-Tenant-Cas-Oid", tenant_cas_oid)],
        ),
        Err(prob) => jcs_problem_response(&prob),
    }
}

/// Returns durable confirmed offset for resumable upload recovery (`HEAD /api/v1/cas/uploads/{uploadId}`).
pub(crate) async fn handle_cas_head_upload(
    State(state): State<Arc<ApiState>>,
    Path(upload_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    match state
        .cas_store
        .head_upload(pctx.tenant_ctx.org_id.as_str(), &upload_id)
    {
        Ok(meta) => {
            let cas_oid = tenant_hmac_cas_oid(
                pctx.tenant_ctx.tenant_id.as_str(),
                &meta.expected_blake3_hex,
            );
            Response::builder()
                .status(StatusCode::OK)
                .header("Upload-Offset", meta.confirmed_offset.to_string())
                .header("Upload-Length", meta.total_bytes.to_string())
                .header("Upload-Complete", meta.complete.to_string())
                .header("X-Upload-Blake3", meta.expected_blake3_hex)
                .header("X-Tenant-Cas-Oid", cas_oid)
                .body(Body::empty())
                .unwrap_or_else(crate::wire::wire_error_response)
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

/// Uploads one `<= 1 MiB` chunk (`PATCH /api/v1/cas/uploads/{uploadId}`) with `Upload-Offset` & `X-Chunk-Blake3`.
pub(crate) async fn handle_cas_patch_chunk(
    State(state): State<Arc<ApiState>>,
    Path(upload_id): Path<String>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
    raw_bytes_opt: Option<Extension<RawCasChunkBytes>>,
) -> Response<Body> {
    let Some(offset_str) = headers.get("Upload-Offset").and_then(|v| v.to_str().ok()) else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "missing required Upload-Offset header",
        ));
    };
    let Ok(offset) = offset_str.trim().parse::<u64>() else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "invalid Upload-Offset integer header",
        ));
    };
    let Some(chunk_blake3) = headers.get("X-Chunk-Blake3").and_then(|v| v.to_str().ok()) else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "missing required X-Chunk-Blake3 header",
        ));
    };
    let chunk = raw_bytes_opt.map(|Extension(r)| r.0).unwrap_or_default();

    match state.cas_store.patch_chunk(
        pctx.tenant_ctx.org_id.as_str(),
        &upload_id,
        offset,
        &chunk,
        chunk_blake3.trim(),
    ) {
        Ok(meta) => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header("Upload-Offset", meta.confirmed_offset.to_string())
            .header("Upload-Complete", meta.complete.to_string())
            .body(Body::empty())
            .unwrap_or_else(crate::wire::wire_error_response),
        Err(prob) => jcs_problem_response(&prob),
    }
}

/// Downloads a finalized CAS blob or exact RFC 9110 byte slice (`GET /api/v1/cas/{blobId}`).
/// Strictly validates `org_id` + 64-hex `blobId` through [`ResumableCasStore`] (0 path traversal!).
pub(crate) async fn handle_cas_get_blob(
    State(state): State<Arc<ApiState>>,
    Path(blob_id): Path<String>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let org_id = pctx.tenant_ctx.org_id.as_str();
    let tenant_cas_oid = tenant_hmac_cas_oid(pctx.tenant_ctx.tenant_id.as_str(), &blob_id);
    let total_len = match state.cas_store.blob_len(org_id, &blob_id) {
        Ok(len) => len,
        Err(prob) => return jcs_problem_response(&prob),
    };

    let range = match crate::wire::requested_byte_range(&headers, total_len) {
        Ok(range) => range,
        Err(response) => return response,
    };
    if let Some((start, end_inc)) = range {
        return match state
            .cas_store
            .read_blob_slice(org_id, &blob_id, start, end_inc)
        {
            Ok(slice) => Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(CONTENT_TYPE, "application/octet-stream")
                .header(ACCEPT_RANGES, "bytes")
                .header(
                    CONTENT_RANGE,
                    format!("bytes {start}-{end_inc}/{total_len}"),
                )
                .header(CONTENT_LENGTH, slice.len().to_string())
                .header("X-Tenant-Cas-Oid", tenant_cas_oid.as_str())
                .body(Body::from(slice))
                .unwrap_or_else(crate::wire::wire_error_response),
            Err(prob) => jcs_problem_response(&prob),
        };
    }

    if total_len == 0 {
        return Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(ACCEPT_RANGES, "bytes")
            .header(CONTENT_LENGTH, "0")
            .body(Body::empty())
            .unwrap_or_else(crate::wire::wire_error_response);
    }
    match state
        .cas_store
        .read_blob_slice(org_id, &blob_id, 0, total_len - 1)
    {
        Ok(all) => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(ACCEPT_RANGES, "bytes")
            .header(CONTENT_LENGTH, all.len().to_string())
            .header("X-Tenant-Cas-Oid", tenant_cas_oid.as_str())
            .body(Body::from(all))
            .unwrap_or_else(crate::wire::wire_error_response),
        Err(prob) => jcs_problem_response(&prob),
    }
}

/// Composite `(server_commit_seq, id)` Delta-Pull endpoint (`GET /api/v1/sync/deltas`).
pub(crate) async fn handle_sync_pull_deltas(
    State(state): State<Arc<ApiState>>,
    Query(params): Query<HashMap<String, String>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let Some(router) = &state.placement_router else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "PlacementRouter required for PG sync deltas",
        ));
    };
    let seq = params
        .get("serverCommitSeq")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let last_id = params.get("lastEntityId").cloned().unwrap_or_default();
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(500);

    if let Some(cursor_tenant) = params.get("tenantId")
        && cursor_tenant != pctx.tenant_ctx.tenant_id.as_str()
    {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.sync.cursor_tenant_mismatch",
            "sync cursor belongs to a different tenant",
        ));
    }
    if let Some(cursor_org) = params.get("orgId")
        && cursor_org != pctx.tenant_ctx.org_id.as_str()
    {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.sync.cursor_org_mismatch",
            "sync cursor belongs to a different organization",
        ));
    }
    if let Some(raw_sv) = params.get("schemaVersion") {
        let parsed = raw_sv.parse::<u32>().ok();
        if parsed != Some(aifina_store_pg::adapters::tenant_changelog::SYNC_SCHEMA_VERSION_CURRENT)
        {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.sync.schema_incompatible",
                "sync cursor schemaVersion is incompatible with this server",
            ));
        }
    }
    if seq < 0 {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "serverCommitSeq must be non-negative",
        ));
    }

    let route = match router.resolve(pctx.tenant_ctx.org_id.as_str()).await {
        Ok(r) => r,
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };
    let Some(pool) = router.rw_pool_for_pod(&route.pod_id) else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "pod rw pool unavailable",
        ));
    };
    let prologue = match TenantPrologueCtx::from_verified_tenant_ctx(
        &pctx.tenant_ctx,
        route.placement_epoch,
        false,
    ) {
        Ok(p) => p,
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };
    let mut tx = match TenantTx::begin(&pool, TenantTxPrologue::read(prologue)).await {
        Ok(t) => t,
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };
    let cursor = PullCursor {
        server_commit_seq: seq,
        last_entity_id: last_id,
    };
    let page = match pull_tenant_deltas(tx.conn(), pctx.tenant_ctx.org_id.as_str(), &cursor, limit)
        .await
    {
        Ok(p) => p,
        Err(e) => {
            let sanitized = aifina_store_pg::sanitize_sqlx_error_without_sql(&e);
            return jcs_problem_response(&sanitized.to_problem_details());
        }
    };
    if let Err(e) = tx.commit().await {
        return jcs_problem_response(&e.to_problem_details());
    }
    jcs_json_response(StatusCode::OK, &page, &[])
}

/// Offline outbox push routed strictly through `CommandBus` (`POST /api/v1/sync/push`),
/// enforcing server-side command allowlist without relying on optional client mode fields.
pub(crate) async fn handle_sync_push(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    if let Some(op_str) = pctx.parsed_body.get("operation").and_then(|v| v.as_str())
        && matches!(
            op_str,
            "FiscalNumbering" | "PostDocument" | "ReverseEntry" | "ClosePeriod"
        )
    {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.sync.offline_authority_required",
            format!("operation `{op_str}` blocked on offline sync push without server authority"),
        ));
    }

    let item: OfflineOutboxPushItem = match serde_json::from_value(pctx.parsed_body.clone()) {
        Ok(i) => i,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid OfflineOutboxPushItem JSON: {e}"),
            ));
        }
    };
    if let Err(prob) = assert_offline_push_command_admissible(&item.command_type) {
        return jcs_problem_response(&prob);
    }

    let env = CommandEnvelope {
        command_key: "sync.push".to_owned(),
        idempotency_key: item.idempotency_key.clone(),
        payload: pctx.parsed_body.clone(),
    };
    match state.command_bus.dispatch(&pctx.tenant_ctx, env).await {
        Ok(receipt) => {
            let outcome: OfflinePushOutcome = serde_json::from_value(receipt.data.clone())
                .unwrap_or(OfflinePushOutcome {
                    cmd_receipt_id: receipt.cmd_receipt_id.to_string(),
                    status_code: i32::from(receipt.status_code),
                    response_jcs: canonicalize_jcs_string(&receipt.data)
                        .unwrap_or_else(|_| "{}".to_owned()),
                    server_commit_seq: None,
                    replayed: receipt.idempotency_replayed,
                });
            let jcs = canonicalize_jcs_string(&outcome).unwrap_or_else(|_| "{}".to_owned());
            let hv = HeaderValue::from_static(if outcome.replayed { "true" } else { "false" });
            Response::builder()
                .status(StatusCode::from_u16(receipt.status_code).unwrap_or(StatusCode::OK))
                .header(CONTENT_TYPE, JSON_CONTENT_TYPE)
                .header("X-Idempotency-Replayed", hv)
                .body(Body::from(jcs.into_bytes()))
                .unwrap_or_else(crate::wire::wire_error_response)
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

/// Admits `ClaimDisasterRecoveryWriterCommand` strictly through `CommandBus` with
/// `HumanActorProof` + owner recovery key (`POST /api/v1/authority/claim-dr-writer`, exempt from
/// ordinary `423` mutation block; tenant/org/actor context derived strictly from `PipelineRequestContext`).
pub(crate) async fn handle_claim_dr_writer(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct HttpClearanceDto {
        promoted_lineage_id: String,
        reconciled_effect_seq: i64,
        issued_at_ms: i64,
        signature_ed25519_hex: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct HttpClaimDrDto {
        proposed_active_lineage_id: String,
        recovery_nonce: String,
        owner_recovery_signature_hex: String,
        signed_clearance: Option<HttpClearanceDto>,
    }

    let dto: HttpClaimDrDto = match serde_json::from_value(pctx.parsed_body.clone()) {
        Ok(c) => c,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid claim-dr-writer JSON: {e}"),
            ));
        }
    };
    let Some(human_proof) = pctx.human_actor_proof.clone() else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "ClaimDisasterRecoveryWriterCommand requires fresh HumanActorProof",
        ));
    };
    let org_id = pctx.tenant_ctx.org_id.as_str().to_owned();
    let dr_idem_key = format!("dr_claim:{}:{}", org_id, dto.recovery_nonce);
    let cmd = ClaimDisasterRecoveryWriterCommand {
        org_id: org_id.clone(),
        proposed_active_lineage_id: dto.proposed_active_lineage_id,
        human_proof,
        recovery_nonce: dto.recovery_nonce,
        owner_recovery_signature_hex: dto.owner_recovery_signature_hex,
        signed_clearance: dto.signed_clearance.map(|c| {
            aifina_store_pg::SignedReconciliationClearance {
                org_id: org_id.clone(),
                promoted_lineage_id: c.promoted_lineage_id,
                reconciled_effect_seq: c.reconciled_effect_seq,
                cleared_by_actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
                issued_at_ms: c.issued_at_ms,
                signature_ed25519_hex: c.signature_ed25519_hex,
            }
        }),
    };
    let payload = match serde_json::to_value(&cmd) {
        Ok(v) => v,
        Err(e) => {
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("serialize ClaimDisasterRecoveryWriterCommand failed: {e}"),
            ));
        }
    };
    let env = CommandEnvelope {
        command_key: "authority.claim_dr_writer".to_owned(),
        idempotency_key: dr_idem_key,
        payload,
    };

    match state.command_bus.dispatch(&pctx.tenant_ctx, env).await {
        Ok(receipt) => {
            let epoch = pctx.rls_prologue.placement_epoch;
            if state.placement_router.is_some() || state.is_authority_enforcement_enabled() {
                let now_ms = crate::middleware::current_epoch_secs(&state).saturating_mul(1000);
                if let Err(problem) = state
                    .verify_authority_boot_admission(&pctx.tenant_ctx, epoch, None, now_ms)
                    .await
                {
                    // The claim is committed. Return its receipt while the failed check fences traffic.
                    tracing::warn!(org_id, code = %problem.code, "Promoted writer remains fenced");
                }
            } else {
                state.clear_org_authority_fence(&org_id);
                state.mark_org_boot_verified(&org_id, "", epoch);
            }
            jcs_json_response(StatusCode::OK, &receipt.data, &[])
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}
