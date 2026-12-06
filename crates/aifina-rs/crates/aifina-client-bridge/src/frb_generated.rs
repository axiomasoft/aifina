//! Generated `flutter_rust_bridge` v2.13 boilerplate boundary (`RustOpaque`, `StreamSink`,
//! SSE & CST+DCO codecs) + native C-ABI entrypoints for `apps/aifina-client` (`AifinaRustLib`).
//! Isolated strictly inside `crates/aifina-client-bridge` (`#[allow(unsafe_code)]`).

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};

use crate::api::{
    AifinaLocalCore, CommandEnvelopeDto, HumanActorProofDto, KeystoreUnlockCredential,
    ProblemDetailsDto, authority_write_mode, dispatch_command, fetch_ui_schema_v2, init_bridge,
    initialize_local_core, load_attachment_bytes, open_local_core, render_document_pdf_a,
    resume_storage, runtime_handle, shutdown_graceful, store_attachment_bytes, suspend_storage,
};

flutter_rust_bridge::frb_generated_boilerplate!(
    default_stream_sink_codec = SseCodec,
    default_rust_opaque = RustOpaqueNom,
    default_rust_auto_opaque = RustAutoOpaqueNom,
);

/// C-ABI return buffer owned by Rust until freed via [`aifina_frb_buffer_free`].
///
/// `status`:
/// - `0`: Ok (`ptr[..len]` holds UTF-8 JSON or raw binary payload depending on function)
/// - `1`: Domain/storage error (`ptr[..len]` holds UTF-8 JSON [`ProblemDetailsDto`])
/// - `2`: Contained Rust panic (`ptr[..len]` holds UTF-8 panic message; never unwinds across FFI)
#[repr(C)]
pub struct AifinaFfiBuffer {
    pub ptr: *mut u8,
    pub len: usize,
    pub cap: usize,
    pub status: i32,
}

impl AifinaFfiBuffer {
    fn from_vec(mut bytes: Vec<u8>, status: i32) -> Self {
        let ptr = bytes.as_mut_ptr();
        let len = bytes.len();
        let cap = bytes.capacity();
        std::mem::forget(bytes);
        Self {
            ptr,
            len,
            cap,
            status,
        }
    }

    fn ok_json<T: serde::Serialize>(val: &T) -> Self {
        match serde_json::to_vec(val) {
            Ok(bytes) => Self::from_vec(bytes, 0),
            Err(e) => Self::err_problem(&ProblemDetailsDto::from_parts(
                500,
                "urn:aifina:problem:ffi:encode_failed",
                "aifina.ffi.encode_failed",
                "FFI Response Encode Failed",
                e.to_string(),
                None,
            )),
        }
    }

    fn err_problem(problem: &ProblemDetailsDto) -> Self {
        let bytes = serde_json::to_vec(problem).unwrap_or_else(|_| {
            br#"{"type":"urn:aifina:problem:ffi:error","code":"aifina.ffi.error","status":500,"title":"Error","detail":"serialization failed","instance":"local","trace_id":"local","field_errors":[]}"#.to_vec()
        });
        Self::from_vec(bytes, 1)
    }

    fn panic_contained(msg: String) -> Self {
        tracing::error!(
            target: "aifina::ffi_panic",
            panic_msg = %msg,
            "Contained Rust panic at native C-ABI boundary"
        );
        Self::from_vec(msg.into_bytes(), 2)
    }
}

static NEXT_HANDLE_ID: AtomicU64 = AtomicU64::new(1);
static CORE_HANDLES: LazyLock<RwLock<BTreeMap<u64, std::sync::Arc<RustOpaque<AifinaLocalCore>>>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

fn insert_core_handle(core: RustOpaque<AifinaLocalCore>) -> u64 {
    let id = NEXT_HANDLE_ID.fetch_add(1, Ordering::Relaxed);
    let mut map = CORE_HANDLES.write().unwrap_or_else(|e| e.into_inner());
    map.insert(id, std::sync::Arc::new(core));
    id
}

