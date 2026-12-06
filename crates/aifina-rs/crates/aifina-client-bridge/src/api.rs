//! Native `flutter_rust_bridge = "=2.13.0"` API facade for Thin Flutter Native Desktop & Mobile.
//!
//! Enforces:
//! - Zero `chrono`, zero Flutter Web WASM, explicit `RustOpaque<T>` only,
//!   raw `Vec<u8>` CST+DCO binary transfers.
//! - Money strictly serialized as decimal string `MoneyDto { minor: String, currency: String }`.
//! - SSE (`#[frb(serialize)]`) for RPC/DTOs; CST+DCO zero-copy raw `Vec<u8>` for PDF/A & scans.
//! - Managed Tokio runtime (`2..=4` workers) + `AifinaPanicContainmentListener` (`panic = "unwind"`).
//! - Deterministic `suspend_storage` (`0xdead10cc`) and `shutdown_graceful` (WAL TRUNCATE).

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};
use std::time::Duration;

use aifina_core::{CurrencyCode, Money};
use flutter_rust_bridge::handler::{
    ErrorListener, HandlerError as FrbHandlerError, SimpleExecutor, SimpleHandler,
};
use flutter_rust_bridge::{BaseAsyncRuntime, JoinHandle, SimpleThreadPool, frb};
use tokio::runtime::{Builder as RuntimeBuilder, Handle as TokioHandle, Runtime as TokioRuntime};
use tokio_util::sync::CancellationToken;

use crate::frb_generated::{RustOpaque, StreamSink};

// ============================================================================
// 1. Managed Tokio Runtime (2..=4 workers) + Panic Containment
// ============================================================================

struct ManagedRuntime {
    runtime: Mutex<Option<TokioRuntime>>,
    handle: RwLock<Option<TokioHandle>>,
    cancel_token: RwLock<CancellationToken>,
    shutting_down: AtomicBool,
}

fn managed_runtime() -> &'static ManagedRuntime {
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

/// Global isolate-agnostic FRB handler (safe across Flutter Hot Restart and `compute()` isolates).
pub static FLUTTER_RUST_BRIDGE_HANDLER: LazyLock<AifinaFrbHandler> = LazyLock::new(|| {
    SimpleHandler::new(
        SimpleExecutor::new(
            AifinaPanicContainmentListener,
            SimpleThreadPool::default(),
            AifinaTokioRuntime,
        ),
        AifinaPanicContainmentListener,
    )
});

/// Initializes FRB backtrace capture without hijacking the global `log` logger slot.
#[frb(init)]
pub fn init_bridge() {
    flutter_rust_bridge::PanicBacktrace::setup();
}

// ============================================================================
// 2. Canonical Wire DTOs (Parity with OpenAPI 3.1 `crates/aifina-api`, 0 float)
// ============================================================================

/// Canonical wire monetary DTO: `minor` is strictly a canonical decimal ASCII `i64` string.
#[frb(serialize)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MoneyDto {
    /// Signed ISO 4217 minor units as canonical decimal string (no floats, no leading zeros).
    pub minor: String,
    /// 3-letter uppercase ASCII ISO 4217 currency code (`"RUB"`, `"AED"`, `"USD"`).
    pub currency: String,
}

impl TryFrom<MoneyDto> for Money {
    type Error = String;

    fn try_from(dto: MoneyDto) -> Result<Self, Self::Error> {
        if dto.minor.is_empty()
            || dto.minor.contains('.')
            || dto.minor.contains('e')
            || dto.minor.contains('E')
            || (dto.minor.starts_with('0') && dto.minor.len() > 1)
            || dto.minor.starts_with("-0")
        {
            return Err("aifina.core.non_canonical_money_string".to_owned());
        }
        let minor = dto
            .minor
            .parse::<i64>()
            .map_err(|_| "aifina.core.money_i64_overflow".to_owned())?;
        let currency = CurrencyCode::parse(&dto.currency)
            .map_err(|_| "aifina.core.invalid_iso4217_currency".to_owned())?;
        Self::new(minor, currency).map_err(|_| "aifina.core.money_out_of_gl_range".to_owned())
    }
}

impl From<Money> for MoneyDto {
    fn from(m: Money) -> Self {
        Self {
            minor: m.minor.to_string(),
            currency: m.currency.as_str().to_owned(),
        }
    }
}

/// Field-level validation violation matching RFC 6901 JSON Pointer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct FieldViolationDto {
    /// RFC 6901 JSON Pointer (e.g. `"/lines/2/amount"`).
    pub field_pointer: String,
    /// Stable machine code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

