//! Freeze SDK responses once for the HTTP client and the TX2 receipt.
#![forbid(unsafe_code)]

use super::{
    ActiveTxCommitGuard, ApiState, Body, PipelineRequestContext, ProblemDetails, Response,
    StatusCode, Value, jcs_problem_response,
};
use crate::middleware::ActiveIdempotencyClaim;
use crate::wire::{JSON_CONTENT_TYPE, ResponseMeta, SuccessEnvelope};
use aifina_core::canonicalize_jcs_string;
use aifina_store_pg::{
    PgStoreError, PlacementRouter, sdk_adapters::backend::with_sdk_held_shared_permit,
};
use std::sync::Arc;

struct PgCommittingDropGuard {
    cleanup: Option<aifina_ports::BoxFuture<'static, ()>>,
}

impl PgCommittingDropGuard {
    async fn ambiguous(&mut self, mark: impl Future<Output = Result<bool, PgStoreError>>) {
        // Keep the fallback armed if the inline attempt fails or gets cancelled.
        if mark.await.is_ok() {
            self.cleanup = None;
        }
    }
}

impl Drop for PgCommittingDropGuard {
    fn drop(&mut self) {
        if let Some(cleanup) = self.cleanup.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(cleanup);
        }
    }
}

pub(super) fn freeze_success(
    ctx: &PipelineRequestContext,
    claim: &ActiveIdempotencyClaim,
    data: Value,
) -> Result<String, ProblemDetails> {
    canonicalize_jcs_string(&SuccessEnvelope {
        data,
        meta: ResponseMeta {
            request_id: ctx.tenant_ctx.correlation_id.to_string(),
            cmd_receipt_id: Some(claim.cmd_receipt_id.to_string()),
            idempotency_replayed: false,
            policy_epoch: ctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    })
    .map_err(|e| ProblemDetails::from_code("aifina.sdk.invalid_receipt", e.to_string()))
}

pub(super) fn success_response(status: StatusCode, frozen: String) -> Response<Body> {
    let mut response = Response::new(Body::from(frozen));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static(JSON_CONTENT_TYPE),
    );
    headers.insert(
        "x-idempotency-replayed",
        axum::http::HeaderValue::from_static("false"),
    );
    response
}

pub(super) async fn run_pg_cas_mutation<F, Fut>(
    state: &ApiState,
    router: &Arc<PlacementRouter>,
    ctx: &PipelineRequestContext,
    claim: &ActiveIdempotencyClaim,
    mut tx_guard: ActiveTxCommitGuard,
    f: F,
) -> Response<Body>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(StatusCode, Value), ProblemDetails>>,
{
    let tenant = &ctx.tenant_ctx;
    let admission = &state.admission_control;
    let held = ctx.held_shared_pod_permit;
    let key = &claim.idempotency_key;
    let token = &claim.lease_token;
    let mut pg_guard = {
        let router = Arc::clone(router);
        let admission = Arc::clone(admission);
        let tenant = tenant.clone();
        let key = key.clone();
        let token = token.clone();
        PgCommittingDropGuard {
            cleanup: Some(Box::pin(async move {
                // A detached cleanup task must acquire its own admission permit.
                if let Err(err) = router
                    .mark_idempotency_ambiguous(&tenant, &admission, false, &key, &token)
                    .await
                {
                    tracing::warn!(%err, "SDK receipt cancellation cleanup failed");
                }
            })),
        }
    };
    let mark = || router.mark_idempotency_ambiguous(tenant, admission, held, key, token);
    tx_guard.arm_ambiguous();
    if let Err(e) = router
        .begin_commit_idempotency_tx2(tenant, admission, held, key, token)
        .await
    {
        // The WAL watermark read can fail after COMMIT. Only a known rejection
        // leaves TX1 free to release an IN_PROGRESS claim.
        if matches!(
            e,
            PgStoreError::IdempotencyInProgress(_)
                | PgStoreError::PlacementFenced(_)
                | PgStoreError::OrgRateLimited
        ) {
            pg_guard.cleanup = None;
        } else {
            pg_guard.ambiguous(mark()).await;
        }
        return jcs_problem_response(&e.to_problem_details());
    }

    // COMMITTING cannot be released by TX1. A dispatch error can follow a durable write.
    let result = with_sdk_held_shared_permit(held, f()).await;
    let (status, frozen, problem_response) = match result {
        Ok((status, data)) => (status, freeze_success(ctx, claim, data), None),
        Err(p) if p.status < 500 => {
            let raw = canonicalize_jcs_string(&p).map_err(|e| {
                ProblemDetails::from_code("aifina.sdk.invalid_receipt", e.to_string())
            });
            let response = jcs_problem_response(&p);
            (response.status(), raw, Some(response))
        }
        Err(p) => {
            pg_guard.ambiguous(mark()).await;
            return jcs_problem_response(&p);
        }
    };
    let frozen = match frozen {
        Ok(raw) => raw,
        Err(p) => {
            pg_guard.ambiguous(mark()).await;
            return jcs_problem_response(&p);
        }
    };
    let post_lsn = match router
        .complete_idempotency_tx2_cas(
            tenant,
            admission,
            held,
            key,
            token,
            i32::from(status.as_u16()),
            &frozen,
        )
        .await
    {
        Ok((_, post_lsn)) => post_lsn,
        Err(e) => {
            pg_guard.ambiguous(mark()).await;
            return jcs_problem_response(&e.to_problem_details());
        }
    };
    pg_guard.cleanup = None;
    tx_guard.disarm();
    let mut response = problem_response.unwrap_or_else(|| success_response(status, frozen));
    if !post_lsn.is_empty()
        && let Ok(value) = axum::http::HeaderValue::from_str(&post_lsn)
    {
        response.headers_mut().insert("x-wal-lsn", value);
    }
    response
}
