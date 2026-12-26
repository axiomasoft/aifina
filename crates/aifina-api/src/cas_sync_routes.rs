//! P2.3 HTTP routes for Resumable 1 MiB CAS (`HEAD`/`PATCH`/`Range`),
//! Offline Sync (`GET /api/v1/sync/deltas`, `POST /api/v1/sync/push` via `CommandBus`), and
//! Disaster Recovery Writer Claim (`POST /api/v1/authority/claim-dr-writer` via `CommandBus`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use aifina_core::{ProblemDetails, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_ports::CommandEnvelope;
use aifina_store_pg::{
    ClaimDisasterRecoveryWriterCommand, OfflineOutboxPushItem, OfflinePushOutcome, PullCursor,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, assert_offline_push_command_admissible,
    compute_tenant_cas_oid, derive_tenant_cas_salt, pull_tenant_deltas,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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

/// Explicit synchronization profile distinguishing final local commit, online-only
/// (no offline queue), and deferred cloud-replica outbox delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncProfileMode {
    /// Standalone local database: writes produce a final local receipt, not a cloud queue push.
    LocalAutonomous,
    /// Online-only mode without an offline queue: autonomous offline writes are forbidden.
    CloudOnline,
    /// Deferred replica push: allowlisted drafts/requests await server confirmation.
    CloudReplica,
}

impl SyncProfileMode {
    /// Parses a wire mode identifier strictly (case-sensitive canonical enum names).
    fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        match raw.trim() {
            "LOCAL_AUTONOMOUS" => Ok(Self::LocalAutonomous),
            "CLOUD_ONLINE" => Ok(Self::CloudOnline),
            "CLOUD_REPLICA" => Ok(Self::CloudReplica),
            other => Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("unknown syncMode `{other}`"),
            )
            .with_status(422)),
        }
    }

    /// Canonical wire label for headers and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LocalAutonomous => "LOCAL_AUTONOMOUS",
            Self::CloudOnline => "CLOUD_ONLINE",
            Self::CloudReplica => "CLOUD_REPLICA",
        }
    }
}

/// Distinguishes final local outcome, forbidden autonomous write, provisional
/// server-confirmation wait, and synced draft/reference update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPushFinality {
    /// Standalone local commit; not queued for cloud authority.
    FinalLocal,
    /// Online-only profile forbids autonomous offline queue pushes.
    OfflineWriteForbidden,
    /// `REQUEST_POST` accepted into queue; NOT a final `docs.post_primary` posting.
    PendingServerConfirmation,
    /// Draft/reference mutation accepted by server sync endpoint.
    SyncedDraft,
}

impl SyncPushFinality {
    /// Canonical value emitted in `X-Sync-Result-Status`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FinalLocal => "final_local",
            Self::OfflineWriteForbidden => "offline_write_forbidden",
            Self::PendingServerConfirmation => "pending_server_confirmation",
            Self::SyncedDraft => "synced_draft",
        }
    }
}

/// Resolves the effective [`SyncProfileMode`] from `X-Sync-Mode` header and optional body
/// `syncMode`, rejecting conflicting or unknown values without trusting client mode to bypass
/// server-side authority checks.
pub fn resolve_sync_profile_mode(
    header_mode: Option<&str>,
    body_mode: Option<&str>,
) -> Result<SyncProfileMode, ProblemDetails> {
    let parsed_header = header_mode.map(SyncProfileMode::parse).transpose()?;
    let parsed_body = body_mode.map(SyncProfileMode::parse).transpose()?;
    match (parsed_header, parsed_body) {
        (Some(h), Some(b)) if h != b => Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "conflicting X-Sync-Mode header and body syncMode",
        )
        .with_status(422)),
        (Some(h), _) => Ok(h),
        (None, Some(b)) => Ok(b),
        (None, None) => Ok(SyncProfileMode::CloudReplica),
    }
}

/// Classifies the finality of a sync push command for a given profile.
///
/// Direct `REQUEST_POST` acceptance is strictly `PendingServerConfirmation` and
/// never implies final posting.
#[must_use]
pub fn classify_push_finality(mode: SyncProfileMode, command_type: &str) -> SyncPushFinality {
    match mode {
        SyncProfileMode::LocalAutonomous => SyncPushFinality::FinalLocal,
        SyncProfileMode::CloudOnline => SyncPushFinality::OfflineWriteForbidden,
        SyncProfileMode::CloudReplica if command_type == "REQUEST_POST" => {
            SyncPushFinality::PendingServerConfirmation
        }
        SyncProfileMode::CloudReplica => SyncPushFinality::SyncedDraft,
    }
}

/// Verifies live `policy_epoch` and `staff_epoch` before exposing sync deltas or activating
/// deferred outbox pushes. On revocation, returns a redacted `403` containing zero document
/// or payload contents.
pub(crate) async fn assert_sync_access_admitted(
    state: &ApiState,
    pctx: &PipelineRequestContext,
) -> Result<(), ProblemDetails> {
    let revoked = || {
        ProblemDetails::from_code(
            "aifina.sync.permission_revoked",
            "sync access revoked; content withheld until re-admission",
        )
        .with_status(403)
    };
    if let Some((pol, stf)) = pctx.distributed_epochs {
        state
            .auth_epochs
            .verify_epoch("policy", pctx.tenant_ctx.org_id.as_str(), pol)
            .await
            .map_err(|_| revoked())?;
        state
            .auth_epochs
            .verify_epoch("staff", pctx.tenant_ctx.actor_id.as_str(), stf)
            .await
            .map_err(|_| revoked())?;
        return Ok(());
    }
    let active_policy = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
    if pctx.tenant_ctx.policy_epoch != active_policy {
        return Err(revoked());
    }
    let active_staff = state.current_staff_epoch(&pctx.tenant_ctx.actor_id);
    if pctx.tenant_ctx.staff_epoch < active_staff {
        return Err(revoked());
    }
    Ok(())
}

/// Composite `(server_commit_seq, id)` Delta-Pull endpoint (`GET /api/v1/sync/deltas`).
pub(crate) async fn handle_sync_pull_deltas(
    State(state): State<Arc<ApiState>>,
    Query(params): Query<HashMap<String, String>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    if let Err(prob) = assert_sync_access_admitted(&state, &pctx).await {
        return jcs_problem_response(&prob);
    }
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
/// enforcing live access admission, sync profile boundaries, and server-side command
/// allowlist without relying on optional client mode fields to bypass authority.
pub(crate) async fn handle_sync_push(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    if let Err(prob) = assert_sync_access_admitted(&state, &pctx).await {
        return jcs_problem_response(&prob);
    }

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

    let header_mode = headers.get("X-Sync-Mode").and_then(|v| v.to_str().ok());
    let body_mode = pctx.parsed_body.get("syncMode").and_then(|v| v.as_str());
    let sync_mode = match resolve_sync_profile_mode(header_mode, body_mode) {
        Ok(m) => m,
        Err(prob) => return jcs_problem_response(&prob),
    };
    match sync_mode {
        SyncProfileMode::CloudOnline => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.sync.offline_queue_disabled",
                    "autonomous offline push is forbidden in CLOUD_ONLINE mode",
                )
                .with_status(409),
            );
        }
        SyncProfileMode::LocalAutonomous => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.sync.local_autonomous_mode",
                    "LOCAL_AUTONOMOUS commits are final locally and must not enter cloud replica push",
                )
                .with_status(409),
            );
        }
        SyncProfileMode::CloudReplica => {}
    }

    if let Some(raw_reconcile) = pctx.parsed_body.get("reconciliation") {
        let req: TwoDeviceReconcileRequest = match serde_json::from_value(raw_reconcile.clone()) {
            Ok(r) => r,
            Err(e) => {
                return jcs_problem_response(
                    &ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid reconciliation payload: {e}"),
                    )
                    .with_status(422),
                );
            }
        };
        return match reconcile_two_device_edits_authorized(&state, &pctx, &req).await {
            Ok(TwoDeviceReconcileOutcome::Merged {
                revision,
                document,
                merge_history,
            }) => {
                dispatch_merged_reconciliation(
                    &state,
                    &pctx,
                    sync_mode,
                    &req,
                    revision,
                    document,
                    merge_history,
                )
                .await
            }
            Ok(outcome @ TwoDeviceReconcileOutcome::NeedsExplicitChoice { .. }) => {
                jcs_json_response(
                    StatusCode::CONFLICT,
                    &outcome,
                    &[
                        ("X-Sync-Mode", sync_mode.as_str().to_owned()),
                        ("X-Sync-Result-Status", "needs_explicit_choice".to_owned()),
                    ],
                )
            }
            Err(prob) => jcs_problem_response(&prob),
        };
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

    let finality = classify_push_finality(sync_mode, &item.command_type);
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
                .header("X-Sync-Mode", sync_mode.as_str())
                .header("X-Sync-Result-Status", finality.as_str())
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

