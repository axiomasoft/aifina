//! Native `flutter_rust_bridge = "=2.13.0"` API facade for Thin Flutter Native Desktop & Mobile.
//!
//! Enforces:
//! - Zero `chrono`, zero Flutter Web WASM, explicit `RustOpaque<T>` only,
//!   raw `Vec<u8>` CST+DCO binary transfers.
//! - Money strictly serialized as decimal string `MoneyDto { minor: String, currency: String }`.
//! - SSE (`#[frb(serialize)]`) for RPC/DTOs; CST+DCO zero-copy raw `Vec<u8>` for PDF/A & scans.
//! - Managed Tokio runtime (`2..=4` workers) + `AifinaPanicContainmentListener` (`panic = "unwind"`).
//! - Deterministic `suspend_storage` (`0xdead10cc`) and `shutdown_graceful` (WAL TRUNCATE).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use aifina_core::{CurrencyCode, Money};
use flutter_rust_bridge::frb;
use tokio_util::sync::CancellationToken;

use crate::frb_generated::{RustOpaque, StreamSink};
use crate::runtime::{AifinaFrbHandler, build_frb_handler, managed_runtime};

/// Global isolate-agnostic FRB handler wired with bounded Tokio pool (`2..=4` workers) and
/// `AifinaPanicContainmentListener` (`CatchUnwindWithBacktrace`, `panic = "unwind"`).
pub static FLUTTER_RUST_BRIDGE_HANDLER: LazyLock<AifinaFrbHandler> =
    LazyLock::new(build_frb_handler);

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
    #[frb(ignore)]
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

// ============================================================================
// 3. Explicit `RustOpaque<T>` Sessions (`T: Send + Sync`, 0 `RustAutoOpaque`)
// ============================================================================

/// Opaque handle owning the offline Rust core engine (`sqlite3mc` + CAS + CQRS).
pub struct AifinaLocalCore {
    pub(crate) engine: Arc<crate::core::LocalCoreEngine>,
    pub(crate) shutting_down: AtomicBool,
    pub(crate) cancel_token: CancellationToken,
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

impl KeystoreUnlockCredential {
    /// Constructs a `SLOT_1_OS_VAULT` unlock credential.
    #[frb(ignore)]
    #[must_use]
    pub const fn os_vault() -> Self {
        Self {
            kind: KeystoreUnlockKind::OsVault,
            password: None,
            mnemonic_24_words: None,
            new_master_password: None,
            rebind_os_vault: false,
        }
    }

    /// Constructs a `SLOT_2_MASTER_PASSWORD` unlock credential.
    #[frb(ignore)]
    #[must_use]
    pub const fn master_password(password: String, rebind_os_vault: bool) -> Self {
        Self {
            kind: KeystoreUnlockKind::MasterPassword,
            password: Some(password),
            mnemonic_24_words: None,
            new_master_password: None,
            rebind_os_vault,
        }
    }

