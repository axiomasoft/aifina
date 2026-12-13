use super::*;

pub(super) fn parse_pg_stored_receipt_outcome(
    status_code: u16,
    stored_json: String,
) -> StoredReceiptOutcome {
    if let Ok(StoredReceiptOutcome::StreamingArtifact(desc)) =
        serde_json::from_str::<StoredReceiptOutcome>(&stored_json)
    {
        return StoredReceiptOutcome::StreamingArtifact(desc);
    }
    StoredReceiptOutcome::UnaryJson {
        status_code,
        cached_response_jcs: stored_json,
    }
}

pub(super) async fn build_replayed_response(
    state: &ApiState,
    ctx: &TenantCtx,
    held_shared_pod_permit: bool,
    req_headers: &axum::http::HeaderMap,
    outcome: StoredReceiptOutcome,
    commit_wal_lsn: Option<&str>,
) -> Response<Body> {
    match outcome {
        StoredReceiptOutcome::UnaryJson {
            status_code,
            cached_response_jcs,
        } => {
            let status = StatusCode::from_u16(status_code).unwrap_or(StatusCode::OK);
            let mut builder = Response::builder()
                .status(status)
                .header(CONTENT_TYPE, JSON_CONTENT_TYPE)
                .header("X-Idempotency-Replayed", "true");
            if let Some(lsn) = commit_wal_lsn
                && let Ok(hv) = HeaderValue::from_str(lsn)
            {
                builder = builder.header("X-Wal-Lsn", hv);
            }
            builder
                .body(Body::from(cached_response_jcs.into_bytes()))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }
        StoredReceiptOutcome::StreamingArtifact(desc) => {
            if !desc.continuation.is_empty() {
                return crate::router::export::replay_chunks(
                    state,
                    ctx,
                    held_shared_pod_permit,
                    req_headers,
                    desc,
                    commit_wal_lsn,
                );
            }
            let range_hdr = req_headers.get(RANGE).and_then(|v| v.to_str().ok());
            if let Some(rh) = range_hdr {
                if let Some((start, end)) = parse_single_byte_range(rh, desc.content_length) {
                    match with_pg_custody_context(
                        ctx.clone(),
                        held_shared_pod_permit,
                        state.custody.get_blob_stream(
                            &ctx.org_id,
                            &desc.blob_ref,
                            Some(start),
                            Some(end),
                        ),
                    )
                    .await
                    {
                        Ok(slice) => {
                            let content_range =
                                format!("bytes {start}-{end}/{}", desc.content_length);
                            let mut builder = Response::builder()
                                .status(StatusCode::PARTIAL_CONTENT)
                                .header(CONTENT_TYPE, &desc.content_type)
                                .header(ACCEPT_RANGES, "bytes")
                                .header(CONTENT_RANGE, content_range)
                                .header(CONTENT_LENGTH, slice.len().to_string())
                                .header("X-Idempotency-Replayed", "true")
                                .header("X-Pinned-Watermark", &desc.pinned_watermark);
                            if let Ok(hv) = HeaderValue::from_str(&desc.sha256) {
                                builder = builder.header("X-Artifact-Sha256", hv);
                            }
                            if let Some(lsn) = commit_wal_lsn
                                && let Ok(hv) = HeaderValue::from_str(lsn)
                            {
                                builder = builder.header("X-Wal-Lsn", hv);
                            }
                            return builder
                                .body(Body::from(slice))
                                .unwrap_or_else(|_| Response::new(Body::empty()));
                        }
                        Err(prob) => return jcs_problem_response(&prob),
                    }
                }
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(CONTENT_RANGE, format!("bytes */{}", desc.content_length))
                    .body(Body::empty())
                    .unwrap_or_else(|_| Response::new(Body::empty()));
            }

            match with_pg_custody_context(
                ctx.clone(),
                held_shared_pod_permit,
                state
                    .custody
                    .get_blob_stream(&ctx.org_id, &desc.blob_ref, None, None),
            )
            .await
            {
                Ok(all_bytes) => {
                    let mut builder = Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, &desc.content_type)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(CONTENT_LENGTH, all_bytes.len().to_string())
                        .header("X-Idempotency-Replayed", "true")
                        .header("X-Pinned-Watermark", &desc.pinned_watermark)
                        .header("X-Artifact-Sha256", &desc.sha256);
                    if let Some(lsn) = commit_wal_lsn
                        && let Ok(hv) = HeaderValue::from_str(lsn)
                    {
                        builder = builder.header("X-Wal-Lsn", hv);
                    }
                    builder
                        .body(Body::from(all_bytes))
                        .unwrap_or_else(|_| Response::new(Body::empty()))
                }
                Err(prob) => jcs_problem_response(&prob),
            }
        }
    }
}
