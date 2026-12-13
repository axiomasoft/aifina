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
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use axum::http::{HeaderMap, Response, StatusCode};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

pub(crate) async fn serve_artifact(
    state: Arc<ApiState>,
    headers: HeaderMap,
    pctx: PipelineRequestContext,
    artifact_bytes: Vec<u8>,
    content_type: &'static str,
) -> Response<Body> {
    let pin = format!("wm_{}", pctx.tenant_ctx.policy_epoch);
    serve_pinned_artifact(state, headers, pctx, artifact_bytes, content_type, pin).await
}
pub(crate) async fn serve_pinned_artifact(
    state: Arc<ApiState>,
    headers: HeaderMap,
    pctx: PipelineRequestContext,
    artifact_bytes: Vec<u8>,
    content_type: &'static str,
    pinned_watermark: String,
) -> Response<Body> {
    deliver(
        state,
        headers,
        pctx,
        Source::Bytes(artifact_bytes),
        content_type,
        pinned_watermark,
    )
    .await
}

enum Source {
    Bytes(Vec<u8>),
    File(tokio::fs::File),
}
const CHUNK: u64 = 1_048_576;

pub(crate) async fn serve_file(
    state: Arc<ApiState>,
    headers: HeaderMap,
    pctx: PipelineRequestContext,
    file: std::fs::File,
    content_type: &'static str,
    pinned_watermark: String,
) -> Response<Body> {
    deliver(
        state,
        headers,
        pctx,
        Source::File(tokio::fs::File::from_std(file)),
        content_type,
        pinned_watermark,
    )
    .await
}

fn io_error(e: std::io::Error) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
}

async fn retain(
    state: &ApiState,
    pctx: &PipelineRequestContext,
    source: &mut Source,
    content_type: &str,
    key: &str,
    pinned_watermark: String,
) -> Result<StreamingArtifactDescriptor, ProblemDetails> {
    let org = &pctx.tenant_ctx.org_id;
    let mut continuation = Vec::new();
    let (blob_ref, sha256, content_length) = match source {
        Source::Bytes(bytes) => {
            let receipt = state
                .custody
                .put_immutable_blob(org, bytes, content_type, key)
                .await?;
            if receipt.size_bytes != bytes.len() as u64 {
                return Err(io_error(std::io::Error::other("custody length mismatch")));
            }
            (receipt.blob_ref, receipt.sha256_hex, receipt.size_bytes)
        }
        Source::File(file) => {
            file.rewind().await.map_err(io_error)?;
            let len = file.metadata().await.map_err(io_error)?.len();
            let mut buf = vec![0; len.min(CHUNK) as usize];
            let mut hash = Sha256::new();
            let mut offset = 0;
            let mut first = None;
            while offset < len {
                buf.truncate((len - offset).min(CHUNK) as usize);
                file.read_exact(&mut buf).await.map_err(io_error)?;
                hash.update(&buf);
                let mime = if len > CHUNK {
                    "application/octet-stream"
                } else {
                    content_type
                };
                let part_key = if offset == 0 {
                    key.to_owned()
                } else {
                    format!("{key}/{offset}")
                };
                let receipt = state
                    .custody
                    .put_immutable_blob(org, &buf, mime, &part_key)
                    .await?;
                if receipt.size_bytes != buf.len() as u64
                    || receipt.sha256_hex != hex::encode(Sha256::digest(&buf))
                {
                    return Err(io_error(std::io::Error::other("custody chunk mismatch")));
                }
                if offset == 0 {
                    first = Some(receipt.blob_ref);
                } else {
                    continuation.push(receipt.blob_ref);
                }
                offset += receipt.size_bytes;
            }
            (
                first.ok_or_else(|| io_error(std::io::Error::other("empty export")))?,
                hex::encode(hash.finalize()),
                len,
            )
        }
    };
    Ok(StreamingArtifactDescriptor {
        blob_ref,
        continuation,
        sha256,
        content_length,
        content_type: content_type.to_owned(),
        pinned_watermark,
    })
}

