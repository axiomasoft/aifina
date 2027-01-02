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
            let Ok(status) = StatusCode::from_u16(status_code) else {
                return crate::wire::wire_error_response("invalid stored receipt status");
            };
            let content_type = if status_code >= 400
                && serde_json::from_str::<serde_json::Value>(&cached_response_jcs)
                    .is_ok_and(|v| v["type"].is_string() && v["code"].is_string())
            {
                crate::wire::PROBLEM_JSON_CONTENT_TYPE
            } else {
                JSON_CONTENT_TYPE
            };
            let mut builder = Response::builder()
                .status(status)
                .header(CONTENT_TYPE, content_type)
                .header("X-Idempotency-Replayed", "true");
            if let Some(lsn) = commit_wal_lsn
                && let Ok(hv) = HeaderValue::from_str(lsn)
            {
                builder = builder.header("X-Wal-Lsn", hv);
            }
            builder
                .body(Body::from(cached_response_jcs.into_bytes()))
                .unwrap_or_else(crate::wire::wire_error_response)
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
            let range = match crate::wire::requested_byte_range(req_headers, desc.content_length) {
                Ok(range) => range,
                Err(response) => return response,
            };
            let (start, end, len) = range.map_or((None, None, desc.content_length), |(a, b)| {
                (Some(a), Some(b), b - a + 1)
            });
            match with_pg_custody_context(
                ctx.clone(),
                held_shared_pod_permit,
                state
                    .custody
                    .get_blob_stream(&ctx.org_id, &desc.blob_ref, start, end),
            )
            .await
            {
                Ok(bytes) if u64::try_from(bytes.len()) == Ok(len) => {
                    crate::router::export::response(
                        &desc,
                        range,
                        Body::from(bytes),
                        true,
                        commit_wal_lsn,
                    )
                }
                Ok(_) => crate::wire::wire_error_response("incomplete custody range"),
                Err(prob) => jcs_problem_response(&prob),
            }
        }
    }
}