/// Device side selected explicitly when resolving a concurrent field/amount conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeDeviceSide {
    /// First device's edit.
    DeviceA,
    /// Second device's edit.
    DeviceB,
}

/// How one path participated in two-device reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeResolutionKind {
    /// Only one device changed the path; merged without conflict.
    AutoMergedIndependent,
    /// Both devices changed the path to the identical canonical value.
    AutoConvergedSameValue,
    /// Concurrent monetary conflict resolved by explicit human choice.
    ExplicitAmountChoice,
    /// Concurrent non-monetary conflict resolved by explicit human choice.
    ExplicitValueChoice,
}

/// Audit entry kept in the reconciliation history readable by both devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeHistoryEntry {
    /// Dotted field path inside the document.
    pub path: String,
    /// Resolution kind applied.
    pub kind: MergeResolutionKind,
    /// Device selected (for auto-merge of one side or explicit choice).
    pub chosen_side: Option<MergeDeviceSide>,
    /// Canonical JCS of the base value (`None` when absent).
    pub base_jcs: Option<String>,
    /// Canonical JCS of device A's value (`None` when absent).
    pub device_a_jcs: Option<String>,
    /// Canonical JCS of device B's value (`None` when absent).
    pub device_b_jcs: Option<String>,
    /// Canonical JCS of the resulting merged value (`None` when removed).
    pub merged_jcs: Option<String>,
}

/// Conflict held until an explicit choice is provided (never resolved by device clock).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingFieldConflict {
    /// Dotted field path where both devices diverged.
    pub path: String,
    /// True when the path holds a monetary `{ "minor": "...", "currency": "..." }` value.
    pub is_money: bool,
    /// Canonical JCS of the base value.
    pub base_jcs: Option<String>,
    /// Canonical JCS of device A's candidate.
    pub device_a_jcs: Option<String>,
    /// Canonical JCS of device B's candidate.
    pub device_b_jcs: Option<String>,
}

/// Input for clock-independent three-way reconciliation of two device edits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TwoDeviceReconcileRequest {
    /// Common base revision shared by both devices (`>= 1`).
    pub base_revision: i64,
    /// Common base document JSON.
    pub base_doc: Value,
    /// Document edited on device A.
    pub device_a_doc: Value,
    /// Document edited on device B.
    pub device_b_doc: Value,
    /// Explicit per-path side selections required for concurrent conflicts.
    #[serde(default)]
    pub explicit_choices: BTreeMap<String, MergeDeviceSide>,
    /// Server verification map: expected canonical JCS for each explicit choice.
    /// Required (non-empty) for every `ExplicitAmountChoice`.
    #[serde(default)]
    pub expected_choice_jcs: BTreeMap<String, String>,
    /// Optional idempotency key for CommandBus persistence of the merged revision.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Optional target entity ID (falls back to top-level `targetEntityId` or `baseDoc.id`).
    #[serde(default)]
    pub target_entity_id: Option<String>,
}

/// Outcome of two-device reconciliation (`Merged` or `NeedsExplicitChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TwoDeviceReconcileOutcome {
    /// All independent changes merged and all conflicts explicitly chosen.
    #[serde(rename_all = "camelCase")]
    Merged {
        /// New authoritative revision (`base_revision + 1`).
        revision: i64,
        /// Resulting canonical document readable by both devices.
        document: Value,
        /// Full ordered merge history readable by both devices.
        merge_history: Vec<MergeHistoryEntry>,
    },
    /// At least one concurrent edit (e.g. amount) still requires explicit choice.
    #[serde(rename_all = "camelCase")]
    NeedsExplicitChoice {
        /// Common base revision (not advanced until all conflicts are resolved).
        base_revision: i64,
        /// Partial document with independent merges applied and conflicted paths held at base.
        partial_document: Value,
        /// Unresolved conflicts requiring explicit human selection.
        pending_conflicts: Vec<PendingFieldConflict>,
        /// History of independent merges already applied.
        merge_history: Vec<MergeHistoryEntry>,
    },
}

fn is_money_key(path: &str) -> bool {
    let leaf = path.rsplit('.').next().unwrap_or(path);
    matches!(
        leaf.to_ascii_lowercase().as_str(),
        "amount"
            | "total"
            | "price"
            | "tax"
            | "sum"
            | "linetotal"
            | "line_total"
            | "unitprice"
            | "unit_price"
            | "netamount"
            | "net_amount"
            | "grossamount"
            | "gross_amount"
    )
}

fn is_valid_money_object(obj: &Map<String, Value>) -> Option<bool> {
    if obj.len() != 2 || !obj.contains_key("minor") || !obj.contains_key("currency") {
        return None;
    }
    let valid_minor = obj
        .get("minor")
        .and_then(Value::as_str)
        .is_some_and(|s| s.parse::<i64>().is_ok());
    let valid_currency = obj
        .get("currency")
        .and_then(Value::as_str)
        .is_some_and(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()));
    Some(valid_minor && valid_currency)
}

fn validate_money_encoding(path: &str, value: &Value) -> Result<(), ProblemDetails> {
    match value {
        Value::Number(_) if is_money_key(path) => Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("monetary path `{path}` must use string minor units, not JSON number"),
        )
        .with_status(422)),
        Value::Object(obj) => {
            if let Some(valid) = is_valid_money_object(obj) {
                if !valid {
                    return Err(ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid money encoding at `{path}`"),
                    )
                    .with_status(422));
                }
                return Ok(());
            }
            for (k, v) in obj {
                let child = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                validate_money_encoding(&child, v)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                validate_money_encoding(&format!("{path}[{idx}]"), item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn is_money_leaf(path: &str, val: Option<&Value>) -> bool {
    is_money_key(path)
        || val
            .and_then(Value::as_object)
            .and_then(is_valid_money_object)
            .is_some()
}

fn canonical_opt(val: Option<&Value>) -> Result<Option<String>, ProblemDetails> {
    val.map(|v| {
        canonicalize_jcs_string(v).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                .with_status(422)
        })
    })
    .transpose()
}

fn is_plain_object(val: Option<&Value>) -> Option<&Map<String, Value>> {
    let obj = val?.as_object()?;
    if is_valid_money_object(obj).is_some() {
        return None;
    }
    Some(obj)
}

fn extract_array_item_key(item: &Value) -> Option<(&'static str, String)> {
    let obj = item.as_object()?;
    for field in ["id", "lineId", "lineNo"] {
        match obj.get(field) {
            Some(Value::String(s)) if !s.trim().is_empty() => return Some((field, s.clone())),
            Some(Value::Number(n)) if field == "lineNo" => {
                if let Some(i) = n.as_i64() {
                    return Some((field, i.to_string()));
                }
                if let Some(u) = n.as_u64() {
                    return Some((field, u.to_string()));
                }
            }
            _ => {}
        }
    }
    None
}

struct KeyedArrayView<'a> {
    key_field: Option<&'static str>,
    order: Vec<String>,
    items: BTreeMap<String, &'a Value>,
}

