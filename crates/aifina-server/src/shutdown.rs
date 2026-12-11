//! Cross-platform `GracefulShutdown` coordinator (`POSIX SIGINT/SIGTERM` + `Windows ctrl_c`/SCM)
//! executing the strict 5-phase shutdown sequence (`S03.01 §1.1`, `P1.5 §3.5`):
//!
//! 1. `/readyz` -> `503 Service Unavailable`
//! 2. Stop accepting new HTTP connections & drain HTTP (`<= 20 s`)
//! 3. Drain active in-flight transactions (`<= 10 s`)
//! 4. Close active WebSocket sessions with `1001 Going Away`
//! 5. Close DB / WASM pools (`release_idle_pool_memory`).

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use aifina_api::ApiState;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Strict ordered phase labels recorded during [`GracefulShutdown::execute_ordered_shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownPhase {
    /// Phase 1: `/readyz` flipped to `503`.
    ReadyzSet503,
    /// Phase 2: HTTP listener stopped accepting new connections & drained (`<= 20 s`).
    HttpAcceptStoppedAndDrained,
    /// Phase 3: Active in-flight transactions drained (`<= 10 s`).
    ActiveTxDrained,
    /// Phase 4: Active WebSocket connections closed with `1001 Going Away`.
    WsClosedGoingAway,
    /// Phase 5: Storage & runtime pools closed cleanly.
    PoolsClosed,
}

/// Cross-platform shutdown coordinator enforcing the strict 5-phase drain sequence.
#[derive(Clone)]
pub struct GracefulShutdown {
    http_stop: CancellationToken,
    http_drain_timeout: Duration,
    tx_drain_timeout: Duration,
    ws_drain_timeout: Duration,
    phases: Arc<Mutex<Vec<ShutdownPhase>>>,
}

impl GracefulShutdown {
    /// Creates a coordinator with production timeouts (`20 s` HTTP, `10 s` TX, `2 s` WS close).
    #[must_use]
    pub fn production() -> Self {
        Self::with_timeouts(
            Duration::from_secs(20),
            Duration::from_secs(10),
            Duration::from_secs(2),
        )
    }

    /// Creates a coordinator with explicit drain timeouts (for deterministic tests).
    #[must_use]
    pub fn with_timeouts(
        http_drain_timeout: Duration,
        tx_drain_timeout: Duration,
        ws_drain_timeout: Duration,
    ) -> Self {
        Self {
            http_stop: CancellationToken::new(),
            http_drain_timeout,
            tx_drain_timeout,
            ws_drain_timeout,
            phases: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Returns the cancellation token passed to `axum::serve(...).with_graceful_shutdown(...)`.
    #[must_use]
    pub fn http_shutdown_token(&self) -> CancellationToken {
        self.http_stop.clone()
    }

    /// Returns the exact ordered sequence of shutdown phases executed so far.
    pub async fn recorded_phases(&self) -> Vec<ShutdownPhase> {
        self.phases.lock().await.clone()
    }

    /// Executes the strict 5-phase graceful shutdown sequence (`P1.5 §3.5`).
    pub async fn execute_ordered_shutdown<F, Fut>(
        &self,
        state: &ApiState,
        http_server_done: Fut,
        close_pools: F,
    ) -> Vec<ShutdownPhase>
    where
        Fut: std::future::Future<Output = ()>,
        F: FnOnce(),
    {
        // Phase 1: Flip /readyz -> 503 immediately.
        state.set_ready(false);
        self.record(ShutdownPhase::ReadyzSet503).await;

        // Phase 2: Stop accepting new HTTP connections and await HTTP drain (<= 20 s).
        self.http_stop.cancel();
        let _ = tokio::time::timeout(self.http_drain_timeout, http_server_done).await;
        self.record(ShutdownPhase::HttpAcceptStoppedAndDrained)
            .await;

        // Phase 3: Drain active in-flight transactions (<= 10 s).
        let tx_deadline = Instant::now() + self.tx_drain_timeout;
        while state.active_tx_count.load(Ordering::Acquire) > 0 && Instant::now() < tx_deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.record(ShutdownPhase::ActiveTxDrained).await;

        // Phase 4: Close all WebSocket connections with `1001 Going Away`.
        state.ws_hub.trigger_shutdown();
        let ws_deadline = Instant::now() + self.ws_drain_timeout;
        while state.ws_hub.active_connection_count() > 0 && Instant::now() < ws_deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.record(ShutdownPhase::WsClosedGoingAway).await;

        // Phase 5: Close DB and runtime pools cleanly.
        close_pools();
        self.record(ShutdownPhase::PoolsClosed).await;

        self.recorded_phases().await
    }

    async fn record(&self, phase: ShutdownPhase) {
        self.phases.lock().await.push(phase);
    }
}

/// Waits for OS termination signal (`SIGINT`/`SIGTERM` on POSIX, `ctrl_c` / SCM stop on Windows).
pub async fn wait_for_os_shutdown_signal() {
    #[cfg(unix)]
    {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        let terminate = async {
            if let Ok(mut sigterm) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                let _ = sigterm.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
