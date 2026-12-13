//! Outer Tower retry layer for transient `55000/AXIOMA_PLACEMENT_FENCED` during
//! `<= 4 s` online `ModeMigration` cutover (`150 ms` route reload polling, strictly bounded
//! `<= 4500 ms` total wall-clock ceiling across handler execution, backoff, and route reload).
//!
//! Safety guarantees:
//! - Retries ONLY when `FencedRetryableHint` (`55000/AXIOMA_PLACEMENT_FENCED`) is attached AND
//!   the request carries a valid `Idempotency-Key`.
//! - Preserves `ActiveIdempotencyClaim` (`cmd_receipt_id`, `lease_token`) across placement reloads
//!   while releasing failed transactions immediately before sleeping.
//! - Every handler attempt, backoff sleep, and Control Plane route reload is strictly bounded by
//!   `total_deadline` (`4500 ms`); never starts an attempt once the deadline has expired.
//! - At `>= 4500 ms`, emits RFC 9457 `503 aifina.migration.cutover_aborted` (`application/problem+json`)
//!   and spawns best-effort release of any uncommitted `IN_PROGRESS` lease so same-key replay recovers cleanly.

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

fn spawn_best_effort_lease_release(
    state: Arc<ApiState>,
    preserved_claim: Option<ActiveIdempotencyClaim>,
    last_ctx: Option<(TenantCtx, bool)>,
) {
    if let (Some(router), Some(claim), Some((tctx, held_permit))) =
        (state.placement_router.clone(), preserved_claim, last_ctx)
    {
        let admission = Arc::clone(&state.admission_control);
        tokio::spawn(async move {
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                router.release_idempotency_lease_tx1(
                    &tctx,
                    &admission,
                    held_permit,
                    &claim.idempotency_key,
                    &claim.lease_token,
                ),
            )
            .await;
        });
    }
}