fn keyed_array_items<'a>(
    items: &'a [Value],
    expected_field: Option<&'static str>,
) -> Option<KeyedArrayView<'a>> {
    let mut field_name = expected_field;
    let mut order = Vec::with_capacity(items.len());
    let mut map = BTreeMap::new();
    for item in items {
        let (kfield, kval) = extract_array_item_key(item)?;
        match field_name {
            None => field_name = Some(kfield),
            Some(prev) if prev != kfield => return None,
            Some(_) => {}
        }
        if map.insert(kval.clone(), item).is_some() {
            return None;
        }
        order.push(kval);
    }
    Some(KeyedArrayView {
        key_field: field_name,
        order,
        items: map,
    })
}

#[allow(clippy::too_many_arguments)]
fn try_reconcile_keyed_arrays(
    path: &str,
    base: Option<&Value>,
    dev_a: Option<&Value>,
    dev_b: Option<&Value>,
    req: &TwoDeviceReconcileRequest,
    used_choices: &mut BTreeSet<String>,
    history: &mut Vec<MergeHistoryEntry>,
    pending: &mut Vec<PendingFieldConflict>,
) -> Result<Option<Value>, ProblemDetails> {
    let (Some(ba), Some(aa), Some(b_arr)) = (
        base.and_then(Value::as_array),
        dev_a.and_then(Value::as_array),
        dev_b.and_then(Value::as_array),
    ) else {
        return Ok(None);
    };
    let Some(base_view) = keyed_array_items(ba, None) else {
        return Ok(None);
    };
    let Some(a_view) = keyed_array_items(aa, base_view.key_field) else {
        return Ok(None);
    };
    let Some(b_view) = keyed_array_items(b_arr, a_view.key_field) else {
        return Ok(None);
    };
    if b_view.key_field.is_none() {
        return Ok(None);
    }

    let mut seen = BTreeSet::new();
    let mut ordered_keys = Vec::new();
    for k in base_view
        .order
        .into_iter()
        .chain(a_view.order)
        .chain(b_view.order)
    {
        if seen.insert(k.clone()) {
            ordered_keys.push(k);
        }
    }

    let mut out = Vec::with_capacity(ordered_keys.len());
    for key in ordered_keys {
        let child_path = format!("{path}[{key}]");
        if let Some(merged) = reconcile_value(
            &child_path,
            base_view.items.get(&key).copied(),
            a_view.items.get(&key).copied(),
            b_view.items.get(&key).copied(),
            req,
            used_choices,
            history,
            pending,
        )? {
            out.push(merged);
        }
    }
    Ok(Some(Value::Array(out)))
}

#[allow(clippy::too_many_arguments)]
fn reconcile_value(
    path: &str,
    base: Option<&Value>,
    dev_a: Option<&Value>,
    dev_b: Option<&Value>,
    req: &TwoDeviceReconcileRequest,
    used_choices: &mut BTreeSet<String>,
    history: &mut Vec<MergeHistoryEntry>,
    pending: &mut Vec<PendingFieldConflict>,
) -> Result<Option<Value>, ProblemDetails> {
    let base_jcs = canonical_opt(base)?;
    let a_jcs = canonical_opt(dev_a)?;
    let b_jcs = canonical_opt(dev_b)?;

    if a_jcs == b_jcs {
        if a_jcs != base_jcs {
            history.push(MergeHistoryEntry {
                path: path.to_owned(),
                kind: MergeResolutionKind::AutoConvergedSameValue,
                chosen_side: None,
                base_jcs,
                device_a_jcs: a_jcs.clone(),
                device_b_jcs: b_jcs,
                merged_jcs: a_jcs,
            });
        }
        return Ok(dev_a.cloned());
    }

    if a_jcs == base_jcs {
        history.push(MergeHistoryEntry {
            path: path.to_owned(),
            kind: MergeResolutionKind::AutoMergedIndependent,
            chosen_side: Some(MergeDeviceSide::DeviceB),
            base_jcs,
            device_a_jcs: a_jcs,
            device_b_jcs: b_jcs.clone(),
            merged_jcs: b_jcs,
        });
        return Ok(dev_b.cloned());
    }

    if b_jcs == base_jcs {
        history.push(MergeHistoryEntry {
            path: path.to_owned(),
            kind: MergeResolutionKind::AutoMergedIndependent,
            chosen_side: Some(MergeDeviceSide::DeviceA),
            base_jcs,
            device_a_jcs: a_jcs.clone(),
            device_b_jcs: b_jcs,
            merged_jcs: a_jcs,
        });
        return Ok(dev_a.cloned());
    }

    // Recurse into non-money objects when all three sides are plain objects.
    if let (Some(bo), Some(ao), Some(b_obj)) = (
        is_plain_object(base),
        is_plain_object(dev_a),
        is_plain_object(dev_b),
    ) {
        let mut keys = BTreeSet::new();
        keys.extend(bo.keys().cloned());
        keys.extend(ao.keys().cloned());
        keys.extend(b_obj.keys().cloned());
        let mut out = Map::new();
        for key in keys {
            let child_path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            if let Some(merged) = reconcile_value(
                &child_path,
                bo.get(&key),
                ao.get(&key),
                b_obj.get(&key),
                req,
                used_choices,
                history,
                pending,
            )? {
                out.insert(key, merged);
            }
        }
        return Ok(Some(Value::Object(out)));
    }

    // Recurse into arrays whose elements share a stable unique key (`id`/`lineId`/`lineNo`).
    if let Some(merged_array) = try_reconcile_keyed_arrays(
        path,
        base,
        dev_a,
        dev_b,
        req,
        used_choices,
        history,
        pending,
    )? {
        return Ok(Some(merged_array));
    }

    // Both devices diverged on the same leaf (including money amounts): device clocks never decide.
    let money =
        is_money_leaf(path, base) || is_money_leaf(path, dev_a) || is_money_leaf(path, dev_b);
    if let Some(&side) = req.explicit_choices.get(path) {
        used_choices.insert(path.to_owned());
        let (chosen_val, chosen_jcs) = match side {
            MergeDeviceSide::DeviceA => (dev_a, a_jcs.clone()),
            MergeDeviceSide::DeviceB => (dev_b, b_jcs.clone()),
        };
        let expected = req.expected_choice_jcs.get(path).map(|s| s.trim());
        if money {
            let Some(exp) = expected.filter(|s| !s.is_empty()) else {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!(
                        "explicit amount choice for `{path}` requires non-empty expectedChoiceJcs"
                    ),
                )
                .with_status(422));
            };
            if chosen_jcs.as_deref() != Some(exp) {
                return Err(ProblemDetails::from_code(
                    "aifina.sync.merge_choice_mismatch",
                    format!("selected candidate for `{path}` does not match verified server value"),
                )
                .with_status(409));
            }
        } else if let Some(exp) = expected {
            if exp.is_empty() {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("expectedChoiceJcs for `{path}` must not be empty"),
                )
                .with_status(422));
            }
            if chosen_jcs.as_deref() != Some(exp) {
                return Err(ProblemDetails::from_code(
                    "aifina.sync.merge_choice_mismatch",
                    format!("selected candidate for `{path}` does not match verified server value"),
                )
                .with_status(409));
            }
        }
        history.push(MergeHistoryEntry {
            path: path.to_owned(),
            kind: if money {
                MergeResolutionKind::ExplicitAmountChoice
            } else {
                MergeResolutionKind::ExplicitValueChoice
            },
            chosen_side: Some(side),
            base_jcs,
            device_a_jcs: a_jcs,
            device_b_jcs: b_jcs,
            merged_jcs: chosen_jcs,
        });
        return Ok(chosen_val.cloned());
    }

    pending.push(PendingFieldConflict {
        path: path.to_owned(),
        is_money: money,
        base_jcs,
        device_a_jcs: a_jcs,
        device_b_jcs: b_jcs,
    });
    Ok(base.cloned())
}