/// RFC 9457 Problem Details envelope with actionable `hint` for UI and AI IDE agents.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[error("[{status}] {code}: {detail}")]
#[frb(non_opaque)]
pub struct ProblemDetailsDto {
    /// RFC 9457 `type` URI (`urn:aifina:problem:<domain>:<reason>`).
    pub r#type: String,
    /// Machine code (`aifina.<domain>.<reason>`).
    pub code: String,
    /// HTTP status code (`400..=599`).
    pub status: u16,
    /// Short summary title.
    pub title: String,
    /// Detailed explanation.
    pub detail: String,
    /// Actionable remediation hint.
    pub hint: Option<String>,
    /// Command or request instance identifier.
    pub instance: String,
    /// Correlation/trace identifier.
    pub trace_id: String,
    /// Field-level violations.
    pub field_errors: Vec<FieldViolationDto>,
}

impl ProblemDetailsDto {
    /// Helper constructor for local bridge RFC 9457 errors.
    #[must_use]
    pub fn from_parts(
        status: u16,
        problem_type: &str,
        code: &str,
        title: &str,
        detail: String,
        hint: Option<String>,
    ) -> Self {
        Self {
            r#type: problem_type.to_owned(),
            code: code.to_owned(),
            status,
            title: title.to_owned(),
            detail,
            hint,
            instance: "local".to_owned(),
            trace_id: "local".to_owned(),
            field_errors: Vec::new(),
        }
    }
}

/// Hardware-backed cryptographic actor proof (`0` boolean `local_auth` shortcuts).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct HumanActorProofDto {
    /// Single-use challenge ULID.
    pub challenge_id: String,
    /// Signing key identifier.
    pub key_id: String,
    /// Cryptographic algorithm (`"ES256_HARDWARE"` | `"GOST_R3410_2012_256"`).
    pub algorithm: String,
    /// Canonical JCS digest hex.
    pub digest_hex: String,
    /// Base64 signature payload.
    pub signature_b64: String,
    /// Hardware attestation level (`"secure_enclave"` | `"strongbox"` | `"tee"` | `"pkcs11"`).
    pub attestation_level: String,
}

/// Write command envelope dispatched over FRB v2 SSE.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct CommandEnvelopeDto {
    /// Prefixed ULID (`cmd_01J...`).
    pub cmd_id: String,
    /// Client idempotency key (`16..=128` printable ASCII).
    pub idempotency_key: String,
    /// Organization ULID (`org_01J...`).
    pub org_id: String,
    /// Canonical command identifier.
    pub command_type: String,
    /// Canonical RFC 8785 JCS payload string (money strictly stringified).
    pub payload_jcs: String,
    /// Optional optimistic locking version.
    pub expected_version: Option<u64>,
    /// Optional hardware actor proof for legally binding commands.
    pub actor_proof: Option<HumanActorProofDto>,
}

/// Deterministic command receipt returned over FRB v2 SSE.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct CommandReceiptDto {
    /// Persisted receipt ULID (`cmd_01J...`).
    pub cmd_receipt_id: String,
    /// Aggregate ULID (`doc_01J...`).
    pub aggregate_id: String,
    /// Monotonic aggregate version.
    pub new_version: u64,
    /// `true` if replayed from idempotency log.
    pub idempotency_replayed: bool,
    /// Commit timestamp in Unix epoch milliseconds.
    pub committed_at_utc_ms: i64,
}

/// Metadata accompanying zero-copy CST+DCO binary PDF/A payloads.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct BinaryDocumentMeta {
    /// MIME type (`"application/pdf"`).
    pub mime_type: String,
    /// PDF/A standard (`"PDF/A-2u+UA-1"` | `"PDF/A-3u"`).
    pub pdf_standard: String,
    /// Lowercase hex SHA-256 of the binary bytes.
    pub sha256_hex: String,
    /// Total rendered page count.
    pub page_count: u32,
}

/// Graceful shutdown mode for Desktop vs Mobile lifecycle hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub enum ShutdownMode {
    /// Mobile backgrounding (`0xdead10cc` guard: WAL TRUNCATE + close all SQLite FDs).
    MobileBackgroundCheckpoint,
    /// Desktop window close / TUF slot swap (cancel + WAL TRUNCATE + optimize + Tokio drain).
    FullTerminate,
}

