//! Shared-Pod `PlacementRouter` + `PerOrgTokenBucket` admission middleware (`ADR-009`, `ADR-010`).
//!
//! Enforces fail-closed route resolution, rejects caller overrides above `4` concurrent OLTP
//! transactions or `1500 ms` wait, and returns an RAII [`OwnedSemaphorePermit`] held strictly
//! across transaction execution and released automatically on completion, error, or cancel.

use aifina_core::ProblemDetails;
use aifina_store_pg::{
    HARD_MAX_CONCURRENT_OLTP_PER_ORG, HARD_MAX_WAIT_MS_PER_ORG, PerOrgTokenBucket, PodTierKind,
};
use axum::http::HeaderMap;
use tokio::sync::OwnedSemaphorePermit;

use crate::router::ApiState;

/// Validates that HTTP request headers do not attempt to raise Shared-Pod admission limits
/// above the hard `Noisy Neighbor Shield` ceilings (`<= 4` concurrent tx, `<= 1500 ms` wait).
pub fn validate_no_rate_limit_override_headers(headers: &HeaderMap) -> Result<(), ProblemDetails> {
    if headers.contains_key("X-Rate-Limit-Override") {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "X-Rate-Limit-Override header is forbidden; Noisy Neighbor Shield limits cannot be overridden",
        ));
    }
    if let Some(hv) = headers
        .get("X-Org-Concurrency-Limit")
        .and_then(|v| v.to_str().ok())
    {
        let parsed = hv.trim().parse::<usize>().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "invalid X-Org-Concurrency-Limit integer",
            )
        })?;
        PerOrgTokenBucket::validate_requested_limits(Some(parsed), None)
            .map_err(|e| e.to_problem_details())?;
    }
    if let Some(hv) = headers
        .get("X-Org-Wait-Timeout-Ms")
        .and_then(|v| v.to_str().ok())
    {
        let parsed = hv.trim().parse::<u64>().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "invalid X-Org-Wait-Timeout-Ms integer",
            )
        })?;
        PerOrgTokenBucket::validate_requested_limits(None, Some(parsed))
            .map_err(|e| e.to_problem_details())?;
    }
    Ok(())
}

/// Resolves the organization route via `PlacementRouter` (when configured) and acquires a
/// `PerOrgTokenBucket` shared-pod RAII permit when `tier_kind == SHARED_POD`.
///
/// Rejects override headers fail-closed and maps `OrgRateLimited` to canonical RFC 9457
/// `429 aifina.infra.rate_limited` with `Retry-After: 1`.
pub async fn admit_placement_and_rate_limit(
    state: &ApiState,
    headers: &HeaderMap,
    org_id: &str,
) -> Result<Option<OwnedSemaphorePermit>, (ProblemDetails, Option<u64>)> {
    validate_no_rate_limit_override_headers(headers).map_err(|p| (p, None))?;

    let Some(router) = &state.placement_router else {
        return Ok(None);
    };

    let route = router
        .resolve(org_id)
        .await
        .map_err(|e| (e.to_problem_details(), None))?;

    if route.tier_kind == PodTierKind::SharedPod {
        let permit = state
            .admission_control
            .acquire_shared_pod_slot(org_id, HARD_MAX_WAIT_MS_PER_ORG)
            .await
            .map_err(|e| {
                let prob = e.to_problem_details();
                let retry_after = if prob.status == 429 { Some(1u64) } else { None };
                (prob, retry_after)
            })?;
        const { assert!(HARD_MAX_CONCURRENT_OLTP_PER_ORG == 4) };
        return Ok(Some(permit));
    }

    Ok(None)
}
