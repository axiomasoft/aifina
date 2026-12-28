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
pub use erp_sdk_api::{ServerReadiness, ShutdownPhase};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Independent budgets for each drain phase. A zero budget skips waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShutdownConfig {
    /// Time to finish accepted HTTP requests.
    pub http: Duration,
    /// Time for in-flight transactions to finish.
    pub transactions: Duration,
    /// Time to close existing WebSocket connections.
    pub websockets: Duration,
    poll: Duration,
}

impl Default for ShutdownConfig {
    fn default() -> Self {
        Self {
            http: Duration::from_secs(20),
            transactions: Duration::from_secs(10),
            websockets: Duration::from_secs(2),
            poll: Duration::from_millis(5),
        }
    }
}

impl ShutdownConfig {
    /// Choose a positive polling interval for both counter-based drains.
    pub fn with_poll_interval(mut self, interval: Duration) -> Result<Self, &'static str> {
        if interval.is_zero() {
            return Err("shutdown poll interval must be positive");
        }
        self.poll = interval;
        Ok(self)
    }

    async fn drain(self, budget: Duration, active: impl Fn() -> bool) {
        let start = Instant::now();
        while active() {
            let remaining = budget.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break;
            }
            tokio::time::sleep(self.poll.min(remaining)).await;
        }
    }
}

/// Cross-platform shutdown coordinator enforcing the strict 5-phase drain sequence.
#[derive(Clone)]
pub struct GracefulShutdown {
    http_stop: CancellationToken,
    config: ShutdownConfig,
    phases: Arc<Mutex<Vec<ShutdownPhase>>>,
}

impl GracefulShutdown {
    /// Creates a coordinator with production timeouts (`20 s` HTTP, `10 s` TX, `2 s` WS close).
    #[must_use]
    pub fn production() -> Self {
        Self::with_config(ShutdownConfig::default())
    }

    /// Creates a coordinator with explicit drain timeouts (for deterministic tests).
    #[must_use]
    pub fn with_timeouts(
        http_drain_timeout: Duration,
        tx_drain_timeout: Duration,
        ws_drain_timeout: Duration,
    ) -> Self {
        Self::with_config(ShutdownConfig {
            http: http_drain_timeout,
            transactions: tx_drain_timeout,
            websockets: ws_drain_timeout,
            ..ShutdownConfig::default()
        })
    }

    /// Build a coordinator from validated per-host settings.
    #[must_use]
    pub fn with_config(config: ShutdownConfig) -> Self {
        Self {
            http_stop: CancellationToken::new(),
            config,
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
        let _ = tokio::time::timeout(self.config.http, http_server_done).await;
        self.record(ShutdownPhase::HttpAcceptStoppedAndDrained)
            .await;

        // Phase 3: Drain active in-flight transactions (<= 10 s).
        self.config
            .drain(self.config.transactions, || {
                state.active_tx_count.load(Ordering::Acquire) > 0
            })
            .await;
        self.record(ShutdownPhase::ActiveTxDrained).await;

        // Phase 4: Close all WebSocket connections with `1001 Going Away`.
        state.ws_hub.trigger_shutdown();
        self.config
            .drain(self.config.websockets, || {
                state.ws_hub.active_connection_count() > 0
            })
            .await;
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

#[tokio::test]
async fn drain_defaults_and_zero_budget() {
    let cfg = ShutdownConfig::default();
    assert_eq!(
        (
            cfg.http.as_secs(),
            cfg.transactions.as_secs(),
            cfg.websockets.as_secs(),
            cfg.poll.as_millis()
        ),
        (20, 10, 2, 5)
    );
    assert!(cfg.with_poll_interval(Duration::ZERO).is_err());
    let custom = cfg.with_poll_interval(Duration::from_millis(1)).unwrap();
    assert_eq!(custom.poll, Duration::from_millis(1));
    custom.drain(Duration::ZERO, || true).await;
    custom.drain(Duration::MAX, || false).await;
}