/// Deterministic WAL drain report returned by `suspend_storage` and `shutdown_graceful`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct ShutdownReport {
    /// `busy` frame count from `PRAGMA wal_checkpoint(TRUNCATE);` (`0` = clean).
    pub wal_busy: i32,
    /// Total WAL frames logged.
    pub wal_log_frames: i32,
    /// Total WAL frames checkpointed.
    pub wal_checkpointed_frames: i32,
    /// Open SQLite connections remaining (`0` = clean).
    pub open_sqlite_connections: u32,
    /// `true` iff `wal_busy == 0 && wal_log_frames == wal_checkpointed_frames && open_sqlite_connections == 0`.
    pub drained_cleanly: bool,
}

/// Push intent events streamed to the thin Flutter UI via `StreamSink<IntentEvent>`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub enum IntentEvent {
    /// Accounting ledger accounts invalidated after posting.
    LedgerInvalidated {
        /// Owning organization ULID.
        org_id: String,
        /// Affected account codes.
        affected_accounts: Vec<String>,
        /// Monotonic watermark sequence.
        watermark_seq: u64,
    },
    /// Offline outbox synchronization state update.
    SyncStateChanged {
        /// Number of pending outbox commands.
        pending_outbox_count: u32,
        /// Connectivity status.
        is_online: bool,
        /// Last successful sync UTC ms.
        last_synced_utc_ms: Option<i64>,
    },
    /// Hardware PKCS#11 / NFC token presence notification.
    HardwareTokenStatus {
        /// Token slot identifier.
        slot_id: u32,
        /// Human-readable token label.
        token_label: String,
        /// Transport (`"usb"` | `"nfc"`).
        transport: String,
        /// Whether token is currently connected.
        connected: bool,
    },
    /// Local security vault locked notification.
    SecurityVaultLocked {
        /// Diagnostic lock reason.
        reason: String,
    },
    /// SQLite WAL checkpoint health alert.
    WalHealthAlert {
        /// Current WAL frame count.
        wal_frames: u32,
        /// Whether checkpoint succeeded.
        checkpoint_ok: bool,
    },
}

// ============================================================================
// 3. Explicit `RustOpaque<T>` Sessions (`T: Send + Sync`, 0 `RustAutoOpaque`)
// ============================================================================

/// Opaque handle owning the offline Rust core engine (`sqlite3mc` + CAS + CQRS).
pub struct AifinaLocalCore {
    pub(crate) engine: Arc<crate::core::LocalCoreEngine>,
}

/// Opaque handle for an active virtualized `AxDataGrid` keyset cursor session.
pub struct GridSession {
    /// Target logical view key.
    pub view_key: String,
}

/// Opaque handle for an active Managed Forms 2.0 `FormSession`.
pub struct FormSession {
    /// Target document type.
    pub doc_type: String,
    /// Optional existing document identifier.
    pub doc_id: Option<String>,
}

// ============================================================================
// 4. Bridge Functions (SSE for DTOs, CST+DCO zero-copy `Vec<u8>` for binaries)
// ============================================================================

/// Opens the standalone encrypted Rust core (`StorageSafetyGate` -> 3-slot keystore -> `sqlite3_key_v2`).
#[frb(serialize)]
pub async fn open_local_core(
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
) -> Result<RustOpaque<AifinaLocalCore>, ProblemDetailsDto> {
    let rt = managed_runtime();
    rt.shutting_down.store(false, Ordering::SeqCst);
    {
        let mut tok = rt.cancel_token.write().unwrap_or_else(|e| e.into_inner());
        if tok.is_cancelled() {
            *tok = CancellationToken::new();
        }
    }
    let engine = crate::core::LocalCoreEngine::open(&app_data_dir, &org_id, &os_vault_mode).await?;
    Ok(RustOpaque::new(AifinaLocalCore {
        engine: Arc::new(engine),
    }))
}

/// Dispatches an idempotent write command through the local Rust core (`#[frb(serialize)]` SSE).
#[frb(serialize)]
pub async fn dispatch_command(
    core: &RustOpaque<AifinaLocalCore>,
    envelope: CommandEnvelopeDto,
) -> Result<CommandReceiptDto, ProblemDetailsDto> {
    if managed_runtime().shutting_down.load(Ordering::Acquire) {
        return Err(ProblemDetailsDto {
            r#type: "urn:aifina:problem:runtime:shutting_down".into(),
            code: "aifina.runtime.shutting_down".into(),
            status: 503,
            title: "Core Shutting Down".into(),
            detail: "Local Rust core is flushing WAL and shutting down.".into(),
            hint: Some("Retry the command with the same Idempotency-Key after restart.".into()),
            instance: envelope.cmd_id,
            trace_id: "local".into(),
            field_errors: Vec::new(),
        });
    }
    core.engine.dispatch_command(envelope).await
}