async fn deliver(
    state: Arc<ApiState>,
    headers: HeaderMap,
    pctx: PipelineRequestContext,
    mut source: Source,
    content_type: &'static str,
    pinned_watermark: String,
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
        retain(
            &state,
            &pctx,
            &mut source,
            content_type,
            &claim.idempotency_key,
            pinned_watermark,
        ),
    )
    .await;
    let desc = match put_res {
        Ok(d) => d,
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

    let range = match requested(&headers, desc.content_length) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let (start, len) = range.map_or((0, desc.content_length), |(a, b)| (a, b - a + 1));
    let body = match source {
        Source::Bytes(bytes) => {
            Body::from(bytes::Bytes::from(bytes).slice(start as usize..(start + len) as usize))
        }
        Source::File(mut file) => {
            if let Err(e) = file.seek(std::io::SeekFrom::Start(start)).await {
                return jcs_problem_response(&io_error(e));
            }
            Body::from_stream(tokio_util::io::ReaderStream::new(file.take(len)))
        }
    };
    response(&desc, range, body, false, export_wal_lsn.as_deref())
}

fn requested(headers: &HeaderMap, len: u64) -> Result<Option<(u64, u64)>, Response<Body>> {
    headers
        .get(RANGE)
        .map(|h| {
            h.to_str()
                .ok()
                .and_then(|v| parse_single_byte_range(v, len))
                .ok_or_else(|| {
                    Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header(CONTENT_RANGE, format!("bytes */{len}"))
                        .body(Body::empty())
                        .unwrap_or_default()
                })
        })
        .transpose()
}

fn response(
    desc: &StreamingArtifactDescriptor,
    range: Option<(u64, u64)>,
    body: Body,
    replayed: bool,
    lsn: Option<&str>,
) -> Response<Body> {
    let mut builder = Response::builder()
        .header(CONTENT_TYPE, &desc.content_type)
        .header(ACCEPT_RANGES, "bytes")
        .header("X-Idempotency-Replayed", replayed.to_string())
        .header("X-Pinned-Watermark", &desc.pinned_watermark)
        .header("X-Artifact-Sha256", &desc.sha256);
    if let Some(lsn) = lsn {
        builder = builder.header("X-Wal-Lsn", lsn);
    }
    if let Some((a, b)) = range {
        builder = builder
            .status(StatusCode::PARTIAL_CONTENT)
            .header(
                CONTENT_RANGE,
                format!("bytes {a}-{b}/{}", desc.content_length),
            )
            .header(CONTENT_LENGTH, b - a + 1);
    } else {
        builder = builder.header(CONTENT_LENGTH, desc.content_length);
    }
    builder.body(body).unwrap_or_default()
}

pub(crate) fn replay_chunks(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    held: bool,
    headers: &HeaderMap,
    desc: StreamingArtifactDescriptor,
    lsn: Option<&str>,
) -> Response<Body> {
    let range = match requested(headers, desc.content_length) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let (start, end) = range.unwrap_or((0, desc.content_length.saturating_sub(1)));
    let custody = state.custody.clone();
    let ctx = ctx.clone();
    let refs = std::iter::once(desc.blob_ref.clone())
        .chain(desc.continuation.iter().cloned())
        .collect::<Vec<_>>();
    let stream = futures_util::stream::iter(start / CHUNK..=end / CHUNK);
    let stream = futures_util::StreamExt::then(stream, move |i| {
        let ctx = ctx.clone();
        let custody = custody.clone();
        let blob = refs.get(i as usize).cloned();
        async move {
            let blob = blob.ok_or_else(|| std::io::Error::other("missing custody chunk"))?;
            let a = start.saturating_sub(i * CHUNK);
            let b = (end - i * CHUNK).min(CHUNK - 1);
            let bytes = with_pg_custody_context(
                ctx.clone(),
                held,
                custody.get_blob_stream(&ctx.org_id, &blob, Some(a), Some(b)),
            )
            .await
            .map_err(|e| std::io::Error::other(e.code))?;
            if bytes.len() as u64 != b - a + 1 {
                return Err(std::io::Error::other("incomplete custody range"));
            }
            Ok(bytes)
        }
    });
    response(&desc, range, Body::from_stream(stream), true, lsn)
}