fn get_core_handle(
    handle_id: u64,
) -> Result<std::sync::Arc<RustOpaque<AifinaLocalCore>>, ProblemDetailsDto> {
    let map = CORE_HANDLES.read().unwrap_or_else(|e| e.into_inner());
    map.get(&handle_id).cloned().ok_or_else(|| {
        ProblemDetailsDto::from_parts(
            400,
            "urn:aifina:problem:ffi:invalid_handle",
            "aifina.ffi.invalid_handle",
            "Invalid Core Handle",
            format!("no active AifinaLocalCore for handle_id={handle_id}"),
            Some("Initialize or open local core before invoking commands.".to_owned()),
        )
    })
}

fn ffi_guard<F: FnOnce() -> AifinaFfiBuffer>(f: F) -> AifinaFfiBuffer {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(buf) => buf,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown Rust panic payload".to_owned()
            };
            AifinaFfiBuffer::panic_contained(msg)
        }
    }
}

/// SAFETY: caller guarantees `ptr` points to `len` valid bytes (or `len == 0`).
unsafe fn read_utf8_arg(ptr: *const u8, len: usize) -> Result<String, ProblemDetailsDto> {
    if len == 0 {
        return Ok(String::new());
    }
    if ptr.is_null() {
        return Err(ProblemDetailsDto::from_parts(
            400,
            "urn:aifina:problem:ffi:null_pointer",
            "aifina.ffi.null_pointer",
            "Null FFI Pointer",
            "received null pointer with non-zero length".to_owned(),
            None,
        ));
    }
    // SAFETY: validated non-null and bounded by caller-provided `len`.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(slice)
        .map(ToOwned::to_owned)
        .map_err(|e| {
            ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:ffi:invalid_utf8",
                "aifina.ffi.invalid_utf8",
                "Invalid UTF-8 Argument",
                e.to_string(),
                None,
            )
        })
}