/// Fetches a canonical Managed Forms 2.0 `UiSchemaV2` JSON document (`#[frb(serialize)]` SSE).
#[frb(serialize)]
pub async fn fetch_ui_schema_v2(
    core: &RustOpaque<AifinaLocalCore>,
    schema_id: String,
) -> Result<String, ProblemDetailsDto> {
    core.engine.fetch_ui_schema_v2(&schema_id).await
}

/// Opens an explicit `RustOpaque<GridSession>` for `AxDataGrid` virtualized scrolling.
#[frb(serialize)]
pub async fn open_grid_session(
    _core: &RustOpaque<AifinaLocalCore>,
    view_key: String,
) -> Result<RustOpaque<GridSession>, ProblemDetailsDto> {
    Ok(RustOpaque::new(GridSession { view_key }))
}

/// Opens an explicit `RustOpaque<FormSession>` for Managed Forms 2.0 T0/T1 interaction.
#[frb(serialize)]
pub async fn open_form_session(
    _core: &RustOpaque<AifinaLocalCore>,
    doc_type: String,
    doc_id: Option<String>,
) -> Result<RustOpaque<FormSession>, ProblemDetailsDto> {
    Ok(RustOpaque::new(FormSession { doc_type, doc_id }))
}

/// Renders a PDF/A binary artifact using default CST+DCO zero-copy `Vec<u8>` (NO `#[frb(serialize)]`).
pub async fn render_document_pdf_a(
    core: &RustOpaque<AifinaLocalCore>,
    template_id: String,
    document_id: String,
    standard: String,
) -> Result<(BinaryDocumentMeta, Vec<u8>), ProblemDetailsDto> {
    core.engine
        .render_pdf_a(&template_id, &document_id, &standard)
        .await
}

/// Stores encrypted attachment bytes into Local CAS (`vault://sha256/...`) using CST+DCO `Vec<u8>`.
pub async fn store_attachment_bytes(
    core: &RustOpaque<AifinaLocalCore>,
    bytes: Vec<u8>,
    content_type: String,
    idempotency_key: String,
) -> Result<String, ProblemDetailsDto> {
    core.engine
        .put_attachment_bytes(&bytes, &content_type, &idempotency_key)
        .await
}

/// Loads encrypted attachment bytes from Local CAS using CST+DCO zero-copy `Vec<u8>` (NO `#[frb(serialize)]`).
pub async fn load_attachment_bytes(
    core: &RustOpaque<AifinaLocalCore>,
    attachment_id: String,
    max_width_px: Option<u32>,
) -> Result<Vec<u8>, ProblemDetailsDto> {
    core.engine
        .load_attachment_bytes(&attachment_id, max_width_px)
        .await
}

/// Registers a Dart `StreamSink<IntentEvent>` bound to the bridge root `CancellationToken`.
pub async fn subscribe_intents(
    core: &RustOpaque<AifinaLocalCore>,
    sink: StreamSink<IntentEvent>,
) -> Result<(), ProblemDetailsDto> {
    let cancel = managed_runtime()
        .cancel_token
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    core.engine.register_intent_sink(sink, cancel).await
}

/// Mobile backgrounding (`0xdead10cc` guard): checkpoints WAL (`TRUNCATE`) and closes all SQLite FDs.
#[frb(serialize)]
pub async fn suspend_storage(
    core: &RustOpaque<AifinaLocalCore>,
) -> Result<ShutdownReport, ProblemDetailsDto> {
    core.engine.suspend_storage().await
}

/// Mobile foreground resume: reopens encrypted SQLite after [`suspend_storage`].
#[frb(serialize)]
pub async fn resume_storage(core: &RustOpaque<AifinaLocalCore>) -> Result<(), ProblemDetailsDto> {
    core.engine.resume_storage().await
}

/// Desktop window close / TUF slot swap: rejects new writes (`503`), cancels intents, flushes WAL
/// (`TRUNCATE` with `busy == 0 && log == checkpointed`) + `PRAGMA optimize`, closes pool, and drains Tokio.
#[frb(serialize)]
pub async fn shutdown_graceful(
    core: &RustOpaque<AifinaLocalCore>,
    timeout_ms: u32,
) -> Result<ShutdownReport, ProblemDetailsDto> {
    let rt = managed_runtime();
    rt.shutting_down.store(true, Ordering::SeqCst);
    rt.cancel_token
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .cancel();

    let report = core
        .engine
        .shutdown_wal_and_close(Duration::from_millis(u64::from(timeout_ms)))
        .await?;

    if let Some(tokio_rt) = rt.runtime.lock().unwrap_or_else(|e| e.into_inner()).take() {
        *rt.handle.write().unwrap_or_else(|e| e.into_inner()) = None;
        std::thread::spawn(move || {
            tokio_rt.shutdown_timeout(Duration::from_millis(1500));
        });
    }
    Ok(report)
}

