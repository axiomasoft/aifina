//! Native Flutter bridge for the offline core. Typed RPCs use SSE and binary transfers use
//! CST+DCO. The desktop and mobile hosts share a managed runtime and WAL checkpoint lifecycle.

mod conversions;
mod finbridge;
pub use finbridge::import_finbridge_archive;
pub mod grid;
pub use grid::{apply_form_edit, fetch_grid_window};
mod standalone;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock};

use flutter_rust_bridge::frb;
use tokio_util::sync::CancellationToken;

use crate::frb_generated::{RustOpaque, StreamSink};
use crate::runtime::{AifinaFrbHandler, build_frb_handler};

/// Global isolate-agnostic FRB handler wired with bounded Tokio pool (`2..=4` workers) and
/// `AifinaPanicContainmentListener` (`CatchUnwindWithBacktrace`, `panic = "unwind"`).
pub static FLUTTER_RUST_BRIDGE_HANDLER: LazyLock<AifinaFrbHandler> =
    LazyLock::new(build_frb_handler);

/// Initializes FRB backtrace capture without hijacking the global `log` logger slot.
#[frb(init)]
pub fn init_bridge() {
    flutter_rust_bridge::PanicBacktrace::setup();
}

/// Canonical wire monetary DTO: `minor` is strictly a canonical decimal ASCII `i64` string.
///
/// FRB codegen only generates Dart for types declared in this crate, so this mirrors
/// `aifina_ports::wire::MoneyDto` field for field; conversions and validation go through it.
#[frb(serialize)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MoneyDto {
    /// Signed ISO 4217 minor units as canonical decimal string (no floats, no leading zeros).
    pub minor: String,
    /// 3-letter uppercase ASCII ISO 4217 currency code (`"RUB"`, `"AED"`, `"USD"`).
    pub currency: String,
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

/// Discriminant for push intent events streamed via `StreamSink<IntentEvent>` (pure Dart 3, 0 `freezed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub enum IntentEventKind {
    /// Accounting ledger accounts invalidated after posting.
    LedgerInvalidated,
    /// Offline outbox synchronization state update.
    SyncStateChanged,
    /// Hardware PKCS#11 / NFC token presence notification.
    HardwareTokenStatus,
    /// Local security vault locked notification.
    SecurityVaultLocked,
    /// SQLite WAL checkpoint health alert.
    WalHealthAlert,
}

/// Push intent event streamed to the thin Flutter UI via `StreamSink<IntentEvent>` (0 `freezed`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct IntentEvent {
    /// Event discriminant.
    pub kind: IntentEventKind,
    /// Owning organization ULID (`LedgerInvalidated`).
    pub org_id: Option<String>,
    /// Affected account codes (`LedgerInvalidated`).
    pub affected_accounts: Vec<String>,
    /// Monotonic watermark sequence (`LedgerInvalidated`).
    pub watermark_seq: Option<u64>,
    /// Number of pending outbox commands (`SyncStateChanged`).
    pub pending_outbox_count: Option<u32>,
    /// Connectivity status (`SyncStateChanged`).
    pub is_online: Option<bool>,
    /// Last successful sync UTC ms (`SyncStateChanged`).
    pub last_synced_utc_ms: Option<i64>,
    /// Token slot identifier (`HardwareTokenStatus`).
    pub slot_id: Option<u32>,
    /// Human-readable token label (`HardwareTokenStatus`).
    pub token_label: Option<String>,
    /// Transport (`"usb"` | `"nfc"`, `HardwareTokenStatus`).
    pub transport: Option<String>,
    /// Whether token is currently connected (`HardwareTokenStatus`).
    pub connected: Option<bool>,
    /// Diagnostic lock reason (`SecurityVaultLocked`).
    pub reason: Option<String>,
    /// Current WAL frame count (`WalHealthAlert`).
    pub wal_frames: Option<u32>,
    /// Whether checkpoint succeeded (`WalHealthAlert`).
    pub checkpoint_ok: Option<bool>,
}

/// Opaque handle owning the offline Rust core engine (`sqlite3mc` + CAS + CQRS).
pub struct AifinaLocalCore {
    pub(crate) engine: Arc<crate::core::LocalCoreEngine>,
    pub(crate) shutting_down: AtomicBool,
    pub(crate) cancel_token: CancellationToken,
    pub(crate) form_registry: Arc<std::sync::Mutex<crate::grid_session::BridgeFormRegistry>>,
}

/// Opaque handle for an active virtualized `AxDataGrid` keyset cursor session.
pub struct GridSession {
    pub(crate) engine: Arc<crate::core::LocalCoreEngine>,
    pub(crate) state: aifina_studio::adapters::WindowSession,
}

/// Opaque handle for a transient direct-entry form.
pub struct FormSession {
    pub(crate) state: aifina_studio::adapters::DraftState,
    pub(crate) binding: crate::grid_session::FormInstanceBinding,
}

/// Selector for which of the 3 independent keystore slots unlocks the standalone database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub enum KeystoreUnlockKind {
    /// Unlock via `SLOT_1_OS_VAULT` (DPAPI / Keychain / Linux `oo7` / Android Keystore).
    OsVault,
    /// Unlock via `SLOT_2_MASTER_PASSWORD` (Argon2id >= 64MiB/t=3/p=4), optionally rebinding Slot 1.
    MasterPassword,
    /// Unlock via `SLOT_3_RECOVERY_MNEMONIC` (24-word BIP-39), optionally rotating Slot 2 / rebinding Slot 1.
    RecoveryMnemonic,
}

