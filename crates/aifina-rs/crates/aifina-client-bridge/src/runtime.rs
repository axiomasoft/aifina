//! Managed bounded Tokio runtime (`2..=4` workers) and FRB v2 panic-containment handler
//! (`CatchUnwindWithBacktrace`, `panic = "unwind"`).

use std::future::Future;
use std::sync::atomic::AtomicBool;
use std::sync::{LazyLock, Mutex, OnceLock, RwLock};

use flutter_rust_bridge::handler::{
    ErrorListener, HandlerError as FrbHandlerError, SimpleExecutor, SimpleHandler,
};
use flutter_rust_bridge::{BaseAsyncRuntime, JoinHandle, SimpleThreadPool};
use tokio::runtime::{Builder as RuntimeBuilder, Handle as TokioHandle, Runtime as TokioRuntime};
use tokio_util::sync::CancellationToken;

pub(crate) struct ManagedRuntime {
    pub(crate) runtime: Mutex<Option<TokioRuntime>>,
    pub(crate) handle: RwLock<Option<TokioHandle>>,
    pub(crate) cancel_token: RwLock<CancellationToken>,
    pub(crate) shutting_down: AtomicBool,
}

pub(crate) fn managed_runtime() -> &'static ManagedRuntime {
    static INSTANCE: OnceLock<ManagedRuntime> = OnceLock::new();
    INSTANCE.get_or_init(|| {
        let rt = build_tokio_runtime();
        let handle = rt.as_ref().map(|r| r.handle().clone());
        ManagedRuntime {
            runtime: Mutex::new(rt),
            handle: RwLock::new(handle),
            cancel_token: RwLock::new(CancellationToken::new()),
            shutting_down: AtomicBool::new(false),
        }
    })
}

fn build_tokio_runtime() -> Option<TokioRuntime> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 4))
        .unwrap_or(2);
    RuntimeBuilder::new_multi_thread()
        .worker_threads(workers)
        .thread_name("aifina-tokio-worker")
        .enable_all()
        .build()
        .ok()
}

/// Custom FRB async runtime using a bounded `2..=4` worker Tokio pool with clean shutdown drain.
#[derive(Clone, Copy, Default)]
pub struct AifinaTokioRuntime;

impl BaseAsyncRuntime for AifinaTokioRuntime {
    fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let rt_state = managed_runtime();
        let guard = rt_state.handle.read().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.as_ref() {
            return handle.spawn(future);
        }
        drop(guard);
        let mut rt_lock = rt_state.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let rt = rt_lock.get_or_insert_with(|| {
            build_tokio_runtime().unwrap_or_else(|| {
                RuntimeBuilder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .unwrap_or_else(|_| std::process::abort())
            })
        });
        let handle = rt.handle().clone();
        *rt_state.handle.write().unwrap_or_else(|e| e.into_inner()) = Some(handle.clone());
        handle.spawn(future)
    }
}

/// Panic containment listener recording caught panics at the C-ABI boundary (`CatchUnwindWithBacktrace`).
#[derive(Clone, Copy, Default)]
pub struct AifinaPanicContainmentListener;

impl ErrorListener for AifinaPanicContainmentListener {
    fn on_error(&self, error: FrbHandlerError) {
        if let FrbHandlerError::Panic(_) = &error {
            tracing::error!(
                target: "aifina::ffi_panic",
                panic_msg = %error.message(),
                "Contained Rust panic at FRB boundary (CatchUnwindWithBacktrace)"
            );
        }
    }
}

/// Concrete `flutter_rust_bridge` handler type wired with panic containment and bounded Tokio pool.
pub type AifinaFrbHandler = SimpleHandler<
    SimpleExecutor<AifinaPanicContainmentListener, SimpleThreadPool, AifinaTokioRuntime>,
    AifinaPanicContainmentListener,
>;

/// Global isolate-agnostic FRB handler builder (safe across Flutter Hot Restart and `compute()` isolates).
#[must_use]
pub fn build_frb_handler() -> AifinaFrbHandler {
    SimpleHandler::new(
        SimpleExecutor::new(
            AifinaPanicContainmentListener,
            SimpleThreadPool::default(),
            AifinaTokioRuntime,
        ),
        AifinaPanicContainmentListener,
    )
}

/// Global isolate-agnostic FRB handler (safe across Flutter Hot Restart and `compute()` isolates).
pub static FLUTTER_RUST_BRIDGE_HANDLER: LazyLock<AifinaFrbHandler> =
    LazyLock::new(build_frb_handler);