/// Intentional panic hook enabled ONLY under `--features test-hooks` to verify `CatchUnwindWithBacktrace`.
#[cfg(feature = "test-hooks")]
#[allow(clippy::panic)]
pub async fn debug_trigger_panic(message: String) -> Result<(), ProblemDetailsDto> {
    panic!("intentional_frb_panic: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static BRIDGE_TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    #[test]
    fn money_dto_rejects_floats_and_roundtrips_canonical_i64() -> Result<(), String> {
        let valid = MoneyDto {
            minor: "-999999999999999".to_owned(),
            currency: "RUB".to_owned(),
        };
        let money = Money::try_from(valid.clone())?;
        assert_eq!(money.minor, -999_999_999_999_999);
        assert_eq!(MoneyDto::from(money), valid);

        for bad in ["", "12.50", "1e5", "0125", "-0", "99999999999999999999"] {
            let err = Money::try_from(MoneyDto {
                minor: bad.to_owned(),
                currency: "RUB".to_owned(),
            });
            assert!(
                err.is_err(),
                "expected invalid money string '{bad}' to fail"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn local_core_bridge_lifecycle_dispatch_cas_suspend_and_shutdown() -> Result<(), String> {
        init_bridge();
        let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("aifina_p16_bridge_{}_{}", std::process::id(), n));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

        let core = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;

        // 1. UiSchemaV2 canonical fetch.
        let schema_jcs = fetch_ui_schema_v2(&core, "ledger.manual_memo".to_owned())
            .await
            .map_err(|e| e.to_string())?;
        assert!(schema_jcs.contains("\"schemaVersion\":\"aifina.ui/v2\""));

        // 2. Dispatch idempotent command & verify replay.
        let env = CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            idempotency_key: "idem_bridge_0000000000000001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "ledger.post_manual_memo".to_owned(),
            payload_jcs: r#"{"amount":{"currency":"RUB","minor":"1250050"}}"#.to_owned(),
            expected_version: Some(0),
            actor_proof: None,
        };
        let r1 = dispatch_command(&core, env.clone())
            .await
            .map_err(|e| e.to_string())?;
        assert!(!r1.idempotency_replayed);
        assert_eq!(r1.new_version, 1);

        let r2 = dispatch_command(&core, env)
            .await
            .map_err(|e| e.to_string())?;
        assert!(r2.idempotency_replayed);

        // 3. Reject float literal in command payload_jcs.
        let float_env = CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
            idempotency_key: "idem_bridge_0000000000000002".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "ledger.post_manual_memo".to_owned(),
            payload_jcs: r#"{"amount":125.50}"#.to_owned(),
            expected_version: Some(1),
            actor_proof: None,
        };
        assert!(dispatch_command(&core, float_env).await.is_err());

        // 4. Zero-copy Vec<u8> PDF/A & CAS attachment round-trip.
        let (meta, pdf_bytes) = render_document_pdf_a(
            &core,
            "upd_970".to_owned(),
            "doc_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "a-2u+ua-1".to_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(meta.mime_type, "application/pdf");
        assert!(pdf_bytes.starts_with(b"%PDF-1.7"));

        let vault_uri = core
            .engine
            .put_attachment_bytes(&pdf_bytes, "application/pdf", "idem_att_0000000000000001")
            .await
            .map_err(|e| e.to_string())?;
        let loaded = load_attachment_bytes(&core, vault_uri, None)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(loaded, pdf_bytes);

        // 5. Mobile suspend -> resume -> Desktop shutdown_graceful (0 FDs, subsequent writes -> 503).
        let sus = suspend_storage(&core).await.map_err(|e| e.to_string())?;
        assert!(sus.drained_cleanly);
        assert_eq!(sus.open_sqlite_connections, 0);

        resume_storage(&core).await.map_err(|e| e.to_string())?;

        let sd = shutdown_graceful(&core, 2500)
            .await
            .map_err(|e| e.to_string())?;
        assert!(sd.drained_cleanly);
        assert_eq!(sd.open_sqlite_connections, 0);

        let after_sd = dispatch_command(
            &core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W2".to_owned(),
                idempotency_key: "idem_bridge_0000000000000003".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"ok":true}"#.to_owned(),
                expected_version: None,
                actor_proof: None,
            },
        )
        .await;
        assert_eq!(after_sd.err().map(|e| e.status), Some(503));

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