/// Performs deterministic, clock-independent three-way reconciliation of two device edits.
///
/// Independent fields merge automatically with full history; concurrent edits to the same
/// monetary amount (or leaf value) require explicit selection verified on the server.
pub fn reconcile_two_device_edits(
    req: &TwoDeviceReconcileRequest,
) -> Result<TwoDeviceReconcileOutcome, ProblemDetails> {
    if req.base_revision < 1 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "baseRevision must be >= 1",
        )
        .with_status(422));
    }
    if !req.base_doc.is_object() || !req.device_a_doc.is_object() || !req.device_b_doc.is_object() {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "baseDoc, deviceADoc, and deviceBDoc must be JSON objects",
        )
        .with_status(422));
    }
    validate_money_encoding("", &req.base_doc)?;
    validate_money_encoding("", &req.device_a_doc)?;
    validate_money_encoding("", &req.device_b_doc)?;

    let mut used_choices = BTreeSet::new();
    let mut history = Vec::new();
    let mut pending = Vec::new();
    let merged = reconcile_value(
        "",
        Some(&req.base_doc),
        Some(&req.device_a_doc),
        Some(&req.device_b_doc),
        req,
        &mut used_choices,
        &mut history,
        &mut pending,
    )?
    .unwrap_or_else(|| Value::Object(Map::new()));

    if let Some(extra) = req
        .explicit_choices
        .keys()
        .find(|k| !used_choices.contains(*k))
    {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("explicit choice supplied for non-conflicting path `{extra}`"),
        )
        .with_status(422));
    }

    if !pending.is_empty() {
        return Ok(TwoDeviceReconcileOutcome::NeedsExplicitChoice {
            base_revision: req.base_revision,
            partial_document: merged,
            pending_conflicts: pending,
            merge_history: history,
        });
    }
    Ok(TwoDeviceReconcileOutcome::Merged {
        revision: req.base_revision.saturating_add(1),
        document: merged,
        merge_history: history,
    })
}

/// Access-guarded reconciliation entry point: withholds all conflict details and values
/// when the caller's `policy_epoch`/`staff_epoch` was revoked, and restores inspection
/// after re-admission.
pub(crate) async fn reconcile_two_device_edits_authorized(
    state: &ApiState,
    pctx: &PipelineRequestContext,
    req: &TwoDeviceReconcileRequest,
) -> Result<TwoDeviceReconcileOutcome, ProblemDetails> {
    assert_sync_access_admitted(state, pctx).await?;
    reconcile_two_device_edits(req)
}

