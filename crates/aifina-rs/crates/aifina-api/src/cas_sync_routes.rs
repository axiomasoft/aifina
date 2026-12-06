//! P2.3 HTTP routes for Resumable 1 MiB CAS (`HEAD`/`PATCH`/`Range`),
//! Offline Sync (`GET /api/v1/sync/deltas`, `POST /api/v1/sync/push`), and
//! Disaster Recovery Writer Claim (`POST /api/v1/authority/claim-dr-writer`).

use std::collections::HashMap;
use std::sync::Arc;

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_store_pg::{
    ClaimDisasterRecoveryWriterCommand, OfflineOutboxPushItem, OfflineSyncOperation, PullCursor,
    RuntimeAuthorityGuard, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    assert_cloud_offline_allowed, pull_tenant_deltas, push_outbox_t14_idempotent,
};
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};

use crate::idempotency::parse_single_byte_range;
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

    match state.cas_store.init_upload(
        pctx.tenant_ctx.org_id.as_str(),
        upload_id,
        blake3_hex,
        total_bytes,
    ) {
        Ok(meta) => jcs_json_response(StatusCode::CREATED, &meta, &[]),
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
        Ok(meta) => Response::builder()
            .status(StatusCode::OK)
            .header("Upload-Offset", meta.confirmed_offset.to_string())
            .header("Upload-Length", meta.total_bytes.to_string())
            .header("Upload-Complete", meta.complete.to_string())
            .header("X-Upload-Blake3", meta.expected_blake3_hex)
            .body(Body::empty())
            .unwrap_or_else(|_| Response::new(Body::empty())),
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
            .unwrap_or_else(|_| Response::new(Body::empty())),
        Err(prob) => jcs_problem_response(&prob),
    }
}

/// Downloads a finalized CAS blob or exact RFC 9110 byte slice (`GET /api/v1/cas/{blobId}`).
pub(crate) async fn handle_cas_get_blob(
    State(state): State<Arc<ApiState>>,
    Path(blob_id): Path<String>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let org_id = pctx.tenant_ctx.org_id.as_str();
    let final_path = state
        .cas_store
        .final_blob_path(org_id, &blob_id.to_ascii_lowercase());
    let Ok(meta) = std::fs::metadata(&final_path) else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.resource.not_found",
            format!("CAS blob `{blob_id}` not found"),
        ));
    };
    let total_len = meta.len();

    if let Some(range_hdr) = headers.get(RANGE).and_then(|v| v.to_str().ok()) {
        let Some((start, end_inc)) = parse_single_byte_range(range_hdr, total_len) else {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(CONTENT_RANGE, format!("bytes */{total_len}"))
                .body(Body::empty())
                .unwrap_or_else(|_| Response::new(Body::empty()));
        };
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
                .body(Body::from(slice))
                .unwrap_or_else(|_| Response::new(Body::empty())),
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
            .unwrap_or_else(|_| Response::new(Body::empty()));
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
            .body(Body::from(all))
            .unwrap_or_else(|_| Response::new(Body::empty())),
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
            return jcs_problem_response(&ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                e.to_string(),
            ));
        }
    };
    if let Err(e) = tx.commit().await {
        return jcs_problem_response(&e.to_problem_details());
    }
    jcs_json_response(StatusCode::OK, &page, &[])
}

/// Offline outbox push & `Cloud-Offline` guard (`POST /api/v1/sync/push`).
pub(crate) async fn handle_sync_push(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    if let Some(mode) = pctx.parsed_body.get("syncMode").and_then(|v| v.as_str())
        && let Some(op_str) = pctx.parsed_body.get("operation").and_then(|v| v.as_str())
    {
        let op = match op_str {
            "FiscalNumbering" => Some(OfflineSyncOperation::FiscalNumbering),
            "PostDocument" => Some(OfflineSyncOperation::PostDocument),
            "ReverseEntry" => Some(OfflineSyncOperation::ReverseEntry),
            "ClosePeriod" => Some(OfflineSyncOperation::ClosePeriod),
            _ => None,
        };
        if let Some(o) = op
            && let Err(prob) = assert_cloud_offline_allowed(mode, o)
        {
            return jcs_problem_response(&prob);
        }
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
    let Some(router) = &state.placement_router else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "PlacementRouter required for sync push",
        ));
    };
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
    let tx = match TenantTx::begin(&pool, TenantTxPrologue::write(prologue)).await {
        Ok(t) => t,
        Err(e) => return jcs_problem_response(&e.to_problem_details()),
    };
    let now_ms = jiff::Timestamp::now().as_millisecond();
    match push_outbox_t14_idempotent(tx, &item, now_ms / 1000, now_ms).await {
        Ok(outcome) => {
            let jcs = canonicalize_jcs_string(&outcome).unwrap_or_else(|_| "{}".to_owned());
            let hv = HeaderValue::from_static(if outcome.replayed { "true" } else { "false" });
            Response::builder()
                .status(StatusCode::from_u16(outcome.status_code as u16).unwrap_or(StatusCode::OK))
                .header(CONTENT_TYPE, JSON_CONTENT_TYPE)
                .header("X-Idempotency-Replayed", hv)
                .body(Body::from(jcs.into_bytes()))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

/// Admits `ClaimDisasterRecoveryWriterCommand` with `HumanActorProof` + owner recovery key
/// (`POST /api/v1/authority/claim-dr-writer`, exempt from ordinary `423` mutation block;
/// tenant/org/actor context derived strictly from `PipelineRequestContext` per Boundary-Free Law).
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
    let Some((anchor, gateway, owner_pubkey)) = state.authority_dr_deps() else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "authority anchor/gateway/owner recovery key not configured",
        ));
    };
    let Some(router) = &state.placement_router else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "PlacementRouter required for DR promotion",
        ));
    };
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
    let now_ms = jiff::Timestamp::now().as_millisecond();
    match RuntimeAuthorityGuard::claim_disaster_recovery_writer(
        &pool,
        &pctx.tenant_ctx,
        route.placement_epoch,
        anchor.as_ref(),
        gateway.as_ref(),
        &owner_pubkey,
        &cmd,
        now_ms,
    )
    .await
    {
        Ok(rep) => {
            state.clear_org_authority_fence(pctx.tenant_ctx.org_id.as_str());
            jcs_json_response(
                StatusCode::OK,
                &serde_json::json!({
                    "originLineageId": rep.origin_lineage_id,
                    "activeLineageId": rep.active_lineage_id,
                    "promotedWriterEpoch": rep.promoted_writer_epoch.to_string(),
                    "reconciledCount": rep.reconciled_count,
                    "quarantinedCount": rep.quarantined_count,
                }),
                &[],
            )
        }
        Err(err) => jcs_problem_response(&err.to_problem_details()),
    }
}
