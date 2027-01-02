use super::ApiState;
use std::sync::atomic::Ordering;

impl ApiState {
    /// Overrides the wall clock (in Unix epoch seconds) for deterministic TTL/lease tests.
    pub fn set_clock_override_epoch_secs(&self, epoch_secs: Option<i64>) {
        self.clock_override_secs
            .store(epoch_secs.unwrap_or(-1), Ordering::Release);
    }

    /// Returns the overridden clock value when active.
    #[must_use]
    pub fn clock_override_epoch_secs(&self) -> Option<i64> {
        let v = self.clock_override_secs.load(Ordering::Acquire);
        (v >= 0).then_some(v)
    }

    pub(crate) fn clock_override_handle(&self) -> std::sync::Arc<std::sync::atomic::AtomicI64> {
        std::sync::Arc::clone(&self.clock_override_secs)
    }

    /// Flips `/readyz` readiness flag (`false` -> `503 Service Unavailable`).
    pub fn set_ready(&self, ready: bool) {
        self.ready.store(ready, Ordering::Release);
    }

    pub(super) fn ready_flag(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    pub(super) fn requires_persistent_sdk_storage(&self) -> bool {
        self.production_fail_closed.load(Ordering::Acquire)
            || self.placement_router.is_some()
            || self.sdk_runtime.is_unconfigured()
            || self.sdk_runtime.has_persistent_store()
    }

    pub(super) fn verifying_keys_ready(&self) -> bool {
        !self.production_fail_closed.load(Ordering::Acquire)
            || self
                .entitlement_store
                .as_ref()
                .is_some_and(|s| s.verifying_key_count() > 0)
    }

    /// Check the live SDK schema on every primary, or on the attached SQLite host.
    pub async fn verify_sdk_storage_ready(&self) -> Result<(), aifina_core::ProblemDetails> {
        self.sdk_runtime.verify_persistent_store_ready().await
    }

    /// Cached readiness including the last schema probe on routed or production nodes.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.ready_flag()
            && self.verifying_keys_ready()
            && self.sdk_runtime.is_relay_coverage_ready()
            && (!self.requires_persistent_sdk_storage()
                || (self.sdk_runtime.has_persistent_store()
                    && self.sdk_runtime.is_schema_verified()))
    }

    /// Configures an in-transaction PostgreSQL `pg_sleep` hold for a specific organization
    /// (used in live E2E noisy-neighbor tests so slow Org A transactions are genuinely open in PG).
    pub fn set_org_pg_tx_slow_hold(&self, org_id: Option<(String, u32)>) {
        if let Ok(mut g) = self.pg_tx_slow_hold.lock() {
            *g = org_id;
        }
        self.active_slow_org_pg_tx.store(0, Ordering::SeqCst);
        self.peak_slow_org_pg_tx.store(0, Ordering::SeqCst);
    }

    /// Current count of open in-flight PG transactions for the configured slow org.
    #[must_use]
    pub fn active_slow_org_pg_tx(&self) -> usize {
        self.active_slow_org_pg_tx.load(Ordering::SeqCst)
    }

    /// Peak concurrent open PG transactions observed for the configured slow org.
    #[must_use]
    pub fn peak_slow_org_pg_tx(&self) -> usize {
        self.peak_slow_org_pg_tx.load(Ordering::SeqCst)
    }

    pub(super) fn slow_hold_ms_for_org(&self, org_id: &str) -> Option<u32> {
        self.pg_tx_slow_hold.lock().ok().and_then(|g| {
            g.as_ref()
                .and_then(|(target, ms)| (target == org_id).then_some(*ms))
        })
    }

    pub(super) fn record_slow_org_pg_tx_enter(&self) {
        let now_active = self.active_slow_org_pg_tx.fetch_add(1, Ordering::SeqCst) + 1;
        let mut prev_peak = self.peak_slow_org_pg_tx.load(Ordering::SeqCst);
        while now_active > prev_peak {
            match self.peak_slow_org_pg_tx.compare_exchange_weak(
                prev_peak,
                now_active,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => prev_peak = actual,
            }
        }
    }

    pub(super) fn record_slow_org_pg_tx_exit(&self) {
        self.active_slow_org_pg_tx.fetch_sub(1, Ordering::SeqCst);
    }
}