/// Explicit unlock credential selecting one of the 3 independent keystore slots (0 `freezed`).
// Generated IntoDart and SseEncode move the owned strings out of this DTO, which precludes
// implementing Drop here. Debug redacts them, and the unlock path uses Zeroizing when consuming them.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[frb(non_opaque)]
pub struct KeystoreUnlockCredential {
    /// Selected keystore slot.
    pub kind: KeystoreUnlockKind,
    /// User-supplied master password (`kind == MasterPassword`).
    pub password: Option<String>,
    /// 24-word English BIP-39 recovery phrase (`kind == RecoveryMnemonic`).
    pub mnemonic_24_words: Option<String>,
    /// Optional new user master password (`>= 12` bytes) to re-wrap `SLOT_2_MASTER_PASSWORD`.
    pub new_master_password: Option<String>,
    /// Rebind `SLOT_1_OS_VAULT` on successful unlock/recovery.
    pub rebind_os_vault: bool,
}

/// Result returned when bootstrapping a brand-new standalone encrypted database & 3-slot keystore.
pub struct InitializedLocalCore {
    /// Opened opaque local core handle.
    pub core: RustOpaque<AifinaLocalCore>,
    /// One-time 24-word BIP-39 recovery mnemonic (caller MUST present to user for backup).
    pub recovery_mnemonic_24_words: String,
    /// Canonical database identifier bound to all 3 keystore slot AAD tags.
    pub canonical_db_id: String,
    /// Path to external Ed25519 `seal.jcs` created strictly outside `app_data_dir`.
    pub seal_path: String,
    /// Initial authority write mode (`"ACTIVE_WRITER"`).
    pub write_mode: String,
}
/// Initializes encrypted storage with a master password (at least 12 bytes) and an external
/// Ed25519 seal, and returns the 24-word recovery mnemonic.
#[frb(serialize)]
pub async fn initialize_local_core(
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
    master_password: String,
    authority_seal_dir: String,
) -> Result<InitializedLocalCore, ProblemDetailsDto> {
    aifina_core::ensure_product_catalog_registered();
    standalone::initialize_local_core(
        app_data_dir,
        org_id,
        os_vault_mode,
        master_password,
        authority_seal_dir,
    )
    .await
}

/// Opens an EXISTING standalone encrypted Rust core (`StorageSafetyGate` -> explicit 3-slot
/// credential -> read-only `seal.jcs` verification -> `sqlite3_key_v2`).
#[frb(serialize)]
pub async fn open_local_core(
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
    credential: KeystoreUnlockCredential,
    authority_seal_dir: String,
) -> Result<RustOpaque<AifinaLocalCore>, ProblemDetailsDto> {
    aifina_core::ensure_product_catalog_registered();
    standalone::open_local_core(
        app_data_dir,
        org_id,
        os_vault_mode,
        credential,
        authority_seal_dir,
    )
    .await
}

/// Returns the current `LocalAuthorityAnchor` write mode (`"ACTIVE_WRITER"`,
/// `"CLONED_INSTANCE_READ_ONLY"`, or `"FENCED_RECONCILIATION_MODE"`).
#[frb(serialize)]
pub fn authority_write_mode(core: &RustOpaque<AifinaLocalCore>) -> String {
    standalone::authority_write_mode(core)
}

/// Dispatches an idempotent write command through the local Rust core (`#[frb(serialize)]` SSE).
#[frb(serialize)]
pub async fn dispatch_command(
    core: &RustOpaque<AifinaLocalCore>,
    envelope: CommandEnvelopeDto,
) -> Result<CommandReceiptDto, ProblemDetailsDto> {
    // The command future spans every domain handler and overflowed 2 MiB test threads in
    // debug builds. Boxing keeps it off the caller's stack, which also helps FRB workers.
    Box::pin(standalone::dispatch_command(core, envelope)).await
}

/// Execute a metadata view, or submit a JSON-RPC envelope to the in-process `/mcp/v1` endpoint.
pub async fn query_metadata(
    core: &RustOpaque<AifinaLocalCore>,
    view_key: String,
    filters_jcs: String,
) -> Result<String, ProblemDetailsDto> {
    // Boxed for the same reason as `dispatch_command`.
    Box::pin(core.engine.read_metadata(view_key, &filters_jcs)).await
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
    core: &RustOpaque<AifinaLocalCore>,
    view_key: String,
) -> Result<RustOpaque<GridSession>, ProblemDetailsDto> {
    crate::grid_session::open_grid(core, view_key)
}

/// Opens an explicit `RustOpaque<FormSession>` for Managed Forms 2.0 T0/T1 interaction.
#[frb(serialize)]
pub async fn open_form_session(
    core: &RustOpaque<AifinaLocalCore>,
    doc_type: String,
    doc_id: Option<String>,
) -> Result<RustOpaque<FormSession>, ProblemDetailsDto> {
    crate::grid_session::open_form(core.form_registry.clone(), doc_type, doc_id)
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
    core.engine
        .register_intent_sink(sink, core.cancel_token.clone())
        .await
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
    standalone::shutdown_graceful(core, timeout_ms).await
}

/// Intentional panic hook enabled ONLY under `--features test-hooks` to verify `CatchUnwindWithBacktrace`.
#[cfg(feature = "test-hooks")]
#[allow(clippy::panic)]
pub async fn debug_trigger_panic(message: String) -> Result<(), ProblemDetailsDto> {
    panic!("intentional_frb_panic: {message}");
}

#[cfg(test)]
pub(crate) mod tests;
