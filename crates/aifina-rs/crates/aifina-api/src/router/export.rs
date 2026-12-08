use super::{
    ApiState,
    command_dispatch::{ActiveTxCommitGuard, map_pg_store_error_to_response},
};
use crate::idempotency::{
    StoredReceiptOutcome, StreamingArtifactDescriptor, parse_single_byte_range,
};
use crate::middleware::PipelineRequestContext;
use crate::wire::jcs_problem_response;
use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_store_pg::with_pg_custody_context;
use axum::body::Body;
use axum::extract::{Extension, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use axum::http::{HeaderMap, Response, StatusCode};
use serde_json::Value;
use std::sync::Arc;

pub(super) async fn handle_export_xlsx(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let title = pctx
        .parsed_body
        .get("sheetTitle")
        .and_then(Value::as_str)
        .unwrap_or("Report");
    let artifact_bytes = format!(
        "AIFINA_XLSX_ARTIFACT_V1:{}:{title}:0123456789ABCDEF",
        pctx.tenant_ctx.org_id
    )
    .into_bytes();
    let content_type = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

    serve_artifact(state, headers, pctx, artifact_bytes, content_type).await
}

pub(crate) async fn serve_artifact(
    state: Arc<ApiState>,
    headers: HeaderMap,
    pctx: PipelineRequestContext,
    artifact_bytes: Vec<u8>,
    content_type: &'static str,
) -> Response<Body> {
    let Some(claim) = pctx.idempotency_claim.clone() else {
        return jcs_problem_response(&ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "Idempotency-Key required for streaming_artifact export",
        ));
    };
    let mut tx_guard = ActiveTxCommitGuard::enter(
        Arc::clone(&state),
        pctx.tenant_ctx.org_id.to_string(),
        &claim,
    );

    // Acquire exclusive TX2 CAS lock BEFORE writing custody artifact!
    if let Some(router) = &state.placement_router {
        if let Err(err) = router
            .begin_commit_idempotency_tx2(
                &pctx.tenant_ctx,
                &state.admission_control,
                pctx.held_shared_pod_permit,
                &claim.idempotency_key,
                &claim.lease_token,
            )
            .await
        {
            return map_pg_store_error_to_response(&err);
        }
    } else if let Err(prob) = state.idempotency.begin_commit_cas(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
    ) {
        return jcs_problem_response(&prob);
    }
    tx_guard.arm_ambiguous();

    let put_res = with_pg_custody_context(
        pctx.tenant_ctx.clone(),
        pctx.held_shared_pod_permit,
        state.custody.put_immutable_blob(
            &pctx.tenant_ctx.org_id,
            &artifact_bytes,
            content_type,
            &claim.idempotency_key,
        ),
    )
    .await;
    let put = match put_res {
        Ok(p) => p,
        Err(prob) => {
            if let Some(router) = &state.placement_router {
                let _ = router
                    .mark_idempotency_ambiguous(
                        &pctx.tenant_ctx,
                        &state.admission_control,
                        pctx.held_shared_pod_permit,
                        &claim.idempotency_key,
                        &claim.lease_token,
                    )
                    .await;
                tx_guard.disarm();
            }
            return jcs_problem_response(&prob);
        }
    };

    let desc = StreamingArtifactDescriptor {
        blob_ref: put.blob_ref,
        sha256: put.sha256_hex,
        content_length: put.size_bytes,
        content_type: content_type.to_owned(),
        pinned_watermark: format!("wm_{}", pctx.tenant_ctx.policy_epoch),
    };

    let mut export_wal_lsn: Option<String> = None;
    if let Some(router) = &state.placement_router {
        let outcome_jcs =
            match canonicalize_jcs_string(&StoredReceiptOutcome::StreamingArtifact(desc.clone())) {
                Ok(s) => s,
                Err(e) => {
                    return jcs_problem_response(&ProblemDetails::from_code(
                        "aifina.infra.upstream_unavailable",
                        format!("failed to serialize streaming artifact descriptor: {e}"),
                    ));
                }
            };
        match router
            .complete_idempotency_tx2_cas(
                &pctx.tenant_ctx,
                &state.admission_control,
                pctx.held_shared_pod_permit,
                &claim.idempotency_key,
                &claim.lease_token,
                200,
                &outcome_jcs,
            )
            .await
        {
            Ok((_receipt_id, post_commit_lsn)) => {
                export_wal_lsn = Some(post_commit_lsn);
            }
            Err(err) => {
                return map_pg_store_error_to_response(&err);
            }
        }
    } else if let Err(prob) = state.idempotency.commit_cas(
        pctx.tenant_ctx.org_id.as_str(),
        &claim.command_key,
        &claim.idempotency_key,
        &claim.lease_token,
        StoredReceiptOutcome::StreamingArtifact(desc.clone()),
    ) {
        return jcs_problem_response(&prob);
    }
    tx_guard.disarm();
    drop(tx_guard);

    if let Some(rh) = headers.get(RANGE).and_then(|v| v.to_str().ok())
        && let Some((start, end)) = parse_single_byte_range(rh, desc.content_length)
    {
        let start_u = usize::try_from(start).unwrap_or(0);
        let end_u = usize::try_from(end).unwrap_or(0);
        let slice = artifact_bytes[start_u..=end_u].to_vec();
        let mut builder = Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(CONTENT_TYPE, content_type)
            .header(ACCEPT_RANGES, "bytes")
            .header(
                CONTENT_RANGE,
                format!("bytes {start}-{end}/{}", desc.content_length),
            )
            .header(CONTENT_LENGTH, slice.len().to_string())
            .header("X-Idempotency-Replayed", "false")
            .header("X-Pinned-Watermark", &desc.pinned_watermark)
            .header("X-Artifact-Sha256", &desc.sha256);
        if let Some(ref lsn) = export_wal_lsn {
            builder = builder.header("X-Wal-Lsn", lsn);
        }
        return builder
            .body(Body::from(slice))
            .unwrap_or_else(|_| Response::new(Body::empty()));
    }

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type)
        .header(ACCEPT_RANGES, "bytes")
        .header(CONTENT_LENGTH, artifact_bytes.len().to_string())
        .header("X-Idempotency-Replayed", "false")
        .header("X-Pinned-Watermark", &desc.pinned_watermark)
        .header("X-Artifact-Sha256", &desc.sha256);
    if let Some(ref lsn) = export_wal_lsn {
        builder = builder.header("X-Wal-Lsn", lsn);
    }
    builder
        .body(Body::from(artifact_bytes))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}