/// Persists a `Merged` reconciliation outcome strictly through `CommandBus` (`sync.push`,
/// `UPSERT_DRAFT` with `expectedLockVersion = baseRevision`, canonical document, and full
/// `mergeHistory`) so both devices read the single server-verified revision.
async fn dispatch_merged_reconciliation(
    state: &ApiState,
    pctx: &PipelineRequestContext,
    sync_mode: SyncProfileMode,
    req: &TwoDeviceReconcileRequest,
    revision: i64,
    document: Value,
    merge_history: Vec<MergeHistoryEntry>,
) -> Response<Body> {
    let top_idem = pctx
        .parsed_body
        .get("idempotencyKey")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let req_idem = req
        .idempotency_key
        .as_deref()
        .filter(|s| !s.trim().is_empty());
    if let (Some(t), Some(r)) = (top_idem, req_idem)
        && t != r
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "conflicting top-level idempotencyKey and reconciliation.idempotencyKey",
            )
            .with_status(422),
        );
    }

    let persisted_payload = serde_json::json!({
        "baseRevision": req.base_revision,
        "revision": revision,
        "document": document,
        "mergeHistory": merge_history,
    });
    let command_payload_jcs = match canonicalize_jcs_string(&persisted_payload) {
        Ok(s) => s,
        Err(e) => {
            return jcs_problem_response(
                &ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                    .with_status(422),
            );
        }
    };
    let payload_sha256 = match jcs_sha256_hex(&persisted_payload) {
        Ok(h) => h,
        Err(e) => {
            return jcs_problem_response(
                &ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                    .with_status(422),
            );
        }
    };

    let target_entity_id = pctx
        .parsed_body
        .get("targetEntityId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            req.target_entity_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            req.base_doc
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .map(str::to_owned)
        .unwrap_or_else(|| format!("doc_merge_{}", &payload_sha256[..24]));
    let entity_table = pctx
        .parsed_body
        .get("entityTable")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("doc_header")
        .to_owned();
    let idempotency_key = top_idem.or(req_idem).map(str::to_owned).unwrap_or_else(|| {
        format!(
            "sync_merge:{target_entity_id}:{}:{}",
            req.base_revision,
            &payload_sha256[..24]
        )
    });

    let item = OfflineOutboxPushItem {
        idempotency_key: idempotency_key.clone(),
        command_type: "UPSERT_DRAFT".to_owned(),
        target_entity_id,
        entity_table,
        expected_lock_version: Some(req.base_revision),
        command_payload_jcs,
        payload_sha256,
    };
    if let Err(prob) = assert_offline_push_command_admissible(&item.command_type) {
        return jcs_problem_response(&prob);
    }
    let payload = match serde_json::to_value(&item) {
        Ok(v) => v,
        Err(e) => {
            return jcs_problem_response(
                &ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("failed to serialize OfflineOutboxPushItem: {e}"),
                )
                .with_status(422),
            );
        }
    };
    let env = CommandEnvelope {
        command_key: "sync.push".to_owned(),
        idempotency_key,
        payload,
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
            let mut body = serde_json::json!({
                "status": "merged",
                "revision": revision,
                "document": document,
                "mergeHistory": merge_history,
                "cmdReceiptId": outcome.cmd_receipt_id,
                "replayed": outcome.replayed,
            });
            if let Some(seq) = outcome.server_commit_seq {
                body["serverCommitSeq"] = serde_json::json!(seq);
            }
            let status = StatusCode::from_u16(receipt.status_code).unwrap_or(StatusCode::OK);
            let replayed_hdr = if outcome.replayed { "true" } else { "false" }.to_owned();
            jcs_json_response(
                status,
                &body,
                &[
                    ("X-Sync-Mode", sync_mode.as_str().to_owned()),
                    ("X-Sync-Result-Status", "merged_revision".to_owned()),
                    ("X-Idempotency-Replayed", replayed_hdr),
                ],
            )
        }
        Err(prob) => jcs_problem_response(&prob),
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aifina_core::{
        ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    };
    use aifina_ports::{BoxFuture, CommandBus, CommandReceipt};
    use axum::body::to_bytes;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::middleware::pdp_and_rls_prologue::build_validated_8guc_prologue;
    use crate::router::ApiConfig;

    struct PersistedSyncRecord {
        row_version: i64,
        command_type: String,
        payload_jcs: String,
        server_commit_seq: i64,
    }

    struct RecordingCommandBus {
        calls: AtomicUsize,
        replay: bool,
        next_seq: AtomicUsize,
        last_command_key: Mutex<Option<String>>,
        entities: Mutex<HashMap<(String, String), PersistedSyncRecord>>,
        receipts: Mutex<HashMap<(String, String), CommandReceipt>>,
    }

    impl CommandBus for RecordingCommandBus {
        fn dispatch<'a>(
            &'a self,
            ctx: &'a TenantCtx,
            cmd: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let replay = self.replay;
            let org_id = ctx.org_id.as_str().to_owned();
            if let Ok(mut guard) = self.last_command_key.lock() {
                *guard = Some(cmd.command_key.clone());
            }
            Box::pin(async move {
                let idem_key = (org_id.clone(), cmd.idempotency_key.clone());
                if let Ok(guard) = self.receipts.lock()
                    && let Some(prev) = guard.get(&idem_key)
                {
                    let mut out_data = prev.data.clone();
                    if let Some(obj) = out_data.as_object_mut() {
                        obj.insert("replayed".to_owned(), json!(true));
                    }
                    return Ok(CommandReceipt {
                        cmd_receipt_id: prev.cmd_receipt_id.clone(),
                        status_code: prev.status_code,
                        data: out_data,
                        idempotency_replayed: true,
                    });
                }

                let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) as i64;
                if let (Some(entity_id), Some(command_type), Some(payload_jcs)) = (
                    cmd.payload.get("targetEntityId").and_then(Value::as_str),
                    cmd.payload.get("commandType").and_then(Value::as_str),
                    cmd.payload.get("commandPayloadJcs").and_then(Value::as_str),
                ) {
                    let expected_ver = cmd
                        .payload
                        .get("expectedLockVersion")
                        .and_then(Value::as_i64);
                    let mut entities = self.entities.lock().unwrap();
                    let ent_key = (org_id.clone(), entity_id.to_owned());
                    let next_ver = if let Some(existing) = entities.get(&ent_key) {
                        if expected_ver != Some(existing.row_version) {
                            return Err(ProblemDetails::from_code(
                                "aifina.sync.version_conflict",
                                format!(
                                    "expected version {expected_ver:?} != server {}",
                                    existing.row_version
                                ),
                            )
                            .with_status(409));
                        }
                        existing.row_version + 1
                    } else {
                        expected_ver.map_or(1, |v| v + 1)
                    };
                    entities.insert(
                        ent_key,
                        PersistedSyncRecord {
                            row_version: next_ver,
                            command_type: command_type.to_owned(),
                            payload_jcs: payload_jcs.to_owned(),
                            server_commit_seq: seq,
                        },
                    );
                }

                let receipt_id = CommandReceiptId::generate();
                let outcome = OfflinePushOutcome {
                    cmd_receipt_id: receipt_id.to_string(),
                    status_code: 200,
                    response_jcs: canonicalize_jcs_string(&json!({
                        "entityId": cmd.payload["targetEntityId"],
                        "queued": true,
                    }))
                    .unwrap_or_else(|_| "{}".to_owned()),
                    server_commit_seq: Some(seq),
                    replayed: replay,
                };
                let receipt = CommandReceipt {
                    cmd_receipt_id: receipt_id,
                    status_code: 200,
                    data: serde_json::to_value(&outcome).unwrap_or_default(),
                    idempotency_replayed: replay,
                };
                if let Ok(mut guard) = self.receipts.lock() {
                    guard.insert(idem_key, receipt.clone());
                }
                Ok(receipt)
            })
        }
    }

    fn test_ctx(policy_epoch: u64, staff_epoch: u64) -> TenantCtx {
        TenantCtx {
            tenant_id: TenantId::from_str("ten_01J00000000000000000000001").unwrap(),
            org_id: OrgId::from_str("org_01J00000000000000000000001").unwrap(),
            actor_id: ActorId::from_str("usr_01J00000000000000000000001").unwrap(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::from_str("ses_01J00000000000000000000001").unwrap(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch,
            staff_epoch,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn test_state(replay: bool) -> (Arc<ApiState>, Arc<RecordingCommandBus>) {
        let mut state = ApiState::new(ApiConfig::default(), CancellationToken::new());
        let bus = Arc::new(RecordingCommandBus {
            calls: AtomicUsize::new(0),
            replay,
            next_seq: AtomicUsize::new(7),
            last_command_key: Mutex::new(None),
            entities: Mutex::new(HashMap::new()),
            receipts: Mutex::new(HashMap::new()),
        });
        state.command_bus = Arc::clone(&bus) as Arc<dyn CommandBus>;
        (Arc::new(state), bus)
    }

    fn make_pctx(ctx: TenantCtx, body: serde_json::Value) -> PipelineRequestContext {
        PipelineRequestContext {
            rls_prologue: build_validated_8guc_prologue(&ctx, false, 1).unwrap(),
            tenant_ctx: ctx,
            parsed_body: body,
            traceparent: String::new(),
            idempotency_claim: None,
            human_actor_proof: None,
            held_shared_pod_permit: false,
            partner_binding: None,
            partner_context: None,
            distributed_epochs: None,
        }
    }

    fn push_body(command_type: &str, sync_mode: Option<&str>) -> serde_json::Value {
        let mut v = json!({
            "idempotencyKey": "idem-k20-001",
            "commandType": command_type,
            "targetEntityId": "doc_01J00000000000000000000501",
            "entityTable": "doc_header",
            "expectedLockVersion": 1,
            "commandPayloadJcs": "{\"total\":{\"currency\":\"RUB\",\"minor\":\"34050\"}}",
            "payloadSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        });
        if let Some(m) = sync_mode {
            v["syncMode"] = json!(m);
        }
        v
    }

    #[tokio::test]
    async fn sync_push_distinguishes_profiles_and_pending_vs_final_state() {
        let (state, bus) = test_state(false);
        let ctx = test_ctx(1, 1);

        assert_eq!(
            classify_push_finality(SyncProfileMode::LocalAutonomous, "REQUEST_POST"),
            SyncPushFinality::FinalLocal
        );
        assert_eq!(
            classify_push_finality(SyncProfileMode::CloudOnline, "REQUEST_POST"),
            SyncPushFinality::OfflineWriteForbidden
        );
        assert_eq!(
            classify_push_finality(SyncProfileMode::CloudReplica, "REQUEST_POST"),
            SyncPushFinality::PendingServerConfirmation
        );
        assert_eq!(
            classify_push_finality(SyncProfileMode::CloudReplica, "UPSERT_DRAFT"),
            SyncPushFinality::SyncedDraft
        );

        // LOCAL_AUTONOMOUS must NOT push into cloud-replica queue.
        let r_local = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                ctx.clone(),
                push_body("UPSERT_DRAFT", Some("LOCAL_AUTONOMOUS")),
            )),
        )
        .await;
        assert_eq!(r_local.status(), StatusCode::CONFLICT);
        let b_local = to_bytes(r_local.into_body(), 16 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&b_local).contains("aifina.sync.local_autonomous_mode"));
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        // CLOUD_ONLINE forbids autonomous offline queue push.
        let r_online = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                ctx.clone(),
                push_body("UPSERT_DRAFT", Some("CLOUD_ONLINE")),
            )),
        )
        .await;
        assert_eq!(r_online.status(), StatusCode::CONFLICT);
        let b_online = to_bytes(r_online.into_body(), 16 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&b_online).contains("aifina.sync.offline_queue_disabled"));
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        // Conflicting header and body syncMode fails closed with 422.
        let mut hdr = HeaderMap::new();
        hdr.insert("X-Sync-Mode", HeaderValue::from_static("CLOUD_ONLINE"));
        let r_conflict = handle_sync_push(
            State(Arc::clone(&state)),
            hdr,
            Extension(make_pctx(
                ctx.clone(),
                push_body("UPSERT_DRAFT", Some("CLOUD_REPLICA")),
            )),
        )
        .await;
        assert_eq!(r_conflict.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        // Unknown syncMode fails closed with 422.
        let r_unknown = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                ctx.clone(),
                push_body("UPSERT_DRAFT", Some("UNKNOWN_MODE")),
            )),
        )
        .await;
        assert_eq!(r_unknown.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        // CLOUD_REPLICA REQUEST_POST is strictly pending_server_confirmation (not final posted).
        let r_req = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                ctx.clone(),
                push_body("REQUEST_POST", Some("CLOUD_REPLICA")),
            )),
        )
        .await;
        assert_eq!(r_req.status(), StatusCode::OK);
        assert_eq!(
            r_req
                .headers()
                .get("X-Sync-Result-Status")
                .and_then(|v| v.to_str().ok()),
            Some("pending_server_confirmation")
        );
        assert_eq!(
            r_req
                .headers()
                .get("X-Sync-Mode")
                .and_then(|v| v.to_str().ok()),
            Some("CLOUD_REPLICA")
        );
        assert_eq!(bus.calls.load(Ordering::SeqCst), 1);

        // Direct PostDocument is always blocked regardless of syncMode.
        let mut direct_post = push_body("PostDocument", Some("CLOUD_REPLICA"));
        direct_post["operation"] = json!("PostDocument");
        let r_direct = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(ctx.clone(), direct_post)),
        )
        .await;
        assert_eq!(r_direct.status(), StatusCode::CONFLICT);
        assert_eq!(bus.calls.load(Ordering::SeqCst), 1);

        // UPSERT_DRAFT yields synced_draft (distinct from pending_server_confirmation).
        let r_draft = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(ctx, push_body("UPSERT_DRAFT", None))),
        )
        .await;
        assert_eq!(r_draft.status(), StatusCode::OK);
        assert_eq!(
            r_draft
                .headers()
                .get("X-Sync-Result-Status")
                .and_then(|v| v.to_str().ok()),
            Some("synced_draft")
        );
        assert_eq!(bus.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn sync_revoked_access_blocks_dispatch_strips_content_and_restores_on_readmission() {
        let (state, bus) = test_state(true);
        let stale_ctx = test_ctx(1, 1);

        // Revoke via policy_epoch bump before reconnect.
        state.set_policy_epoch(&stale_ctx.org_id, 2);

        let r_push_revoked = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                stale_ctx.clone(),
                push_body("REQUEST_POST", Some("CLOUD_REPLICA")),
            )),
        )
        .await;
        assert_eq!(r_push_revoked.status(), StatusCode::FORBIDDEN);
        let body = to_bytes(r_push_revoked.into_body(), 16 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("aifina.sync.permission_revoked"));
        assert!(
            !text.contains("34050"),
            "revoked response must withhold document content/amounts"
        );
        assert!(!text.contains("doc_01J00000000000000000000501"));
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        // Pull deltas must also withhold content when revoked.
        let r_pull_revoked = handle_sync_pull_deltas(
            State(Arc::clone(&state)),
            Query(HashMap::new()),
            Extension(make_pctx(stale_ctx.clone(), serde_json::Value::Null)),
        )
        .await;
        assert_eq!(r_pull_revoked.status(), StatusCode::FORBIDDEN);

        // Bump staff_epoch and verify policy-only re-admission still blocked while staff revoked.
        state.bump_staff_epoch(&stale_ctx.actor_id);
        let policy_only_readmitted = test_ctx(2, 1);
        let r_staff_revoked = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                policy_only_readmitted,
                push_body("REQUEST_POST", Some("CLOUD_REPLICA")),
            )),
        )
        .await;
        assert_eq!(r_staff_revoked.status(), StatusCode::FORBIDDEN);
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        // Re-admission with matching (policy_epoch=2, staff_epoch=2) restores access & replay header.
        let readmitted = test_ctx(2, 2);
        let r_ok = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                readmitted,
                push_body("REQUEST_POST", Some("CLOUD_REPLICA")),
            )),
        )
        .await;
        assert_eq!(r_ok.status(), StatusCode::OK);
        assert_eq!(
            r_ok.headers()
                .get("X-Idempotency-Replayed")
                .and_then(|v| v.to_str().ok()),
            Some("true")
        );
        assert_eq!(
            r_ok.headers()
                .get("X-Sync-Result-Status")
                .and_then(|v| v.to_str().ok()),
            Some("pending_server_confirmation")
        );
        assert_eq!(bus.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn two_device_reconcile_merges_independent_fields_and_requires_explicit_amount_choice() {
        let (state, bus) = test_state(false);
        let ctx = test_ctx(1, 1);

        let base = json!({
            "id": "doc_01J00000000000000000000501",
            "comment": "base",
            "warehouse": "whs_1",
            "lines": {
                "ln_2": {
                    "amount": { "minor": "24050", "currency": "RUB" }
                }
            }
        });
        // Device A changes `comment`, device B changes `warehouse` -> auto-merged with history.
        let dev_a_indep = json!({
            "id": "doc_01J00000000000000000000501",
            "comment": "updated-by-a",
            "warehouse": "whs_1",
            "lines": {
                "ln_2": {
                    "amount": { "minor": "24050", "currency": "RUB" }
                }
            }
        });
        let dev_b_indep = json!({
            "id": "doc_01J00000000000000000000501",
            "comment": "base",
            "warehouse": "whs_2",
            "lines": {
                "ln_2": {
                    "amount": { "minor": "24050", "currency": "RUB" }
                }
            }
        });
        let indep_req = TwoDeviceReconcileRequest {
            base_revision: 3,
            base_doc: base.clone(),
            device_a_doc: dev_a_indep,
            device_b_doc: dev_b_indep,
            explicit_choices: BTreeMap::new(),
            expected_choice_jcs: BTreeMap::new(),
            idempotency_key: None,
            target_entity_id: None,
        };
        let indep_res = reconcile_two_device_edits_authorized(
            &state,
            &make_pctx(ctx.clone(), serde_json::Value::Null),
            &indep_req,
        )
        .await
        .unwrap();
        match indep_res {
            TwoDeviceReconcileOutcome::Merged {
                revision,
                document,
                merge_history,
            } => {
                assert_eq!(revision, 4);
                assert_eq!(document["comment"], "updated-by-a");
                assert_eq!(document["warehouse"], "whs_2");
                assert_eq!(merge_history.len(), 2);
                assert!(
                    merge_history
                        .iter()
                        .all(|h| h.kind == MergeResolutionKind::AutoMergedIndependent)
                );
            }
            other => panic!("expected Merged for independent fields, got {other:?}"),
        }

        // Now both devices also modify the same monetary line concurrently (235.50 vs 245.00).
        let dev_a_amt = json!({
            "id": "doc_01J00000000000000000000501",
            "comment": "updated-by-a",
            "warehouse": "whs_1",
            "lines": {
                "ln_2": {
                    "amount": { "minor": "23550", "currency": "RUB" }
                }
            }
        });
        let dev_b_amt = json!({
            "id": "doc_01J00000000000000000000501",
            "comment": "base",
            "warehouse": "whs_2",
            "lines": {
                "ln_2": {
                    "amount": { "minor": "24500", "currency": "RUB" }
                }
            }
        });
        let conflict_req = TwoDeviceReconcileRequest {
            base_revision: 3,
            base_doc: base.clone(),
            device_a_doc: dev_a_amt.clone(),
            device_b_doc: dev_b_amt.clone(),
            explicit_choices: BTreeMap::new(),
            expected_choice_jcs: BTreeMap::new(),
            idempotency_key: None,
            target_entity_id: None,
        };
        let pending = reconcile_two_device_edits(&conflict_req).unwrap();
        match pending {
            TwoDeviceReconcileOutcome::NeedsExplicitChoice {
                base_revision,
                partial_document,
                pending_conflicts,
                merge_history,
            } => {
                assert_eq!(base_revision, 3);
                // Independent edits are visible while conflicted amount stays at base.
                assert_eq!(partial_document["comment"], "updated-by-a");
                assert_eq!(partial_document["warehouse"], "whs_2");
                assert_eq!(
                    partial_document["lines"]["ln_2"]["amount"]["minor"],
                    "24050"
                );
                assert_eq!(pending_conflicts.len(), 1);
                assert_eq!(pending_conflicts[0].path, "lines.ln_2.amount");
                assert!(pending_conflicts[0].is_money);
                assert_eq!(merge_history.len(), 2);
            }
            other => panic!("expected NeedsExplicitChoice for concurrent amount, got {other:?}"),
        }

        // JSON float/number money is rejected strictly (L0 Law 1).
        let mut float_req = conflict_req.clone();
        float_req.device_a_doc["lines"]["ln_2"]["amount"] = json!(235.5);
        assert_eq!(
            reconcile_two_device_edits(&float_req).unwrap_err().status,
            422
        );

        // Missing or blank expected_choice_jcs for ExplicitAmountChoice is rejected with 422.
        let mut missing_expected_req = conflict_req.clone();
        missing_expected_req
            .explicit_choices
            .insert("lines.ln_2.amount".to_owned(), MergeDeviceSide::DeviceA);
        let missing_err = reconcile_two_device_edits(&missing_expected_req).unwrap_err();
        assert_eq!(missing_err.status, 422);
        assert!(missing_err.detail.contains("expectedChoiceJcs"));

        let mut blank_expected_req = missing_expected_req.clone();
        blank_expected_req
            .expected_choice_jcs
            .insert("lines.ln_2.amount".to_owned(), "   ".to_owned());
        assert_eq!(
            reconcile_two_device_edits(&blank_expected_req)
                .unwrap_err()
                .status,
            422
        );

        // Tampered expected_choice_jcs is rejected by server verification with 409.
        let mut tampered_req = conflict_req.clone();
        tampered_req
            .explicit_choices
            .insert("lines.ln_2.amount".to_owned(), MergeDeviceSide::DeviceA);
        tampered_req.expected_choice_jcs.insert(
            "lines.ln_2.amount".to_owned(),
            r#"{"currency":"RUB","minor":"1"}"#.to_owned(),
        );
        let err = reconcile_two_device_edits(&tampered_req).unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.sync.merge_choice_mismatch");

        // Verified explicit choice produces one canonical revision & history for both devices.
        let mut resolved_req = conflict_req.clone();
        resolved_req
            .explicit_choices
            .insert("lines.ln_2.amount".to_owned(), MergeDeviceSide::DeviceA);
        resolved_req.expected_choice_jcs.insert(
            "lines.ln_2.amount".to_owned(),
            r#"{"currency":"RUB","minor":"23550"}"#.to_owned(),
        );
        let res_a = reconcile_two_device_edits(&resolved_req).unwrap();
        let res_b = reconcile_two_device_edits(&resolved_req).unwrap();
        assert_eq!(res_a, res_b);
        match res_a {
            TwoDeviceReconcileOutcome::Merged {
                revision,
                document,
                merge_history,
            } => {
                assert_eq!(revision, 4);
                assert_eq!(document["comment"], "updated-by-a");
                assert_eq!(document["warehouse"], "whs_2");
                assert_eq!(document["lines"]["ln_2"]["amount"]["minor"], "23550");
                let amt_entry = merge_history
                    .iter()
                    .find(|h| h.path == "lines.ln_2.amount")
                    .expect("amount choice must appear in merge history");
                assert_eq!(amt_entry.kind, MergeResolutionKind::ExplicitAmountChoice);
                assert_eq!(amt_entry.chosen_side, Some(MergeDeviceSide::DeviceA));
                assert!(
                    amt_entry
                        .device_b_jcs
                        .as_deref()
                        .unwrap_or("")
                        .contains("24500")
                );
            }
            other => panic!("expected Merged after explicit choice, got {other:?}"),
        }

        // Revoked access withholds all conflict details; re-admission restores inspection.
        state.set_policy_epoch(&ctx.org_id, 2);
        let revoked_err = reconcile_two_device_edits_authorized(
            &state,
            &make_pctx(ctx.clone(), serde_json::Value::Null),
            &resolved_req,
        )
        .await
        .unwrap_err();
        assert_eq!(revoked_err.status, 403);
        assert_eq!(revoked_err.code, "aifina.sync.permission_revoked");
        assert!(!revoked_err.detail.contains("23550"));
        assert!(!revoked_err.detail.contains("24500"));

        let readmitted = test_ctx(2, 1);
        assert!(matches!(
            reconcile_two_device_edits_authorized(
                &state,
                &make_pctx(readmitted.clone(), serde_json::Value::Null),
                &resolved_req,
            )
            .await
            .unwrap(),
            TwoDeviceReconcileOutcome::Merged { revision: 4, .. }
        ));

        // Verify live HTTP handler path `handle_sync_push`: 0 CommandBus dispatches on 409/422/403.
        let r_http_pending = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                readmitted.clone(),
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": conflict_req }),
            )),
        )
        .await;
        assert_eq!(r_http_pending.status(), StatusCode::CONFLICT);
        assert_eq!(
            r_http_pending
                .headers()
                .get("X-Sync-Result-Status")
                .and_then(|v| v.to_str().ok()),
            Some("needs_explicit_choice")
        );
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        let r_http_missing_exp = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                readmitted.clone(),
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": missing_expected_req }),
            )),
        )
        .await;
        assert_eq!(
            r_http_missing_exp.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        let r_http_tampered = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                readmitted.clone(),
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": tampered_req }),
            )),
        )
        .await;
        assert_eq!(r_http_tampered.status(), StatusCode::CONFLICT);
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        let r_http_float = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                readmitted.clone(),
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": float_req }),
            )),
        )
        .await;
        assert_eq!(r_http_float.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        // Revoked caller hitting `handle_sync_push` with `reconciliation` gets redacted 403.
        let r_http_revoked = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                ctx,
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": resolved_req }),
            )),
        )
        .await;
        assert_eq!(r_http_revoked.status(), StatusCode::FORBIDDEN);
        let rev_bytes = to_bytes(r_http_revoked.into_body(), 16 * 1024)
            .await
            .unwrap();
        let rev_text = String::from_utf8_lossy(&rev_bytes);
        assert!(!rev_text.contains("23550"));
        assert!(!rev_text.contains("24500"));
        assert_eq!(bus.calls.load(Ordering::SeqCst), 0);

        // Verified `Merged` dispatches strictly 1 time through `CommandBus` (`sync.push`).
        let r_http_merged = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                readmitted.clone(),
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": resolved_req }),
            )),
        )
        .await;
        assert_eq!(r_http_merged.status(), StatusCode::OK);
        assert_eq!(bus.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            bus.last_command_key.lock().unwrap().as_deref(),
            Some("sync.push")
        );
        assert_eq!(
            r_http_merged
                .headers()
                .get("X-Sync-Result-Status")
                .and_then(|v| v.to_str().ok()),
            Some("merged_revision")
        );
        assert_eq!(
            r_http_merged
                .headers()
                .get("X-Idempotency-Replayed")
                .and_then(|v| v.to_str().ok()),
            Some("false")
        );
        let merged_bytes = to_bytes(r_http_merged.into_body(), 16 * 1024)
            .await
            .unwrap();
        let merged_json: serde_json::Value = serde_json::from_slice(&merged_bytes).unwrap();
        assert_eq!(merged_json["revision"], 4);
        assert_eq!(
            merged_json["document"]["lines"]["ln_2"]["amount"]["minor"],
            "23550"
        );
        assert!(merged_json["mergeHistory"].as_array().unwrap().len() >= 3);
        let first_receipt_id = merged_json["cmdReceiptId"].as_str().unwrap().to_owned();

        // Both devices reading persisted CommandBus record see the exact merged document & history.
        let persisted_key = (
            readmitted.org_id.as_str().to_owned(),
            "doc_01J00000000000000000000501".to_owned(),
        );
        let (stored_ver, stored_payload_json, stored_cmd_type, stored_seq) = {
            let entities = bus.entities.lock().unwrap();
            let rec = entities.get(&persisted_key).expect("merged doc persisted");
            (
                rec.row_version,
                serde_json::from_str::<Value>(&rec.payload_jcs).unwrap(),
                rec.command_type.clone(),
                rec.server_commit_seq,
            )
        };
        assert_eq!(stored_cmd_type, "UPSERT_DRAFT");
        assert_eq!(stored_ver, 4);
        assert_eq!(stored_seq, merged_json["serverCommitSeq"].as_i64().unwrap());
        assert_eq!(
            stored_payload_json["document"]["lines"]["ln_2"]["amount"]["minor"],
            "23550"
        );
        assert_eq!(
            stored_payload_json["mergeHistory"],
            merged_json["mergeHistory"]
        );

        // Replaying the same merge request returns the same receipt with `replayed=true`.
        let r_http_replay = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                readmitted.clone(),
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": resolved_req }),
            )),
        )
        .await;
        assert_eq!(r_http_replay.status(), StatusCode::OK);
        assert_eq!(
            r_http_replay
                .headers()
                .get("X-Idempotency-Replayed")
                .and_then(|v| v.to_str().ok()),
            Some("true")
        );
        let replay_bytes = to_bytes(r_http_replay.into_body(), 16 * 1024)
            .await
            .unwrap();
        let replay_json: serde_json::Value = serde_json::from_slice(&replay_bytes).unwrap();
        assert_eq!(replay_json["cmdReceiptId"], first_receipt_id);
        assert_eq!(replay_json["replayed"], true);
        assert_eq!(replay_json["document"], merged_json["document"]);

        // Stale baseRevision with a fresh idempotencyKey fails with 409 version_conflict.
        let mut stale_ver_req = resolved_req.clone();
        stale_ver_req.idempotency_key = Some("idem-stale-ver-002".to_owned());
        let r_http_stale = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                readmitted,
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": stale_ver_req }),
            )),
        )
        .await;
        assert_eq!(r_http_stale.status(), StatusCode::CONFLICT);
        let stale_bytes = to_bytes(r_http_stale.into_body(), 16 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&stale_bytes).contains("aifina.sync.version_conflict"));
    }

    #[tokio::test]
    async fn two_device_reconcile_merges_keyed_line_arrays_and_marks_money_conflicts() {
        let (state, bus) = test_state(false);
        let ctx = test_ctx(1, 1);

        let base = json!({
            "id": "doc_01J00000000000000000000502",
            "lines": [
                {
                    "id": "ln_1",
                    "qty": "1",
                    "amount": { "minor": "10000", "currency": "RUB" }
                },
                {
                    "id": "ln_2",
                    "note": "orig",
                    "amount": { "minor": "24050", "currency": "RUB" },
                    "lineTotal": { "minor": "24050", "currency": "RUB" }
                }
            ]
        });
        let dev_a = json!({
            "id": "doc_01J00000000000000000000502",
            "lines": [
                {
                    "id": "ln_1",
                    "qty": "2",
                    "amount": { "minor": "10000", "currency": "RUB" }
                },
                {
                    "id": "ln_2",
                    "note": "orig",
                    "amount": { "minor": "23550", "currency": "RUB" },
                    "lineTotal": { "minor": "23550", "currency": "RUB" }
                },
                {
                    "id": "ln_3",
                    "qty": "1",
                    "amount": { "minor": "500", "currency": "RUB" }
                }
            ]
        });
        let dev_b = json!({
            "id": "doc_01J00000000000000000000502",
            "lines": [
                {
                    "id": "ln_1",
                    "qty": "1",
                    "amount": { "minor": "10000", "currency": "RUB" }
                },
                {
                    "id": "ln_2",
                    "note": "checked-by-b",
                    "amount": { "minor": "24500", "currency": "RUB" },
                    "lineTotal": { "minor": "24500", "currency": "RUB" }
                }
            ]
        });

        let conflict_req = TwoDeviceReconcileRequest {
            base_revision: 1,
            base_doc: base,
            device_a_doc: dev_a,
            device_b_doc: dev_b,
            explicit_choices: BTreeMap::new(),
            expected_choice_jcs: BTreeMap::new(),
            idempotency_key: None,
            target_entity_id: None,
        };

        let pending = reconcile_two_device_edits(&conflict_req).unwrap();
        match pending {
            TwoDeviceReconcileOutcome::NeedsExplicitChoice {
                partial_document,
                pending_conflicts,
                merge_history,
                ..
            } => {
                let lines = partial_document["lines"].as_array().unwrap();
                assert_eq!(lines.len(), 3);
                assert_eq!(lines[0]["id"], "ln_1");
                assert_eq!(lines[0]["qty"], "2");
                assert_eq!(lines[1]["id"], "ln_2");
                assert_eq!(lines[1]["note"], "checked-by-b");
                assert_eq!(lines[1]["amount"]["minor"], "24050");
                assert_eq!(lines[2]["id"], "ln_3");
                assert_eq!(pending_conflicts.len(), 2);
                assert_eq!(pending_conflicts[0].path, "lines[ln_2].amount");
                assert!(pending_conflicts[0].is_money);
                assert_eq!(pending_conflicts[1].path, "lines[ln_2].lineTotal");
                assert!(pending_conflicts[1].is_money);
                assert!(merge_history.iter().any(|h| {
                    h.path == "lines[ln_1]"
                        && h.kind == MergeResolutionKind::AutoMergedIndependent
                        && h.chosen_side == Some(MergeDeviceSide::DeviceA)
                        && h.merged_jcs
                            .as_deref()
                            .unwrap_or("")
                            .contains(r#""qty":"2""#)
                }));
                assert!(merge_history.iter().any(|h| h.path == "lines[ln_2].note"
                    && h.kind == MergeResolutionKind::AutoMergedIndependent));
                assert!(merge_history.iter().any(|h| h.path == "lines[ln_3]"
                    && h.kind == MergeResolutionKind::AutoMergedIndependent));
            }
            other => panic!("expected NeedsExplicitChoice for line array conflict, got {other:?}"),
        }

        // Resolve both monetary paths with verified expectedChoiceJcs and persist via CommandBus.
        let mut resolved = conflict_req.clone();
        resolved
            .explicit_choices
            .insert("lines[ln_2].amount".to_owned(), MergeDeviceSide::DeviceA);
        resolved.expected_choice_jcs.insert(
            "lines[ln_2].amount".to_owned(),
            r#"{"currency":"RUB","minor":"23550"}"#.to_owned(),
        );
        resolved
            .explicit_choices
            .insert("lines[ln_2].lineTotal".to_owned(), MergeDeviceSide::DeviceA);
        resolved.expected_choice_jcs.insert(
            "lines[ln_2].lineTotal".to_owned(),
            r#"{"currency":"RUB","minor":"23550"}"#.to_owned(),
        );

        let resp = handle_sync_push(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Extension(make_pctx(
                ctx,
                json!({ "syncMode": "CLOUD_REPLICA", "reconciliation": resolved }),
            )),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(bus.calls.load(Ordering::SeqCst), 1);
        let body = to_bytes(resp.into_body(), 16 * 1024).await.unwrap();
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["revision"], 2);
        assert_eq!(parsed["document"]["lines"][1]["amount"]["minor"], "23550");
        assert_eq!(
            parsed["document"]["lines"][1]["lineTotal"]["minor"],
            "23550"
        );
        assert_eq!(parsed["document"]["lines"][2]["id"], "ln_3");

        // Also confirm numeric `lineNo` keys and derived monetary leaf `unitPrice`.
        let lineno_req = TwoDeviceReconcileRequest {
            base_revision: 1,
            base_doc: json!({
                "lines": [{ "lineNo": 1, "unitPrice": { "minor": "100", "currency": "RUB" } }]
            }),
            device_a_doc: json!({
                "lines": [{ "lineNo": 1, "unitPrice": { "minor": "110", "currency": "RUB" } }]
            }),
            device_b_doc: json!({
                "lines": [{ "lineNo": 1, "unitPrice": { "minor": "120", "currency": "RUB" } }]
            }),
            explicit_choices: BTreeMap::new(),
            expected_choice_jcs: BTreeMap::new(),
            idempotency_key: None,
            target_entity_id: None,
        };
        match reconcile_two_device_edits(&lineno_req).unwrap() {
            TwoDeviceReconcileOutcome::NeedsExplicitChoice {
                pending_conflicts, ..
            } => {
                assert_eq!(pending_conflicts.len(), 1);
                assert_eq!(pending_conflicts[0].path, "lines[1].unitPrice");
                assert!(pending_conflicts[0].is_money);
            }
            other => panic!("expected NeedsExplicitChoice for lineNo unitPrice, got {other:?}"),
        }
    }
}