fn block_on_managed<F: std::future::Future + Send + 'static>(fut: F) -> F::Output
where
    F::Output: Send + 'static,
{
    let handle = runtime_handle();
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::spawn(move || handle.block_on(fut))
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e))
    } else {
        handle.block_on(fut)
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeCoreReq {
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
    master_password: String,
    authority_seal_dir: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenCoreReq {
    app_data_dir: String,
    org_id: String,
    os_vault_mode: String,
    credential: KeystoreUnlockCredential,
    authority_seal_dir: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireActorProof {
    #[serde(alias = "challenge_id")]
    challenge_id: String,
    #[serde(alias = "key_id")]
    key_id: String,
    algorithm: String,
    #[serde(alias = "digest_hex")]
    digest_hex: String,
    #[serde(alias = "signature_b64")]
    signature_b64: String,
    #[serde(alias = "attestation_level")]
    attestation_level: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCommandEnvelope {
    #[serde(alias = "cmd_id")]
    cmd_id: String,
    #[serde(alias = "idempotency_key")]
    idempotency_key: String,
    #[serde(alias = "org_id")]
    org_id: String,
    #[serde(alias = "command_type")]
    command_type: String,
    #[serde(alias = "payload_jcs")]
    payload_jcs: String,
    #[serde(default, alias = "expected_version")]
    expected_version: Option<u64>,
    #[serde(default, alias = "actor_proof")]
    actor_proof: Option<WireActorProof>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderPdfReq {
    template_id: String,
    document_id: String,
    standard: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreAttachmentMetaReq {
    content_type: String,
    idempotency_key: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoadAttachmentReq {
    attachment_id: String,
    #[serde(default)]
    max_width_px: Option<u32>,
}

/// Initializes FRB panic backtrace setup.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_init() -> i32 {
    match catch_unwind(AssertUnwindSafe(init_bridge)) {
        Ok(()) => 0,
        Err(_) => 2,
    }
}

/// Frees a buffer previously returned by any `aifina_frb_*` function.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_buffer_free(buf: AifinaFfiBuffer) {
    if !buf.ptr.is_null() && buf.cap > 0 {
        // SAFETY: `ptr`, `len`, `cap` were created by `AifinaFfiBuffer::from_vec` via `Vec`.
        let _ = unsafe { Vec::from_raw_parts(buf.ptr, buf.len, buf.cap) };
    }
}

/// Bootstraps a new encrypted standalone database & 3-slot keystore, returning handle + 24-word mnemonic.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_initialize_local_core(
    req_ptr: *const u8,
    req_len: usize,
) -> AifinaFfiBuffer {
    ffi_guard(|| {
        // SAFETY: caller provides valid UTF-8 JSON buffer of `req_len` bytes.
        let json_str = match unsafe { read_utf8_arg(req_ptr, req_len) } {
            Ok(s) => s,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        let req: InitializeCoreReq = match serde_json::from_str(&json_str) {
            Ok(r) => r,
            Err(e) => {
                return AifinaFfiBuffer::err_problem(&ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:ffi:invalid_request",
                    "aifina.ffi.invalid_request",
                    "Invalid Initialize Request",
                    e.to_string(),
                    None,
                ));
            }
        };
        match block_on_managed(initialize_local_core(
            req.app_data_dir,
            req.org_id,
            req.os_vault_mode,
            req.master_password,
            req.authority_seal_dir,
        )) {
            Ok(init) => {
                let handle_id = insert_core_handle(init.core);
                AifinaFfiBuffer::ok_json(&serde_json::json!({
                    "handleId": handle_id,
                    "recoveryMnemonic24Words": init.recovery_mnemonic_24_words,
                    "canonicalDbId": init.canonical_db_id,
                    "sealPath": init.seal_path,
                    "writeMode": init.write_mode,
                }))
            }
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Opens an existing encrypted standalone database & verifies `seal.jcs` strictly read-only first.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_open_local_core(
    req_ptr: *const u8,
    req_len: usize,
) -> AifinaFfiBuffer {
    ffi_guard(|| {
        // SAFETY: caller provides valid UTF-8 JSON buffer of `req_len` bytes.
        let json_str = match unsafe { read_utf8_arg(req_ptr, req_len) } {
            Ok(s) => s,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        let req: OpenCoreReq = match serde_json::from_str(&json_str) {
            Ok(r) => r,
            Err(e) => {
                return AifinaFfiBuffer::err_problem(&ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:ffi:invalid_request",
                    "aifina.ffi.invalid_request",
                    "Invalid Open Request",
                    e.to_string(),
                    None,
                ));
            }
        };
        match block_on_managed(open_local_core(
            req.app_data_dir,
            req.org_id,
            req.os_vault_mode,
            req.credential,
            req.authority_seal_dir,
        )) {
            Ok(core) => {
                let write_mode = authority_write_mode(&core);
                let handle_id = insert_core_handle(core);
                AifinaFfiBuffer::ok_json(&serde_json::json!({
                    "handleId": handle_id,
                    "writeMode": write_mode,
                }))
            }
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Returns the current `LocalAuthorityAnchor` write mode for `handle_id`.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_authority_write_mode(handle_id: u64) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        let mode = authority_write_mode(&core);
        AifinaFfiBuffer::ok_json(&serde_json::json!({ "writeMode": mode }))
    })
}

/// Dispatches an idempotent write command through `SqliteLocalCommandBus`.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_dispatch_command(
    handle_id: u64,
    env_ptr: *const u8,
    env_len: usize,
) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        // SAFETY: caller provides valid UTF-8 JSON buffer of `env_len` bytes.
        let json_str = match unsafe { read_utf8_arg(env_ptr, env_len) } {
            Ok(s) => s,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        let wire: WireCommandEnvelope = match serde_json::from_str(&json_str) {
            Ok(w) => w,
            Err(e) => {
                return AifinaFfiBuffer::err_problem(&ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:ffi:invalid_envelope",
                    "aifina.ffi.invalid_envelope",
                    "Invalid Command Envelope",
                    e.to_string(),
                    None,
                ));
            }
        };
        let dto = CommandEnvelopeDto {
            cmd_id: wire.cmd_id,
            idempotency_key: wire.idempotency_key,
            org_id: wire.org_id,
            command_type: wire.command_type,
            payload_jcs: wire.payload_jcs,
            expected_version: wire.expected_version,
            actor_proof: wire.actor_proof.map(|p| HumanActorProofDto {
                challenge_id: p.challenge_id,
                key_id: p.key_id,
                algorithm: p.algorithm,
                digest_hex: p.digest_hex,
                signature_b64: p.signature_b64,
                attestation_level: p.attestation_level,
            }),
        };
        match block_on_managed(async move { dispatch_command(&core, dto).await }) {
            Ok(receipt) => AifinaFfiBuffer::ok_json(&receipt),
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Fetches a canonical Managed Forms 2.0 `UiSchemaV2` JSON string.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_fetch_ui_schema_v2(
    handle_id: u64,
    schema_ptr: *const u8,
    schema_len: usize,
) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        // SAFETY: caller provides valid UTF-8 buffer of `schema_len` bytes.
        let schema_id = match unsafe { read_utf8_arg(schema_ptr, schema_len) } {
            Ok(s) => s,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        match block_on_managed(async move { fetch_ui_schema_v2(&core, schema_id).await }) {
            Ok(schema_jcs) => AifinaFfiBuffer::from_vec(schema_jcs.into_bytes(), 0),
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Renders a PDF/A binary artifact using raw length-prefixed `[u32 meta_len][meta_json][pdf_bytes]`.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_render_document_pdf_a(
    handle_id: u64,
    req_ptr: *const u8,
    req_len: usize,
) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        // SAFETY: caller provides valid UTF-8 JSON buffer of `req_len` bytes.
        let json_str = match unsafe { read_utf8_arg(req_ptr, req_len) } {
            Ok(s) => s,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        let req: RenderPdfReq = match serde_json::from_str(&json_str) {
            Ok(r) => r,
            Err(e) => {
                return AifinaFfiBuffer::err_problem(&ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:ffi:invalid_request",
                    "aifina.ffi.invalid_request",
                    "Invalid Render Request",
                    e.to_string(),
                    None,
                ));
            }
        };
        match block_on_managed(async move {
            render_document_pdf_a(&core, req.template_id, req.document_id, req.standard).await
        }) {
            Ok((meta, bytes)) => {
                let meta_json = match serde_json::to_vec(&meta) {
                    Ok(v) => v,
                    Err(e) => {
                        return AifinaFfiBuffer::err_problem(&ProblemDetailsDto::from_parts(
                            500,
                            "urn:aifina:problem:ffi:encode_failed",
                            "aifina.ffi.encode_failed",
                            "Meta Encode Failed",
                            e.to_string(),
                            None,
                        ));
                    }
                };
                let meta_len = u32::try_from(meta_json.len()).unwrap_or(u32::MAX);
                let mut out = Vec::with_capacity(4 + meta_json.len() + bytes.len());
                out.extend_from_slice(&meta_len.to_le_bytes());
                out.extend_from_slice(&meta_json);
                out.extend_from_slice(&bytes);
                AifinaFfiBuffer::from_vec(out, 0)
            }
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Stores raw attachment bytes into encrypted Local CAS.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_store_attachment_bytes(
    handle_id: u64,
    meta_ptr: *const u8,
    meta_len: usize,
    bytes_ptr: *const u8,
    bytes_len: usize,
) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        // SAFETY: caller provides valid UTF-8 metadata JSON and byte buffer.
        let meta_str = match unsafe { read_utf8_arg(meta_ptr, meta_len) } {
            Ok(s) => s,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        let meta: StoreAttachmentMetaReq = match serde_json::from_str(&meta_str) {
            Ok(m) => m,
            Err(e) => {
                return AifinaFfiBuffer::err_problem(&ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:ffi:invalid_request",
                    "aifina.ffi.invalid_request",
                    "Invalid Store Attachment Request",
                    e.to_string(),
                    None,
                ));
            }
        };
        let raw_bytes = if bytes_len == 0 {
            Vec::new()
        } else if bytes_ptr.is_null() {
            return AifinaFfiBuffer::err_problem(&ProblemDetailsDto::from_parts(
                400,
                "urn:aifina:problem:ffi:null_pointer",
                "aifina.ffi.null_pointer",
                "Null Bytes Pointer",
                "bytes_ptr is null".to_owned(),
                None,
            ));
        } else {
            // SAFETY: caller guarantees `bytes_ptr` points to `bytes_len` readable bytes.
            unsafe { std::slice::from_raw_parts(bytes_ptr, bytes_len) }.to_vec()
        };
        match block_on_managed(async move {
            store_attachment_bytes(&core, raw_bytes, meta.content_type, meta.idempotency_key).await
        }) {
            Ok(uri) => AifinaFfiBuffer::ok_json(&serde_json::json!({ "vaultUri": uri })),
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Loads raw decrypted attachment bytes from Local CAS.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_load_attachment_bytes(
    handle_id: u64,
    req_ptr: *const u8,
    req_len: usize,
) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        // SAFETY: caller provides valid UTF-8 JSON buffer of `req_len` bytes.
        let json_str = match unsafe { read_utf8_arg(req_ptr, req_len) } {
            Ok(s) => s,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        let req: LoadAttachmentReq = match serde_json::from_str(&json_str) {
            Ok(r) => r,
            Err(e) => {
                return AifinaFfiBuffer::err_problem(&ProblemDetailsDto::from_parts(
                    400,
                    "urn:aifina:problem:ffi:invalid_request",
                    "aifina.ffi.invalid_request",
                    "Invalid Load Attachment Request",
                    e.to_string(),
                    None,
                ));
            }
        };
        match block_on_managed(async move {
            load_attachment_bytes(&core, req.attachment_id, req.max_width_px).await
        }) {
            Ok(bytes) => AifinaFfiBuffer::from_vec(bytes, 0),
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Mobile `0xdead10cc` guard: checkpoints WAL (`TRUNCATE`) and closes all SQLite FDs.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_suspend_storage(handle_id: u64) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        match block_on_managed(async move { suspend_storage(&core).await }) {
            Ok(report) => AifinaFfiBuffer::ok_json(&report),
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Mobile foreground resume: reopens encrypted SQLite after [`aifina_frb_suspend_storage`].
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_resume_storage(handle_id: u64) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        match block_on_managed(async move { resume_storage(&core).await }) {
            Ok(()) => AifinaFfiBuffer::ok_json(&serde_json::json!({ "ok": true })),
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Desktop window close / TUF slot swap: flushes WAL (`TRUNCATE`), closes FDs, and drains Tokio.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_shutdown_graceful(handle_id: u64, timeout_ms: u32) -> AifinaFfiBuffer {
    ffi_guard(|| {
        let core = match get_core_handle(handle_id) {
            Ok(c) => c,
            Err(e) => return AifinaFfiBuffer::err_problem(&e),
        };
        match block_on_managed(async move { shutdown_graceful(&core, timeout_ms).await }) {
            Ok(report) => AifinaFfiBuffer::ok_json(&report),
            Err(e) => AifinaFfiBuffer::err_problem(&e),
        }
    })
}

/// Drops the opaque `AifinaLocalCore` handle from the FFI handle registry.
#[unsafe(no_mangle)]
pub extern "C" fn aifina_frb_close_handle(handle_id: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        let mut map = CORE_HANDLES.write().unwrap_or_else(|e| e.into_inner());
        let _ = map.remove(&handle_id);
    })) {
        Ok(()) => 0,
        Err(_) => 2,
    }
}
