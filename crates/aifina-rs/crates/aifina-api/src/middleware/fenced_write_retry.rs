//! Outer Tower retry layer for transient `55000/AXIOMA_PLACEMENT_FENCED` during
//! `<= 4 s` online `ModeMigration` cutover (`150 ms` route reload polling, `4500 ms` total ceiling).
//!
//! Safety guarantees:
//! - Retries ONLY when `FencedRetryableHint` (`55000/AXIOMA_PLACEMENT_FENCED`) is attached AND
//!   the request carries a valid `Idempotency-Key`.
//! - Preserves `ActiveIdempotencyClaim` (`cmd_receipt_id`, `lease_token`) across placement reloads
//!   while releasing failed transactions immediately before sleeping.
//! - At `>= 4500 ms`, emits RFC 9457 `503 aifina.migration.cutover_aborted` (`application/problem+json`)
//!   after best-effort releasing any un-committed `IN_PROGRESS` lease so same-key replay recovers cleanly.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use aifina_core::{ProblemDetails, TenantCtx};
use axum::body::Body;
use axum::extract::Request;
use axum::http::Response;
use http_body_util::BodyExt;
use tower::{Layer, Service, ServiceExt};

use crate::idempotency::validate_idempotency_key;
use crate::middleware::ActiveIdempotencyClaim;
use crate::router::ApiState;
use crate::wire::jcs_problem_response;

/// Placement reload retry interval (`~150 ms`).
pub const FENCED_RETRY_POLL_INTERVAL_MS: u64 = 150;
/// Total retry wall-clock ceiling (`4500 ms` -> `503 aifina.migration.cutover_aborted`).
pub const FENCED_RETRY_TOTAL_DEADLINE_MS: u64 = 4_500;

/// Extension attached to responses that failed strictly due to `55000/AXIOMA_PLACEMENT_FENCED`.
#[derive(Debug, Clone)]
pub struct FencedRetryableHint {
    /// Organization ID whose placement/epoch fenced the write.
    pub org_id: String,
    /// Optional `TenantCtx` extracted before fencing (for best-effort release at timeout).
    pub tenant_ctx: Option<TenantCtx>,
    /// Preserved `TX1` claim (`cmd_receipt_id`, `lease_token`) when failure happened after TX1.
    pub preserved_claim: Option<ActiveIdempotencyClaim>,
    /// Whether this failure already acquired a Shared-Pod permit.
    pub held_shared_pod_permit: bool,
}

/// Request extension injecting an earlier attempt's `ActiveIdempotencyClaim` across retries.
#[derive(Debug, Clone)]
pub struct PreservedFencedClaim(pub ActiveIdempotencyClaim);

/// Request extension holding validated raw binary bytes for non-JSON CAS chunk `PATCH` routes.
#[derive(Debug, Clone)]
pub struct RawCasChunkBytes(pub axum::body::Bytes);

/// Tower [`Layer`] wrapping handlers + `nine_barrier_pipeline` with bounded placement retry.
#[derive(Clone)]
pub struct FencedWriteRetryLayer {
    state: Arc<ApiState>,
    total_deadline: Duration,
    poll_interval: Duration,
}

impl FencedWriteRetryLayer {
    /// Constructs the canonical `4500 ms` / `150 ms` fenced-write retry layer.
    #[must_use]
    pub fn new(state: Arc<ApiState>) -> Self {
        Self {
            state,
            total_deadline: Duration::from_millis(FENCED_RETRY_TOTAL_DEADLINE_MS),
            poll_interval: Duration::from_millis(FENCED_RETRY_POLL_INTERVAL_MS),
        }
    }

    /// Custom bounds (used in tests for fast deterministic verification if desired).
    #[must_use]
    pub fn with_timings(
        state: Arc<ApiState>,
        total_deadline: Duration,
        poll_interval: Duration,
    ) -> Self {
        Self {
            state,
            total_deadline,
            poll_interval,
        }
    }
}

impl<S> Layer<S> for FencedWriteRetryLayer {
    type Service = FencedWriteRetryService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        FencedWriteRetryService {
            inner,
            state: Arc::clone(&self.state),
            total_deadline: self.total_deadline,
            poll_interval: self.poll_interval,
        }
    }
}

