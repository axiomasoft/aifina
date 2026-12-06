//! Per-store `ResourceLimiter` tracking peak memory and enforcing strictly 1 linear memory.

use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};

/// Resource limiter enforcing linear memory ceiling, `memories(1)`, and OOM tracking.
pub struct TrackingLimiter {
    inner: StoreLimits,
    max_memory_bytes: usize,
    /// Peak observed linear memory allocation in bytes.
    pub peak_memory_bytes: usize,
    /// Set to `true` whenever a linear memory growth request was denied.
    pub oom_rejected: bool,
}

impl TrackingLimiter {
    /// Creates a limiter capped at `max_memory_bytes` with strictly 1 linear memory.
    #[must_use]
    pub fn new(max_memory_bytes: usize) -> Self {
        let inner = StoreLimitsBuilder::new()
            .memory_size(max_memory_bytes)
            .table_elements(4_096)
            .instances(8)
            .tables(8)
            .memories(1)
            .trap_on_grow_failure(true)
            .build();
        Self {
            inner,
            max_memory_bytes,
            peak_memory_bytes: 0,
            oom_rejected: false,
        }
    }

    /// Returns peak observed memory usage rounded up to KiB.
    #[must_use]
    pub fn peak_kib(&self) -> u64 {
        (self.peak_memory_bytes as u64).div_ceil(1024)
    }
}

impl ResourceLimiter for TrackingLimiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.max_memory_bytes {
            self.oom_rejected = true;
            return Ok(false);
        }
        let ok = self.inner.memory_growing(current, desired, maximum)?;
        if ok {
            self.peak_memory_bytes = self.peak_memory_bytes.max(desired);
        } else {
            self.oom_rejected = true;
        }
        Ok(ok)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.inner.table_growing(current, desired, maximum)
    }

    fn instances(&self) -> usize {
        self.inner.instances()
    }

    fn tables(&self) -> usize {
        self.inner.tables()
    }

    fn memories(&self) -> usize {
        self.inner.memories()
    }
}