    /// Constructs a `SLOT_3_RECOVERY_MNEMONIC` unlock credential.
    #[frb(ignore)]
    #[must_use]
    pub const fn recovery_mnemonic(
        mnemonic_24_words: String,
        new_master_password: Option<String>,
        rebind_os_vault: bool,
    ) -> Self {
        Self {
            kind: KeystoreUnlockKind::RecoveryMnemonic,
            password: None,
            mnemonic_24_words: Some(mnemonic_24_words),
            new_master_password,
            rebind_os_vault,
        }
    }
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

// ============================================================================
// 4. Bridge Functions (SSE for DTOs, CST+DCO zero-copy `Vec<u8>` for binaries)
// ============================================================================

/// Bootstraps a brand-new standalone encrypted Rust core with a user-supplied master password
/// (`>= 12` bytes), external Ed25519 `seal.jcs` strictly outside `app_data_dir`, and returns the
/// 24-word BIP-39 recovery mnemonic (ZERO hardcoded passwords!).
#[frb(serialize)]
pub async fn initialize_local_core(
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
    master_password: String,
    authority_seal_dir: String,
) -> Result<InitializedLocalCore, ProblemDetailsDto> {
    let rt = managed_runtime();
    rt.shutting_down.store(false, Ordering::SeqCst);
    {
        let mut tok = rt.cancel_token.write().unwrap_or_else(|e| e.into_inner());
        if tok.is_cancelled() {
            *tok = CancellationToken::new();
        }
    }
    let init = crate::core::LocalCoreEngine::initialize(
        &app_data_dir,
        &org_id,
        &os_vault_mode,
        zeroize::Zeroizing::new(master_password),
        &authority_seal_dir,
    )
    .await?;
    let write_mode = format!("{:?}", init.engine.write_mode());
    let mnemonic = (*init.recovery_mnemonic_24_words).clone();
    Ok(InitializedLocalCore {
        core: RustOpaque::new(AifinaLocalCore {
            engine: Arc::new(init.engine),
            shutting_down: AtomicBool::new(false),
            cancel_token: CancellationToken::new(),
        }),
        recovery_mnemonic_24_words: mnemonic,
        canonical_db_id: init.canonical_db_id,
        seal_path: init.seal_path.to_string_lossy().into_owned(),
        write_mode,
    })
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
    let rt = managed_runtime();
    rt.shutting_down.store(false, Ordering::SeqCst);
    {
        let mut tok = rt.cancel_token.write().unwrap_or_else(|e| e.into_inner());
        if tok.is_cancelled() {
            *tok = CancellationToken::new();
        }
    }
    let engine = crate::core::LocalCoreEngine::open(
        &app_data_dir,
        &org_id,
        &os_vault_mode,
        credential,
        &authority_seal_dir,
    )
    .await?;
    Ok(RustOpaque::new(AifinaLocalCore {
        engine: Arc::new(engine),
        shutting_down: AtomicBool::new(false),
        cancel_token: CancellationToken::new(),
    }))
}

/// Returns the current `LocalAuthorityAnchor` write mode (`"ACTIVE_WRITER"`,
/// `"CLONED_INSTANCE_READ_ONLY"`, or `"FENCED_RECONCILIATION_MODE"`).
#[frb(serialize)]
pub fn authority_write_mode(core: &RustOpaque<AifinaLocalCore>) -> String {
    match core.engine.write_mode() {
        aifina_store_sqlite::local_authority_anchor::InstanceWriteMode::ActiveWriter => {
            "ACTIVE_WRITER".to_owned()
        }
        aifina_store_sqlite::local_authority_anchor::InstanceWriteMode::ClonedInstanceReadOnly => {
            "CLONED_INSTANCE_READ_ONLY".to_owned()
        }
        aifina_store_sqlite::local_authority_anchor::InstanceWriteMode::FencedReconciliationMode => {
            "FENCED_RECONCILIATION_MODE".to_owned()
        }
    }
}

/// Dispatches an idempotent write command through the local Rust core (`#[frb(serialize)]` SSE).
#[frb(serialize)]
pub async fn dispatch_command(
    core: &RustOpaque<AifinaLocalCore>,
    envelope: CommandEnvelopeDto,
) -> Result<CommandReceiptDto, ProblemDetailsDto> {
    if core.shutting_down.load(Ordering::Acquire) {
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
    core.shutting_down.store(true, Ordering::SeqCst);
    core.cancel_token.cancel();

    let report = core
        .engine
        .shutdown_wal_and_close(Duration::from_millis(u64::from(timeout_ms)))
        .await?;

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

    fn write_test_axlic_keys(
        app_dir: &std::path::Path,
    ) -> Result<ed25519_dalek::SigningKey, String> {
        use base64::Engine as _;
        let seed: [u8; 32] = *b"axioma-lic-ed25519-2026-q4-test1";
        let sk = ed25519_dalek::SigningKey::from_bytes(&seed);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_bytes());
        let json_str = serde_json::json!({
            "keys": {
                "axioma-lic-ed25519-2026-q4": pub_b64
            }
        })
        .to_string();
        std::fs::write(app_dir.join("axlic-verifying-keys.json"), json_str)
            .map_err(|e| e.to_string())?;
        Ok(sk)
    }

    async fn activate_test_axlic(
        core: &RustOpaque<AifinaLocalCore>,
        sk: &ed25519_dalek::SigningKey,
        org_id: &str,
    ) -> Result<(), String> {
        use base64::Engine as _;
        use ed25519_dalek::Signer as _;
        let payload = serde_json::json!({
            "schema": "axioma.entitlement.envelope.v1",
            "envelopeId": "env_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
            "envelopeSeq": 1,
            "accountId": "acc_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
            "issuedAt": "2026-01-01T00:00:00Z",
            "planeAInstance": {
                "contour": "smb_team",
                "instanceId": null,
                "leaseMode": "perpetual",
                "expiresAt": null,
                "paidThroughPeriod": "2027-12",
                "graceDays": 14,
                "warnBeforeDays": 14,
                "monotonicClockAnchorEpochSec": 1_700_000_000i64,
                "hwBinding": null
            },
            "planeBRegcontent": {
                "channels": ["stable"],
                "updatesUntil": "2029-12-31T23:59:59Z",
                "lawWatchDeltasEnabled": true,
                "tksSubmissionProvider": "astral_oem_primary",
                "tksSubmissionOrgsQuota": 10,
                "stalePackReadWriteAllowed": true
            },
            "planeCTariffler": {
                "assignmentRevisionId": "trf_rev_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
                "tarifflerPolicyEpoch": 1,
                "fundingMode": "direct",
                "activeSlots": ["app:accounting", "addon:ai_autopilot"],
                "airgapLocalAiEd25519Pub": null,
                "quotas": {
                    "maxActiveOrgs": 10,
                    "maxConcurrentSeats": 10,
                    "maxStorageBytes": "10737418240",
                    "monthlyAiCreditsMinor": "500000"
                }
            }
        });
        let p_bytes = aifina_core::canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
        let sig_b64 =
            base64::engine::general_purpose::STANDARD.encode(sk.sign(&p_bytes).to_bytes());
        let env_json = serde_json::json!({
            "envelope": {
                "envelopeVersion": 1,
                "keyId": "axioma-lic-ed25519-2026-q4",
                "payload": payload,
                "signatureEd25519": sig_b64
            }
        });
        let env_jcs = aifina_core::canonicalize_jcs_string(&env_json).map_err(|e| e.to_string())?;
        let _ = dispatch_command(
            core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8AZ".to_owned(),
                idempotency_key: "idem_axlic_init_000000000000001".to_owned(),
                org_id: org_id.to_owned(),
                command_type: "lic.envelope.override".to_owned(),
                payload_jcs: env_jcs,
                expected_version: Some(0),
                actor_proof: Some(HumanActorProofDto {
                    challenge_id: "chg_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                    key_id: "hum_test_1".to_owned(),
                    algorithm: "Ed25519".to_owned(),
                    digest_hex: "0".repeat(64),
                    signature_b64: "c2lnX3Rlc3RfMQ==".to_owned(),
                    attestation_level: "HardwareBacked".to_owned(),
                }),
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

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
        let root =
            std::env::temp_dir().join(format!("aifina_p16_bridge_{}_{}", std::process::id(), n));
        let dir = root.join("app_data");
        let seal_dir = root.join("external_seal");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
        let lic_sk = write_test_axlic_keys(&dir)?;

        // Weak/empty password MUST be rejected (no compiled-in default password!).
        let weak_res = initialize_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            "short".to_owned(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await;
        assert_eq!(weak_res.err().map(|e| e.status), Some(400));

        // Open before initialize MUST fail with 404 (never silently initialize with hardcoded password).
        let uninit_open = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            KeystoreUnlockCredential::os_vault(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await;
        assert_eq!(uninit_open.err().map(|e| e.status), Some(404));

        // Initialize with unique user master password and verify 24-word BIP-39 mnemonic returned!
        let initialized = initialize_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            "UniqueUserMasterPass#2026!".to_owned(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(
            initialized
                .recovery_mnemonic_24_words
                .split_whitespace()
                .count(),
            24,
            "initialize_local_core MUST return the 24-word BIP-39 recovery mnemonic"
        );
        let core = initialized.core;
        assert_eq!(authority_write_mode(&core), "ACTIVE_WRITER");
        activate_test_axlic(&core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;

        // 1. UiSchemaV2 canonical fetch.
        let schema_jcs = fetch_ui_schema_v2(&core, "ledger.manual_memo".to_owned())
            .await
            .map_err(|e| e.to_string())?;
        assert!(schema_jcs.contains("\"schemaVersion\":\"aifina.ui/v2\""));

        // 2. Dispatch idempotent command via CommandBus & verify replay.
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

        let r2 = dispatch_command(&core, env.clone())
            .await
            .map_err(|e| e.to_string())?;
        assert!(r2.idempotency_replayed);
        assert_eq!(r2.cmd_receipt_id, r1.cmd_receipt_id);
        assert_eq!(r2.committed_at_utc_ms, r1.committed_at_utc_ms);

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

        // 6. Reopen across restart with MasterPassword -> idempotency key MUST replay exact
        // original receipt with `idempotency_replayed: true` (and reject different payload with 409)!
        let reopened = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_empty_test".to_owned(),
            KeystoreUnlockCredential::master_password(
                "UniqueUserMasterPass#2026!".to_owned(),
                false,
            ),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(authority_write_mode(&reopened), "ACTIVE_WRITER");

        // Re-submit same idempotency_key with a DIFFERENT cmd_id -> MUST return original receipt!
        let mut retry_after_restart = env.clone();
        retry_after_restart.cmd_id = "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W9".to_owned();
        let replayed = dispatch_command(&reopened, retry_after_restart)
            .await
            .map_err(|e| e.to_string())?;
        assert!(
            replayed.idempotency_replayed,
            "replayed command after restart MUST report idempotency_replayed == true"
        );
        assert_eq!(replayed.cmd_receipt_id, r1.cmd_receipt_id);
        assert_eq!(replayed.committed_at_utc_ms, r1.committed_at_utc_ms);
        assert_eq!(replayed.new_version, r1.new_version);

        // Same idempotency_key with DIFFERENT payload -> HTTP 409 Conflict!
        let mut conflict_env = env;
        conflict_env.cmd_id = "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8WA".to_owned();
        conflict_env.payload_jcs = r#"{"amount":{"currency":"RUB","minor":"9999999"}}"#.to_owned();
        let conflict_err = dispatch_command(&reopened, conflict_env).await;
        assert_eq!(conflict_err.err().map(|e| e.status), Some(409));

        // Wrong hardcoded/old password MUST NOT unlock copied keystore!
        let wrong_pw = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_empty_test".to_owned(),
            KeystoreUnlockCredential::master_password("AifinaBootstrap!2026#".to_owned(), false),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await;
        assert_eq!(wrong_pw.err().map(|e| e.status), Some(401));

        let _ = shutdown_graceful(&reopened, 2500).await;

        // 7. Reopen via returned 24-word BIP-39 Recovery Mnemonic MUST succeed!
        let recovered = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_empty_test".to_owned(),
            KeystoreUnlockCredential::recovery_mnemonic(
                initialized.recovery_mnemonic_24_words,
                None,
                false,
            ),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(authority_write_mode(&recovered), "ACTIVE_WRITER");
        let _ = shutdown_graceful(&recovered, 2500).await;

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn stale_cloned_db_opens_read_only_without_writing_and_rejects_dispatch_with_423()
    -> Result<(), String> {
        init_bridge();
        let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "aifina_p16_bridge_clone_{}_{}",
            std::process::id(),
            n
        ));
        let dir = root.join("app_data");
        let seal_dir = root.join("external_seal");
        let stale_backup = root.join("stale_db_snapshot.aifina");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
        let lic_sk = write_test_axlic_keys(&dir)?;

        // 1. Initialize core and commit command #1 (`effect_seq = 1`), then cleanly shut down.
        let init = initialize_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            "CloneGuardMasterPass#2026!".to_owned(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        activate_test_axlic(&init.core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;
        let r1 = dispatch_command(
            &init.core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                idempotency_key: "idem_clone_0000000000000001".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":1}"#.to_owned(),
                expected_version: Some(0),
                actor_proof: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        assert!(!r1.idempotency_replayed);
        let _ = shutdown_graceful(&init.core, 2500)
            .await
            .map_err(|e| e.to_string())?;

        // Save snapshot of DB at `effect_seq = 1` (stale copy).
        let db_path = dir.join("standalone.aifina");
        std::fs::copy(&db_path, &stale_backup).map_err(|e| e.to_string())?;

        // 2. Reopen and commit command #2 (`effect_seq = 2`, advancing external `seal.jcs` to 2).
        let live2 = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            KeystoreUnlockCredential::os_vault(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        let _r2 = dispatch_command(
            &live2,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
                idempotency_key: "idem_clone_0000000000000002".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":2}"#.to_owned(),
                expected_version: Some(1),
                actor_proof: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        let _ = shutdown_graceful(&live2, 2500)
            .await
            .map_err(|e| e.to_string())?;

        // 3. Restore the stale DB (`effect_seq = 1`) beside the newer `seal.jcs` (`effect_seq = 2`)!
        std::fs::copy(&stale_backup, &db_path).map_err(|e| e.to_string())?;
        let stale_bytes_before = std::fs::read(&db_path).map_err(|e| e.to_string())?;

        // 4. Open stale DB: MUST NOT write to DB on open and MUST enter `CLONED_INSTANCE_READ_ONLY`!
        let cloned = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            KeystoreUnlockCredential::os_vault(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(authority_write_mode(&cloned), "CLONED_INSTANCE_READ_ONLY");

        // Reads (e.g. fetch_ui_schema_v2) still work in read-only mode.
        let schema = fetch_ui_schema_v2(&cloned, "ledger.manual_memo".to_owned())
            .await
            .map_err(|e| e.to_string())?;
        assert!(schema.contains("aifina.ui/v2"));

        // Writes (dispatch_command AND store_attachment_bytes) MUST fail with HTTP 423 Locked!
        let write_err = dispatch_command(
            &cloned,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W3".to_owned(),
                idempotency_key: "idem_clone_0000000000000003".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":3}"#.to_owned(),
                expected_version: Some(1),
                actor_proof: None,
            },
        )
        .await
        .err()
        .ok_or_else(|| "expected 423 on cloned DB write".to_owned())?;
        assert_eq!(write_err.status, 423);
        assert_eq!(write_err.code, "aifina.storage.cloned_instance_read_only");

        let cas_err = store_attachment_bytes(
            &cloned,
            b"blocked".to_vec(),
            "application/octet-stream".to_owned(),
            "idem_cas_clone_0000000000001".to_owned(),
        )
        .await
        .err()
        .ok_or_else(|| "expected 423 on cloned DB CAS write".to_owned())?;
        assert_eq!(cas_err.status, 423);

        let _ = shutdown_graceful(&cloned, 2500).await;
        let stale_bytes_after = std::fs::read(&db_path).map_err(|e| e.to_string())?;
        assert_eq!(
            stale_bytes_before, stale_bytes_after,
            "opening & rejecting writes on a cloned/stale DB MUST NOT mutate a single byte of the DB"
        );

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn b2_write_ahead_seal_prevents_unsealed_sqlite_commit_on_seal_failure()
    -> Result<(), String> {
        init_bridge();
        let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "aifina_p16_bridge_b2_wal_seal_{}_{}",
            std::process::id(),
            n
        ));
        let dir = root.join("app_data");
        let seal_dir = root.join("external_seal");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
        let lic_sk = write_test_axlic_keys(&dir)?;

        let init = initialize_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            "WriteAheadSealPass#2026!".to_owned(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        activate_test_axlic(&init.core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;

        // Commit command #1 cleanly -> both seal.jcs and SQLite advance to effect_seq=1.
        let r1 = dispatch_command(
            &init.core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                idempotency_key: "idem_b2_seal_0000000000000001".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":1}"#.to_owned(),
                expected_version: Some(0),
                actor_proof: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        assert!(!r1.idempotency_replayed);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Make seal_dir read-only so advancing seal.jcs MUST fail before SQLite COMMIT.
            std::fs::set_permissions(&seal_dir, std::fs::Permissions::from_mode(0o500))
                .map_err(|e| e.to_string())?;

            let failed_cmd2 = CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
                idempotency_key: "idem_b2_seal_0000000000000002".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":2}"#.to_owned(),
                expected_version: Some(1),
                actor_proof: None,
            };
            let err = dispatch_command(&init.core, failed_cmd2.clone())
                .await
                .err()
                .ok_or_else(|| "expected seal write failure".to_owned())?;
            assert_eq!(err.code, "aifina.storage.authority_seal_update_failed");

            // Restore seal_dir permissions and shut down cleanly.
            std::fs::set_permissions(&seal_dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
            let _ = shutdown_graceful(&init.core, 2500)
                .await
                .map_err(|e| e.to_string())?;

            // Reopen: SQLite MUST NOT have committed command #2 (no unsealed commit!).
            let reopened = open_local_core(
                dir.to_string_lossy().into_owned(),
                "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                "in_memory_test".to_owned(),
                KeystoreUnlockCredential::os_vault(),
                seal_dir.to_string_lossy().into_owned(),
            )
            .await
            .map_err(|e| e.to_string())?;
            assert_eq!(authority_write_mode(&reopened), "ACTIVE_WRITER");

            let r2 = dispatch_command(&reopened, failed_cmd2)
                .await
                .map_err(|e| e.to_string())?;
            assert!(
                !r2.idempotency_replayed,
                "command #2 must NOT have been committed to SQLite when write-ahead seal.jcs failed"
            );
            let _ = shutdown_graceful(&reopened, 2500).await;
        }

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn m3_idempotency_replay_checks_expected_version_across_restarts() -> Result<(), String> {
        init_bridge();
        let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "aifina_p16_bridge_m3_expver_{}_{}",
            std::process::id(),
            n
        ));
        let dir = root.join("app_data");
        let seal_dir = root.join("external_seal");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
        let lic_sk = write_test_axlic_keys(&dir)?;

        let init = initialize_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            "ExpectedVerMasterPass#2026!".to_owned(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        activate_test_axlic(&init.core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;

        let base_env = CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            idempotency_key: "idem_m3_ver_0000000000000001".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "ledger.post_manual_memo".to_owned(),
            payload_jcs: r#"{"amount":{"currency":"RUB","minor":"1000"}}"#.to_owned(),
            expected_version: Some(0),
            actor_proof: None,
        };
        let r1 = dispatch_command(&init.core, base_env.clone())
            .await
            .map_err(|e| e.to_string())?;
        assert!(!r1.idempotency_replayed);
        assert_eq!(r1.new_version, 1);

        // Same key, command, payload, and expected_version -> clean replay.
        let r_same = dispatch_command(&init.core, base_env.clone())
            .await
            .map_err(|e| e.to_string())?;
        assert!(r_same.idempotency_replayed);
        assert_eq!(r_same.new_version, 1);

        // Same key, command, payload, DIFFERENT expected_version (Some(5)) -> HTTP 409 Conflict!
        let mut diff_ver = base_env.clone();
        diff_ver.expected_version = Some(5);
        let err_diff = dispatch_command(&init.core, diff_ver)
            .await
            .err()
            .ok_or_else(|| "expected 409 on different expected_version".to_owned())?;
        assert_eq!(err_diff.status, 409);
        assert_eq!(err_diff.code, "aifina.idempotency.payload_mismatch");

        // Same key, command, payload, None vs Some(0) -> HTTP 409 Conflict!
        let mut none_ver = base_env.clone();
        none_ver.expected_version = None;
        let err_none = dispatch_command(&init.core, none_ver)
            .await
            .err()
            .ok_or_else(|| "expected 409 on None vs Some(0) expected_version".to_owned())?;
        assert_eq!(err_none.status, 409);

        // Non-object JSON array payload with distinct expected_version -> MUST ALSO return 409!
        let arr_env = CommandEnvelopeDto {
            cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
            idempotency_key: "idem_m3_ver_0000000000000002".to_owned(),
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            command_type: "ledger.batch_lines".to_owned(),
            payload_jcs: r#"[1,2,3]"#.to_owned(),
            expected_version: Some(2),
            actor_proof: None,
        };
        let arr_r1 = dispatch_command(&init.core, arr_env.clone())
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(arr_r1.new_version, 3);

        let mut arr_diff = arr_env.clone();
        arr_diff.expected_version = Some(7);
        let arr_err = dispatch_command(&init.core, arr_diff)
            .await
            .err()
            .ok_or_else(|| {
                "expected 409 on non-object payload expected_version conflict".to_owned()
            })?;
        assert_eq!(arr_err.status, 409);

        // Verify persisted expected_version conflict check survives full restart!
        let _ = shutdown_graceful(&init.core, 2500)
            .await
            .map_err(|e| e.to_string())?;
        let reopened = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            KeystoreUnlockCredential::os_vault(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;

        let mut post_restart_diff = base_env;
        post_restart_diff.expected_version = Some(9);
        let post_err = dispatch_command(&reopened, post_restart_diff)
            .await
            .err()
            .ok_or_else(|| "expected 409 across restart".to_owned())?;
        assert_eq!(post_err.status, 409);

        let _ = shutdown_graceful(&reopened, 2500).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn bootstrap_regression_refuses_to_overwrite_existing_authority_anchor_in_shared_seal_dir()
    -> Result<(), String> {
        init_bridge();
        let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "aifina_p16_bridge_bootstrap_guard_{}_{}",
            std::process::id(),
            n
        ));
        let dir1 = root.join("app_data_1");
        let dir2 = root.join("app_data_2");
        let seal_dir = root.join("shared_external_seal");
        std::fs::create_dir_all(&dir1).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&dir2).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
        let lic_sk1 = write_test_axlic_keys(&dir1)?;
        let _lic_sk2 = write_test_axlic_keys(&dir2)?;

        // 1. Initialize DB #1 with `seal_dir`, commit a command, and shut down.
        let init1 = initialize_local_core(
            dir1.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            "FirstDbMasterPass#2026!".to_owned(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        activate_test_axlic(&init1.core, &lic_sk1, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;
        let _ = dispatch_command(
            &init1.core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                idempotency_key: "idem_boot_000000000000000001".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"ok":true}"#.to_owned(),
                expected_version: Some(0),
                actor_proof: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        let _ = shutdown_graceful(&init1.core, 2500)
            .await
            .map_err(|e| e.to_string())?;

        let seal_before = std::fs::read(seal_dir.join("seal.jcs")).map_err(|e| e.to_string())?;
        let key_before =
            std::fs::read(seal_dir.join("authority.key")).map_err(|e| e.to_string())?;

        // 2. Initializing a second DB in `dir2` pointing to the SAME `seal_dir` MUST fail closed!
        let err = initialize_local_core(
            dir2.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
            "in_memory_test".to_owned(),
            "SecondDbMasterPass#2026!".to_owned(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .err()
        .ok_or_else(|| "expected 409 when reusing an existing seal_dir".to_owned())?;
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.storage.authority_anchor_already_exists");

        // Existing seal.jcs and authority.key MUST be byte-for-byte untouched, and dir2 untouched.
        assert_eq!(
            std::fs::read(seal_dir.join("seal.jcs")).map_err(|e| e.to_string())?,
            seal_before
        );
        assert_eq!(
            std::fs::read(seal_dir.join("authority.key")).map_err(|e| e.to_string())?,
            key_before
        );
        assert!(!dir2.join("standalone.aifina").exists());
        assert!(!dir2.join("standalone.aifina.keystore").exists());

        // 3. Original DB #1 MUST still reopen cleanly in ACTIVE_WRITER mode!
        let reopened1 = open_local_core(
            dir1.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            KeystoreUnlockCredential::os_vault(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        assert_eq!(authority_write_mode(&reopened1), "ACTIVE_WRITER");

        let _ = shutdown_graceful(&reopened1, 2500).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[tokio::test]
    async fn frb_dispatch_command_p26_axlic_clock_rollback_and_read_only_parity()
    -> Result<(), String> {
        init_bridge();
        let n = BRIDGE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "aifina_p26_frb_parity_{}_{}",
            std::process::id(),
            n
        ));
        let dir = root.join("app_data");
        let seal_dir = root.join("external_seal");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&seal_dir).map_err(|e| e.to_string())?;
        let lic_sk = write_test_axlic_keys(&dir)?;

        let init = initialize_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            "FrbParityMasterPass#2026!".to_owned(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;

        // 1. Before activation: commercial dispatch returns 402!
        let unlic_err = dispatch_command(
            &init.core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P1".to_owned(),
                idempotency_key: "idem_p26_frb_prelic_00001".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":1}"#.to_owned(),
                expected_version: Some(0),
                actor_proof: None,
            },
        )
        .await
        .err()
        .ok_or_else(|| "unlicensed SQLite command must fail 402".to_owned())?;
        assert_eq!(unlic_err.status, 402);

        // 2. Missing HumanActorProof on lic.envelope.override returns 403!
        let no_proof_err = dispatch_command(
            &init.core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P2".to_owned(),
                idempotency_key: "idem_p26_frb_noproof_0001".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "lic.envelope.override".to_owned(),
                payload_jcs: r#"{"rawAxlicJson":"{}"}"#.to_owned(),
                expected_version: Some(0),
                actor_proof: None,
            },
        )
        .await
        .err()
        .ok_or_else(|| "missing proof must fail 403".to_owned())?;
        assert_eq!(no_proof_err.status, 403);

        // 3. Valid human activation unlocks commercial writes.
        activate_test_axlic(&init.core, &lic_sk, "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0").await?;
        let r_ok = dispatch_command(
            &init.core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P3".to_owned(),
                idempotency_key: "idem_p26_frb_valid_000001".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":1}"#.to_owned(),
                expected_version: Some(0),
                actor_proof: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        assert!(!r_ok.idempotency_replayed);

        // 4. Simulated clock rollback > 300s in SQLite lic_clock_anchor -> 403 TAMPER_FAIL_CLOSED
        //    surviving shutdown_graceful + open_local_core!
        let now_s = aifina_store_sqlite::licensing::SqliteEntitlementStore::now_epoch_secs();
        init.core
            .engine
            .test_set_clock_anchor_hwm(now_s + 600)
            .await?;
        let rb_err = dispatch_command(
            &init.core,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P4".to_owned(),
                idempotency_key: "idem_p26_frb_rb_000000001".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":2}"#.to_owned(),
                expected_version: Some(1),
                actor_proof: None,
            },
        )
        .await
        .err()
        .ok_or_else(|| "rollback > 300s must fail 403".to_owned())?;
        assert_eq!(rb_err.status, 403);
        assert_eq!(rb_err.code, "aifina.license.clock_rollback_detected");

        let _ = shutdown_graceful(&init.core, 2500)
            .await
            .map_err(|e| e.to_string())?;
        let reopened = open_local_core(
            dir.to_string_lossy().into_owned(),
            "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            "in_memory_test".to_owned(),
            KeystoreUnlockCredential::os_vault(),
            seal_dir.to_string_lossy().into_owned(),
        )
        .await
        .map_err(|e| e.to_string())?;
        let post_err = dispatch_command(
            &reopened,
            CommandEnvelopeDto {
                cmd_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8P5".to_owned(),
                idempotency_key: "idem_p26_frb_post_rb_0001".to_owned(),
                org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                command_type: "ledger.post_manual_memo".to_owned(),
                payload_jcs: r#"{"seq":3}"#.to_owned(),
                expected_version: Some(1),
                actor_proof: None,
            },
        )
        .await
        .err()
        .ok_or_else(|| "TAMPER_FAIL_CLOSED must persist across restart".to_owned())?;
        assert_eq!(post_err.status, 403);
        let _ = shutdown_graceful(&reopened, 2500).await;
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }
}