/// Outer Tower [`Service`] executing buffered retries strictly on valid `Idempotency-Key` requests.
#[derive(Clone)]
pub struct FencedWriteRetryService<S> {
    inner: S,
    state: Arc<ApiState>,
    total_deadline: Duration,
    poll_interval: Duration,
}

impl<S> Service<Request> for FencedWriteRetryService<S>
where
    S: Service<Request, Response = Response<Body>, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response<Body>, Infallible>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        let raw_idem = req
            .headers()
            .get("Idempotency-Key")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let retry_eligible = validate_idempotency_key(raw_idem.as_deref()).is_ok();

        if !retry_eligible {
            return Box::pin(self.inner.clone().oneshot(req));
        }

        let inner = self.inner.clone();
        let state = Arc::clone(&self.state);
        let total_deadline = self.total_deadline;
        let poll_interval = self.poll_interval;

        Box::pin(async move {
            let max_bytes = state.config.max_body_bytes;
            let (parts, body) = req.into_parts();
            let mut acc = Vec::new();
            let mut body_stream = body;
            while let Some(frame_res) = body_stream.frame().await {
                match frame_res {
                    Ok(frame) => {
                        if let Ok(chunk) = frame.into_data() {
                            if acc.len().saturating_add(chunk.len()) > max_bytes {
                                let prob = ProblemDetails::from_code(
                                    "aifina.http.payload_too_large",
                                    format!("request body exceeded {max_bytes} bytes"),
                                );
                                return Ok(jcs_problem_response(&prob));
                            }
                            acc.extend_from_slice(&chunk);
                        }
                    }
                    Err(e) => {
                        let prob = ProblemDetails::from_code(
                            "aifina.validation.invalid_payload",
                            format!("request body read error: {e}"),
                        );
                        return Ok(jcs_problem_response(&prob));
                    }
                }
            }
            let body_bytes = axum::body::Bytes::from(acc);
            let path = parts.uri.path().to_owned();
            let started_at = Instant::now();
            let mut preserved_claim: Option<ActiveIdempotencyClaim> = None;
            let mut last_ctx: Option<(TenantCtx, bool)> = None;

            loop {
                let mut cloned_req =
                    Request::from_parts(parts.clone(), Body::from(body_bytes.clone()));
                if let Some(ref claim) = preserved_claim {
                    cloned_req
                        .extensions_mut()
                        .insert(PreservedFencedClaim(claim.clone()));
                }

                let resp = match inner.clone().oneshot(cloned_req).await {
                    Ok(r) => r,
                    Err(never) => match never {},
                };

                let Some(hint) = resp.extensions().get::<FencedRetryableHint>().cloned() else {
                    return Ok(resp);
                };

                if let Some(claim) = hint.preserved_claim {
                    preserved_claim = Some(claim);
                }
                if let Some(tctx) = hint.tenant_ctx {
                    last_ctx = Some((tctx, hint.held_shared_pod_permit));
                }

                let elapsed = started_at.elapsed();
                if elapsed >= total_deadline {
                    if let (Some(router), Some(claim), Some((tctx, held_permit))) =
                        (&state.placement_router, preserved_claim, last_ctx)
                    {
                        let _ = router
                            .release_idempotency_lease_tx1(
                                &tctx,
                                &state.admission_control,
                                held_permit,
                                &claim.idempotency_key,
                                &claim.lease_token,
                            )
                            .await;
                    }
                    let prob = ProblemDetails::from_code(
                        "aifina.migration.cutover_aborted",
                        format!(
                            "organization `{}` stayed fenced past {} ms cutover ceiling; replay same Idempotency-Key to recover single outcome",
                            hint.org_id,
                            total_deadline.as_millis()
                        ),
                    )
                    .with_instance(path);
                    return Ok(jcs_problem_response(&prob));
                }

                let rem = total_deadline.saturating_sub(elapsed);
                tokio::time::sleep(poll_interval.min(rem)).await;

                if let Some(router) = &state.placement_router {
                    let _ = router.invalidate_and_reload(&hint.org_id).await;
                }
            }
        })
    }
}