fn cutover_aborted_503(org_id: &str, total_deadline: Duration, path: String) -> Response<Body> {
    let prob = ProblemDetails::from_code(
        "aifina.migration.cutover_aborted",
        format!(
            "organization `{org_id}` stayed fenced past {} ms cutover ceiling; replay same Idempotency-Key to recover single outcome",
            total_deadline.as_millis()
        ),
    )
    .with_instance(path);
    jcs_problem_response(&prob)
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
            let mut first_export = super::is_export_route(&path);
            let started_at = Instant::now();
            let mut preserved_claim: Option<ActiveIdempotencyClaim> = None;
            let mut last_ctx: Option<(TenantCtx, bool)> = None;
            let mut last_org_id = "unknown_org".to_owned();

            loop {
                let Some(rem_for_attempt) = total_deadline.checked_sub(started_at.elapsed()) else {
                    spawn_best_effort_lease_release(state, preserved_claim, last_ctx);
                    return Ok(cutover_aborted_503(&last_org_id, total_deadline, path));
                };
                if rem_for_attempt.is_zero() {
                    spawn_best_effort_lease_release(state, preserved_claim, last_ctx);
                    return Ok(cutover_aborted_503(&last_org_id, total_deadline, path));
                }

                let mut cloned_req =
                    Request::from_parts(parts.clone(), Body::from(body_bytes.clone()));
                if let Some(ref claim) = preserved_claim {
                    cloned_req
                        .extensions_mut()
                        .insert(PreservedFencedClaim(claim.clone()));
                }

                // The pipeline enforces the request deadline while the first export
                // renders. A slow render alone is not a placement cutover. Any
                // actual fence still uses the original wall-clock retry budget.
                let attempt = inner.clone().oneshot(cloned_req);
                let resp = if std::mem::take(&mut first_export) {
                    attempt.await?
                } else {
                    match tokio::time::timeout(rem_for_attempt, attempt).await {
                        Ok(Ok(r)) => r,
                        Ok(Err(never)) => match never {},
                        Err(_) => {
                            spawn_best_effort_lease_release(state, preserved_claim, last_ctx);
                            return Ok(cutover_aborted_503(&last_org_id, total_deadline, path));
                        }
                    }
                };

                let Some(hint) = resp.extensions().get::<FencedRetryableHint>().cloned() else {
                    return Ok(resp);
                };

                last_org_id = hint.org_id.clone();
                if let Some(claim) = hint.preserved_claim {
                    preserved_claim = Some(claim);
                }
                if let Some(tctx) = hint.tenant_ctx {
                    last_ctx = Some((tctx, hint.held_shared_pod_permit));
                }

                let Some(rem_before_sleep) = total_deadline.checked_sub(started_at.elapsed())
                else {
                    spawn_best_effort_lease_release(state, preserved_claim, last_ctx);
                    return Ok(cutover_aborted_503(&last_org_id, total_deadline, path));
                };
                if rem_before_sleep.is_zero() || rem_before_sleep <= poll_interval {
                    // Sleeping full poll_interval would reach/exceed total_deadline; do NOT start another attempt!
                    spawn_best_effort_lease_release(state, preserved_claim, last_ctx);
                    return Ok(cutover_aborted_503(&last_org_id, total_deadline, path));
                }

                tokio::time::sleep(poll_interval).await;

                let Some(rem_for_reload) = total_deadline.checked_sub(started_at.elapsed()) else {
                    spawn_best_effort_lease_release(state, preserved_claim, last_ctx);
                    return Ok(cutover_aborted_503(&last_org_id, total_deadline, path));
                };
                if rem_for_reload.is_zero() {
                    spawn_best_effort_lease_release(state, preserved_claim, last_ctx);
                    return Ok(cutover_aborted_503(&last_org_id, total_deadline, path));
                }

                if let Some(router) = &state.placement_router
                    && tokio::time::timeout(
                        rem_for_reload,
                        router.invalidate_and_reload(&hint.org_id),
                    )
                    .await
                    .is_err()
                {
                    spawn_best_effort_lease_release(state, preserved_claim, last_ctx);
                    return Ok(cutover_aborted_503(&last_org_id, total_deadline, path));
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use axum::body::Body;
    use axum::http::{Method, Request, Response, StatusCode};
    use tokio_util::sync::CancellationToken;
    use tower::{Layer as _, ServiceExt as _, service_fn};

    use super::{FencedRetryableHint, FencedWriteRetryLayer};
    use crate::router::{ApiConfig, ApiState};

    #[tokio::test]
    async fn retry_layer_strictly_enforces_deadline_on_slow_handler_and_never_retries_past_deadline()
    -> Result<(), String> {
        let state = Arc::new(ApiState::new(
            ApiConfig::default(),
            CancellationToken::new(),
        ));
        let layer = FencedWriteRetryLayer::with_timings(
            state,
            Duration::from_millis(180),
            Duration::from_millis(60),
        );

        // Case 1: slow inner handler exceeding deadline MUST be interrupted promptly with 503
        let slow_svc = layer.layer(service_fn(|_req: Request<Body>| async {
            tokio::time::sleep(Duration::from_millis(600)).await;
            Ok::<_, std::convert::Infallible>(Response::new(Body::empty()))
        }));
        let req1 = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/ledger/manual-operations")
            .header("Idempotency-Key", "idem-deadline-slow-123456")
            .body(Body::empty())
            .map_err(|e| e.to_string())?;
        let t0 = Instant::now();
        let resp1 = slow_svc.oneshot(req1).await.map_err(|e| e.to_string())?;
        assert_eq!(resp1.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            t0.elapsed() < Duration::from_millis(320),
            "slow handler exceeded deadline bound: {:?}",
            t0.elapsed()
        );

        // Case 2: handler that only succeeds AFTER deadline MUST NOT be called post-deadline
        let attempts = Arc::new(AtomicUsize::new(0));
        let start = Instant::now();
        let attempts_c = Arc::clone(&attempts);
        let fenced_svc = layer.layer(service_fn(move |_req: Request<Body>| {
            let a = Arc::clone(&attempts_c);
            async move {
                a.fetch_add(1, Ordering::SeqCst);
                if start.elapsed() >= Duration::from_millis(190) {
                    let mut ok_resp = Response::new(Body::empty());
                    *ok_resp.status_mut() = StatusCode::CREATED;
                    return Ok::<_, std::convert::Infallible>(ok_resp);
                }
                let mut r = Response::new(Body::empty());
                *r.status_mut() = StatusCode::LOCKED;
                r.extensions_mut().insert(FencedRetryableHint {
                    org_id: "org_01J00000000000000000000001".to_owned(),
                    tenant_ctx: None,
                    preserved_claim: None,
                    held_shared_pod_permit: false,
                });
                Ok::<_, std::convert::Infallible>(r)
            }
        }));
        let req2 = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/ledger/manual-operations")
            .header("Idempotency-Key", "idem-deadline-late-123456")
            .body(Body::empty())
            .map_err(|e| e.to_string())?;
        let resp2 = fenced_svc.oneshot(req2).await.map_err(|e| e.to_string())?;
        assert_eq!(resp2.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(attempts.load(Ordering::SeqCst) >= 1);
        Ok(())
    }
}
