//! Shared-Pod Noisy Neighbor Shield (`PerOrgTokenBucket`, `ADR-010`, `P2.1 §3`).
//!
//! Enforces a non-overridable ceiling of `<= 4` concurrent OLTP transactions per `org_id`
//! on `SHARED_POD` and a wait timeout ceiling of `<= 1500 ms` -> RFC 9457 `429`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::pool_factory::PgStoreError;

/// Hard non-overridable concurrent OLTP transaction ceiling per organization on a Shared Pod.
pub const HARD_MAX_CONCURRENT_OLTP_PER_ORG: usize = 4;

/// Hard non-overridable maximum wait window (ms) before emitting `429 aifina.infra.rate_limited`.
pub const HARD_MAX_WAIT_MS_PER_ORG: u64 = 1_500;

/// Per-organization shared-pod concurrency limiter holding RAII semaphore permits.
#[derive(Debug)]
pub struct PerOrgTokenBucket {
    buckets: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl Default for PerOrgTokenBucket {
    fn default() -> Self {
        Self {
            buckets: Mutex::new(HashMap::new()),
        }
    }
}

impl PerOrgTokenBucket {
    /// Creates a new [`PerOrgTokenBucket`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Rejects fail-closed any caller configuration attempting to raise the concurrency cap
    /// above [`HARD_MAX_CONCURRENT_OLTP_PER_ORG`] or wait timeout above [`HARD_MAX_WAIT_MS_PER_ORG`].
    pub fn validate_requested_limits(
        requested_max_concurrent: Option<usize>,
        requested_wait_ms: Option<u64>,
    ) -> Result<(), PgStoreError> {
        if let Some(cap) = requested_max_concurrent
            && (cap == 0 || cap > HARD_MAX_CONCURRENT_OLTP_PER_ORG)
        {
            return Err(PgStoreError::AdmissionLimitOverrideRejected(format!(
                "requested shared-pod concurrency {cap} violates 1..={HARD_MAX_CONCURRENT_OLTP_PER_ORG} hard cap"
            )));
        }
        if let Some(wait) = requested_wait_ms
            && wait > HARD_MAX_WAIT_MS_PER_ORG
        {
            return Err(PgStoreError::AdmissionLimitOverrideRejected(format!(
                "requested shared-pod wait {wait}ms exceeds {HARD_MAX_WAIT_MS_PER_ORG}ms hard cap"
            )));
        }
        Ok(())
    }

    /// Acquires an RAII permit for `org_id` on a Shared Pod.
    ///
    /// Both concurrency (`<= 4`) and wait window (`<= 1500 ms`) are clamped and cannot be
    /// raised by callers. The returned `OwnedSemaphorePermit` MUST be held for the entire
    /// transaction lifetime and is automatically released on commit, error, or future cancellation.
    pub async fn acquire_shared_pod_slot(
        &self,
        org_id: &str,
        requested_wait_ms: u64,
    ) -> Result<OwnedSemaphorePermit, PgStoreError> {
        let sem = {
            let mut guard = self
                .buckets
                .lock()
                .map_err(|_| PgStoreError::Backend("token bucket mutex poisoned".to_owned()))?;
            Arc::clone(
                guard
                    .entry(org_id.to_owned())
                    .or_insert_with(|| Arc::new(Semaphore::new(HARD_MAX_CONCURRENT_OLTP_PER_ORG))),
            )
        };

        let capped_wait = Duration::from_millis(requested_wait_ms.min(HARD_MAX_WAIT_MS_PER_ORG));
        match tokio::time::timeout(capped_wait, sem.acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(PgStoreError::OrgRateLimited),
        }
    }

    /// Returns the number of currently available permits for `org_id` (observability/testing).
    #[must_use]
    pub fn available_permits(&self, org_id: &str) -> usize {
        self.buckets
            .lock()
            .ok()
            .and_then(|g| g.get(org_id).map(|s| s.available_permits()))
            .unwrap_or(HARD_MAX_CONCURRENT_OLTP_PER_ORG)
    }
}
