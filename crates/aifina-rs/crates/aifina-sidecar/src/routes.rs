//! Axum 0.8 + HTTP/2 compute routes and `CatchPanicLayer` RFC 9457 panic handler (`aifina-sidecar`).
//!
//! Security & Parity Guarantees (`ADR-002`, P1.4):
//! - Fail-closed readiness gate: if `StartupPreflight.ready == false`, ALL `/v1/*` routes return
//!   HTTP `503` and refuse to process requests.
//! - Untrusted `.xlsx`, `.afmig`, 1C containers, and XML payloads are ALWAYS parsed inside an
//!   OS-isolated subprocess (`bwrap --unshare-net --tmpfs /run` on Linux, `sandbox-exec` on macOS,
//!   verified JobObject runner on Windows) — NEVER in-process inside Axum!
//! - Supports streaming `POST /v1/render/xlsx-stream` (`application/x-ndjson` -> raw streaming
//!   ZIP64 `.xlsx` response with `O(1)` memory and automatic `abort()` on early disconnect).
//! - Supports raw binary uploads up to `128 MiB` (`132 MiB` body cap) via `application/octet-stream`
//!   and `application/vnd.apache.arrow.stream` with base64-encoded RFC 8785 JCS metadata header
//!   `x-aifina-meta-jcs-b64` (zero 2x hex-JSON inflation).

use std::any::Any;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use aifina_crypto_gost::{
    CadesTargetProfile, CprrStatusEvidence, MchdDelegationLink, MchdValidationRequest,
    MchdVerdictKind, TspOcspEvidenceBundle, enhance_cades, validate_mchd_003,
};
use aifina_olap::execute_olap_query;
use aifina_render::{
    AifinaRsXlsxWriter, DocKind, EmbeddedXmlAttachment, MAX_BATCH_BYTES, MAX_BATCH_ROWS,
    PdfaProfile, RenderTypstPdfaRequest, StampMode, TypstTemplateBundle, WorkbookSpec,
    compile_pdfa,
};
use aifina_wasm_host::{KillSwitch, WasmHookSandbox, WasmSandboxLimits, global_kill_switch};
use aifina_xml_xsd::CalamineParseOptions;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use tower_http::catch_panic::CatchPanicLayer;

use crate::bwrap_runner::{
    StartupPreflightReport, resolve_worker_binary, run_isolated_parser_worker,
    run_startup_preflight_with_worker,
};

/// Canonical header carrying the exact `AifinaRsStatus` (`int32`) for 1:1 FFI parity.
pub const AIFINA_STATUS_HEADER: &str = "x-aifina-status-code";
/// Diagnostic header reporting the active OS parser sandbox mode (e.g. `linux-bwrap`).
pub const AIFINA_SANDBOX_MODE_HEADER: &str = "x-aifina-sandbox-mode";
/// Header carrying base64-encoded RFC 8785 JCS metadata for raw binary requests (`<= 128 MiB`).
pub const AIFINA_META_JCS_B64_HEADER: &str = "x-aifina-meta-jcs-b64";
/// Header carrying raw UTF-8 RFC 8785 JCS `WorkbookSpec` for streaming `application/x-ndjson` XLSX.
pub const AIFINA_XLSX_SPEC_HEADER: &str = "x-aifina-xlsx-spec";
/// Binary framed request media type (`[u32_le meta_len][meta_jcs][raw_blob]`) carrying arbitrary
/// metadata in the request body without hitting HTTP header-size ceilings (`M12`).
pub const AIFINA_FRAMED_BINARY_CONTENT_TYPE: &str = "application/vnd.aifina.frame";
/// Framed streaming XLSX media type (`[u32_le spec_len][spec_jcs][ndjson_stream]`) carrying the
/// workbook spec in the request body with `O(1)` bounded streaming (`M12`).
pub const AIFINA_XLSX_FRAMED_STREAM_CONTENT_TYPE: &str = "application/vnd.aifina.xlsx-stream";

/// Maximum workbook spec prefix accepted for framed streaming XLSX (`1 MiB`).
const MAX_XLSX_SPEC_BYTES: usize = 1024 * 1024;

const AIFINA_RS_OK: i32 = 0;
const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
const AIFINA_RS_ERR_STORAGE_IO: i32 = 13;
const AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED: i32 = 42;
const AIFINA_RS_ERR_PANIC_CAUGHT: i32 = 255;

/// Body ceiling (`132 MiB`) accommodating full `128 MiB` raw binary `.afmig` payloads + framing.
const MAX_SIDECAR_BODY_BYTES: usize = 132 * 1024 * 1024;

/// Shared stateless sidecar application state.
#[derive(Clone)]
pub struct SidecarState {
    /// Cached `StartupPreflightReport` computed at sidecar startup.
    pub preflight: Arc<StartupPreflightReport>,
    /// Optional Bearer auth token enforced on loopback TCP (`Windows On-Prem`) or whenever configured.
    pub bearer_token: Option<Arc<String>>,
    /// When `true` (always enforced by `serve_tcp`), requests without a valid Bearer token fail closed.
    pub require_bearer_auth: bool,
    /// Path to `aifina-sidecar` binary used for isolated `--sandbox-worker` subprocess execution.
    pub worker_bin: Option<Arc<PathBuf>>,
    /// Shared per-store-isolated `WasmHookSandbox` engine.
    pub wasm_sandbox: Arc<WasmHookSandbox>,
    /// External atomic `KillSwitch` (`ADR-070`) wired into `/v1/wasm/run-hook`.
    pub wasm_kill_switch: KillSwitch,
}

impl std::fmt::Debug for SidecarState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SidecarState")
            .field("preflight", &self.preflight)
            .field("has_bearer_token", &self.bearer_token.is_some())
            .field("require_bearer_auth", &self.require_bearer_auth)
            .field("worker_bin", &self.worker_bin)
            .field(
                "wasm_kill_switch_triggered",
                &self.wasm_kill_switch.is_triggered(),
            )
            .finish()
    }
}

impl Default for SidecarState {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SidecarState {
    /// Builds sidecar state by running live `StartupPreflight`.
    #[must_use]
    pub fn new(bearer_token: Option<String>) -> Self {
        Self::new_with_worker_bin(bearer_token, resolve_worker_binary())
    }

    /// Builds sidecar state with an explicit isolated `--sandbox-worker` binary path.
    #[must_use]
    pub fn new_with_worker_bin(bearer_token: Option<String>, worker_bin: Option<PathBuf>) -> Self {
        let preflight = run_startup_preflight_with_worker(worker_bin.as_deref());
        let cleaned_token = bearer_token.filter(|t| !t.trim().is_empty());
        let require_auth = cleaned_token.is_some();
        let wasm_sandbox = WasmHookSandbox::new().unwrap_or_else(|_| {
            // Fallback unreachable when preflight ran; preflight.wasm_sandbox_ok already recorded false.
            #[allow(clippy::expect_used)]
            WasmHookSandbox::new().expect("wasmtime engine initialization")
        });
        Self {
            preflight: Arc::new(preflight),
            bearer_token: cleaned_token.map(Arc::new),
            require_bearer_auth: require_auth,
            worker_bin: worker_bin.map(Arc::new),
            wasm_sandbox: Arc::new(wasm_sandbox),
            wasm_kill_switch: KillSwitch::new(),
        }
    }

    /// Constructs state with an explicit `StartupPreflightReport` (for fail-closed negative tests).
    #[must_use]
    pub fn with_preflight(
        bearer_token: Option<String>,
        preflight: StartupPreflightReport,
        worker_bin: Option<PathBuf>,
    ) -> Self {
        let cleaned_token = bearer_token.filter(|t| !t.trim().is_empty());
        let require_auth = cleaned_token.is_some();
        #[allow(clippy::expect_used)]
        let wasm_sandbox = WasmHookSandbox::new().expect("wasmtime engine initialization");
        Self {
            preflight: Arc::new(preflight),
            bearer_token: cleaned_token.map(Arc::new),
            require_bearer_auth: require_auth,
            worker_bin: worker_bin.map(Arc::new),
            wasm_sandbox: Arc::new(wasm_sandbox),
            wasm_kill_switch: KillSwitch::new(),
        }
    }

    /// Returns a handle to this sidecar's active WASM `KillSwitch` (`ADR-070`).
    #[must_use]
    pub fn kill_switch(&self) -> KillSwitch {
        self.wasm_kill_switch.clone()
    }
}

/// Builds the complete Axum 0.8 `Router` with fail-closed preflight guard, Bearer auth,
/// `132 MiB` body cap, and `CatchPanicLayer` -> RFC 9457 (`status_code = 255`).
pub fn build_router(state: SidecarState) -> Router {
    build_router_with_routes(state, Router::new())
}

/// Builds the Axum 0.8 `Router` with additional routes mounted inside `CatchPanicLayer`.
pub fn build_router_with_routes(state: SidecarState, extra: Router<SidecarState>) -> Router {
    let api_routes = Router::new()
        .route("/v1/render/typst-pdfa", post(handle_render_typst_pdfa))
        .route("/v1/render/xlsx-stream", post(handle_render_xlsx_stream))
        .route("/v1/render/calamine-parse", post(handle_parse_calamine))
        .route("/v1/xml/parse-calamine", post(handle_parse_calamine))
        .route("/v1/xml/validate-xsd", post(handle_validate_xml_xsd))
        .route("/v1/xml/validate-xml-xsd", post(handle_validate_xml_xsd))
        .route("/v1/xml/unpack-1c", post(handle_unpack_1c))
        .route("/v1/crypto/cades-enhance", post(handle_cades_enhance))
        .route("/v1/crypto/mchd-validate", post(handle_mchd_validate))
        .route("/v1/wasm/run-hook", post(handle_wasm_run_hook))
        .route("/v1/wasm/kill-switch", post(handle_wasm_kill_switch))
        .route("/v1/olap/query-arrow", post(handle_olap_query_arrow))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_sandbox_readiness,
        ))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_bearer_auth,
        ));

    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(api_routes)
        .merge(extra)
        .layer(DefaultBodyLimit::max(MAX_SIDECAR_BODY_BYTES))
        .layer(CatchPanicLayer::custom(handle_caught_panic))
        .with_state(state)
}

async fn enforce_bearer_auth(
    State(state): State<SidecarState>,
    req: Request,
    next: Next,
) -> Response {
    if state.require_bearer_auth || state.bearer_token.is_some() {
        let Some(ref expected) = state.bearer_token else {
            return error_problem_response(
                StatusCode::UNAUTHORIZED,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:unauthorized",
                "Unauthorized",
                "sidecar requires a configured non-empty Bearer token",
                None,
            );
        };
        if expected.trim().is_empty() {
            return error_problem_response(
                StatusCode::UNAUTHORIZED,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:unauthorized",
                "Unauthorized",
                "sidecar Bearer token is empty",
                None,
            );
        }
        let provided = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "));
        let authorized = provided.is_some_and(|tok| {
            tok.len() == expected.len() && bool::from(tok.as_bytes().ct_eq(expected.as_bytes()))
        });
        if !authorized {
            return error_problem_response(
                StatusCode::UNAUTHORIZED,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:unauthorized",
                "Unauthorized",
                "missing or invalid Bearer token for authenticated sidecar",
                None,
            );
        }
    }
    next.run(req).await
}

async fn enforce_sandbox_readiness(
    State(state): State<SidecarState>,
    req: Request,
    next: Next,
) -> Response {
    if !state.preflight.ready {
        return error_problem_response(
            StatusCode::SERVICE_UNAVAILABLE,
            AIFINA_RS_ERR_STORAGE_IO,
            "urn:aifina:error:sandbox-unavailable",
            "Sandbox Preflight Not Ready",
            &format!(
                "refusing compute request because OS/WASM sandbox preflight failed closed: {}",
                state.preflight.diagnostic
            ),
            None,
        );
    }
    next.run(req).await
}

fn handle_caught_panic(err: Box<dyn Any + Send + 'static>) -> Response {
    let detail = if let Some(s) = err.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = err.downcast_ref::<String>() {
        s.clone()
    } else {
        "internal panic intercepted by CatchPanicLayer".to_owned()
    };
    error_problem_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        AIFINA_RS_ERR_PANIC_CAUGHT,
        "urn:aifina:error:panic-caught",
        "Internal Panic Caught",
        &detail,
        None,
    )
}

fn ok_json_response<T: Serialize>(body: &T) -> Response {
    let payload = serde_jcs::to_string(body).unwrap_or_else(|_| "{}".to_owned());
    let mut resp = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        payload,
    )
        .into_response();
    if let Ok(hdr_val) = HeaderValue::from_str(&AIFINA_RS_OK.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static(AIFINA_STATUS_HEADER), hdr_val);
    }
    resp
}

fn error_problem_response(
    http_status: StatusCode,
    aifina_status: i32,
    problem_type: &str,
    title: &str,
    detail: &str,
    timeout_outcome: Option<&str>,
) -> Response {
    let body = serde_json::json!({
        "detail": detail,
        "error": detail,
        "status": http_status.as_u16(),
        "status_code": aifina_status,
        "timeout_outcome": timeout_outcome,
        "title": title,
        "type": problem_type,
    });
    let payload = serde_jcs::to_string(&body).unwrap_or_else(|_| "{}".to_owned());
    let mut resp = (
        http_status,
        [(header::CONTENT_TYPE, "application/problem+json")],
        payload,
    )
        .into_response();
    if let Ok(hdr_val) = HeaderValue::from_str(&aifina_status.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static(AIFINA_STATUS_HEADER), hdr_val);
    }
    resp
}

fn http_status_for_aifina_code(code: i32) -> StatusCode {
    match code {
        0 => StatusCode::OK,
        52 => StatusCode::SERVICE_UNAVAILABLE, // OPUS-Z5-07: INFRA_RETRYABLE 503
        255 => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::UNPROCESSABLE_ENTITY,
    }
}

fn is_framed_binary_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.to_ascii_lowercase()
                .starts_with(AIFINA_FRAMED_BINARY_CONTENT_TYPE)
        })
}

fn is_raw_binary_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            let lower = ct.to_ascii_lowercase();
            lower.starts_with("application/octet-stream")
                || lower.starts_with("application/vnd.apache.arrow.stream")
                || lower.starts_with("application/x-ndjson")
        })
}

fn decode_framed_body(body: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (meta, blob) = crate::worker::decode_worker_frame(body)?;
    Ok((meta.to_vec(), blob.to_vec()))
}

fn decode_meta_header_jcs(headers: &HeaderMap) -> Result<Vec<u8>, String> {
    if let Some(b64) = headers
        .get(AIFINA_META_JCS_B64_HEADER)
        .and_then(|v| v.to_str().ok())
    {
        return BASE64_STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("invalid base64 in {AIFINA_META_JCS_B64_HEADER}: {e}"));
    }
    if let Some(raw_spec) = headers
        .get(AIFINA_XLSX_SPEC_HEADER)
        .and_then(|v| v.to_str().ok())
    {
        return Ok(raw_spec.as_bytes().to_vec());
    }
    Ok(Vec::new())
}

fn attach_sandbox_mode_header(resp: &mut Response, mode: &str) {
    if let Ok(val) = HeaderValue::from_str(mode) {
        resp.headers_mut()
            .insert(HeaderName::from_static(AIFINA_SANDBOX_MODE_HEADER), val);
    }
}

async fn healthz() -> Response {
    ok_json_response(&serde_json::json!({
        "service": "aifina-sidecar",
        "status": "ok",
    }))
}

async fn readyz(State(state): State<SidecarState>) -> Response {
    let status = if state.preflight.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let payload =
        serde_jcs::to_string(state.preflight.as_ref()).unwrap_or_else(|_| "{}".to_owned());
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        payload,
    )
        .into_response()
}

// ============================================================================
// 1. POST /v1/render/typst-pdfa (JSON or raw binary embedded XML + meta header)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarRenderTypstRequest {
    #[serde(default = "default_doc_id")]
    doc_id: String,
    #[serde(default = "default_revision")]
    revision: u64,
    #[serde(default)]
    doc_kind: Option<DocKind>,
    #[serde(default)]
    stamp_mode: Option<StampMode>,
    #[serde(default)]
    template_id: Option<String>,
    #[serde(default)]
    main_typ: Option<String>,
    #[serde(default)]
    virtual_files_hex: BTreeMap<String, String>,
    #[serde(default)]
    inputs_jcs: String,
    #[serde(default)]
    embedded_xml_hex: Option<String>,
    #[serde(default)]
    embedded_xml_filename: Option<String>,
    #[serde(default = "default_pdfa_profile")]
    pdfa_profile: u8,
}

fn default_doc_id() -> String {
    "aifina-doc".to_owned()
}

const fn default_revision() -> u64 {
    1
}

const fn default_pdfa_profile() -> u8 {
    2
}

async fn handle_render_typst_pdfa(headers: HeaderMap, body: Bytes) -> Response {
    let (req, raw_embedded_xml) = if is_framed_binary_content_type(&headers) {
        let (meta, blob) = match decode_framed_body(&body) {
            Ok(pair) => pair,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid framed Typst body",
                    &e,
                    None,
                );
            }
        };
        let parsed: SidecarRenderTypstRequest = match serde_json::from_slice(&meta) {
            Ok(r) => r,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid Typst meta JCS",
                    &e.to_string(),
                    None,
                );
            }
        };
        let xml_opt = (!blob.is_empty()).then_some(blob);
        (parsed, xml_opt)
    } else if is_raw_binary_content_type(&headers) {
        let meta = match decode_meta_header_jcs(&headers) {
            Ok(m) => m,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid meta header",
                    &e,
                    None,
                );
            }
        };
        let parsed: SidecarRenderTypstRequest = match serde_json::from_slice(&meta) {
            Ok(r) => r,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid Typst meta JCS",
                    &e.to_string(),
                    None,
                );
            }
        };
        let xml_opt = (!body.is_empty()).then(|| body.to_vec());
        (parsed, xml_opt)
    } else {
        let parsed: SidecarRenderTypstRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid Typst JSON request",
                    &e.to_string(),
                    None,
                );
            }
        };
        (parsed, None)
    };

    let profile = match PdfaProfile::from_ffi_u8(req.pdfa_profile) {
        Ok(p) => p,
        Err(_) => {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                aifina_render::AIFINA_RS_ERR_PDFA_CONFORMANCE_FAILED,
                "urn:aifina:error:pdfa-profile",
                "Invalid PDF/A profile",
                "pdfa_profile must be 2 (PDF/A-2u) or 3 (PDF/A-3u)",
                None,
            );
        }
    };

    if let Some(tid) = req.template_id.as_deref()
        && (tid.contains("@preview") || tid.contains(".."))
    {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            aifina_render::AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
            "urn:aifina:error:typst-sandbox",
            "Typst sandbox violation",
            &format!("forbidden sandbox template_id '{tid}'"),
            None,
        );
    }

    // M10: Never fabricate a synthetic fallback template! Explicit `.atcp` `main_typ` is mandatory.
    let main_typ = match req.main_typ {
        Some(m) if !m.trim().is_empty() => m,
        _ => {
            let tid = req.template_id.as_deref().unwrap_or("<missing>");
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                aifina_render::AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
                "urn:aifina:error:typst-template-missing",
                "Typst template missing",
                &format!(
                    "template '{tid}' not found in .atcp template bundle: explicit main_typ source is required (synthetic fallback templates are forbidden)"
                ),
                None,
            );
        }
    };

    let mut virtual_files = BTreeMap::new();
    for (k, v_hex) in req.virtual_files_hex {
        match hex::decode(&v_hex) {
            Ok(bytes) => {
                virtual_files.insert(k, bytes);
            }
            Err(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid hex",
                    "invalid hex in virtual_files_hex",
                    None,
                );
            }
        }
    }

    let xml_filename = req
        .embedded_xml_filename
        .unwrap_or_else(|| "ON_NSCHFDOPPR_5_03.xml".to_owned());
    let embedded_xml = if let Some(raw_bytes) = raw_embedded_xml {
        Some(EmbeddedXmlAttachment {
            filename: xml_filename,
            bytes: raw_bytes,
        })
    } else {
        match req.embedded_xml_hex {
            Some(h) if !h.is_empty() => match hex::decode(&h) {
                Ok(bytes) => Some(EmbeddedXmlAttachment {
                    filename: xml_filename,
                    bytes,
                }),
                Err(_) => {
                    return error_problem_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        AIFINA_RS_ERR_INVALID_JCS_INPUT,
                        "urn:aifina:error:invalid-input",
                        "Invalid hex",
                        "invalid hex in embedded_xml_hex",
                        None,
                    );
                }
            },
            _ => None,
        }
    };

    let render_req = RenderTypstPdfaRequest {
        doc_id: req.doc_id,
        revision: req.revision,
        doc_kind: req.doc_kind.unwrap_or(DocKind::Osv),
        stamp_mode: req.stamp_mode.unwrap_or(StampMode::None),
        profile,
        template_bundle: TypstTemplateBundle {
            main_typ,
            virtual_files,
            custom_fonts: None,
        },
        inputs_jcs: req.inputs_jcs.into_bytes(),
        embedded_xml_win1251: embedded_xml,
    };

    match compile_pdfa(&render_req) {
        Ok(artifact) => {
            let sha256_hex = hex::encode(Sha256::digest(&artifact.pdf_bytes));
            ok_json_response(&serde_json::json!({
                "blake3_hex": artifact.blake3_hex,
                "deterministic_ident_hex": artifact.deterministic_ident_hex,
                "elapsed_micros": artifact.elapsed_micros,
                "page_count": artifact.page_count,
                "pdf_bytes_hex": hex::encode(&artifact.pdf_bytes),
                "profile": artifact.profile.label(),
                "sha256_hex": sha256_hex,
            }))
        }
        Err(err) => {
            let code = err.ffi_status_code();
            error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:render-typst",
                "Typst Render Failed",
                &err.to_string(),
                None,
            )
        }
    }
}

// ============================================================================
// 2. POST /v1/render/xlsx-stream (True O(1) Streaming NDJSON -> ZIP64 XLSX, M12)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarXlsxStreamRequest {
    spec: WorkbookSpec,
    batches_ndjson: Vec<String>,
}

struct XlsxWriterAbortGuard(Option<AifinaRsXlsxWriter>);

impl Drop for XlsxWriterAbortGuard {
    fn drop(&mut self) {
        if let Some(writer) = self.0.take() {
            writer.abort();
        }
    }
}

async fn handle_render_xlsx_stream(req: Request) -> Response {
    let content_type_lower = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase);

    if content_type_lower
        .as_deref()
        .is_some_and(|ct| ct.starts_with(AIFINA_XLSX_FRAMED_STREAM_CONTENT_TYPE))
    {
        return handle_render_xlsx_stream_framed(req).await;
    }

    if content_type_lower
        .as_deref()
        .is_some_and(|ct| ct.starts_with("application/x-ndjson"))
    {
        return handle_render_xlsx_stream_ndjson(req).await;
    }

    // Legacy JSON body mode (bounded small payloads).
    let body_bytes = match axum::body::to_bytes(req.into_body(), MAX_SIDECAR_BODY_BYTES).await {
        Ok(b) => b,
        Err(err) => {
            return error_problem_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:body-limit",
                "Body read failed",
                &err.to_string(),
                None,
            );
        }
    };
    let parsed: SidecarXlsxStreamRequest = match serde_json::from_slice(&body_bytes) {
        Ok(r) => r,
        Err(err) => {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Invalid XLSX JSON request",
                &err.to_string(),
                None,
            );
        }
    };

    let spec_bytes = match serde_jcs::to_string(&parsed.spec) {
        Ok(s) => s.into_bytes(),
        Err(err) => {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Invalid workbook spec",
                &err.to_string(),
                None,
            );
        }
    };

    let (mut writer, mut archive) = match AifinaRsXlsxWriter::begin(&spec_bytes, None) {
        Ok(pair) => pair,
        Err(err) => {
            let code = err.ffi_status_code();
            return error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:xlsx-stream",
                "XLSX Begin Failed",
                &err.to_string(),
                None,
            );
        }
    };

    for batch in &parsed.batches_ndjson {
        match writer.push_batch(batch.as_bytes()) {
            Ok(mut chunk) => archive.append(&mut chunk),
            Err(err) => {
                let code = err.ffi_status_code();
                writer.abort();
                return error_problem_response(
                    http_status_for_aifina_code(code),
                    code,
                    "urn:aifina:error:xlsx-stream",
                    "XLSX Push Batch Failed",
                    &err.to_string(),
                    None,
                );
            }
        }
    }

    match writer.finish() {
        Ok((mut tail, stats)) => {
            archive.append(&mut tail);
            let blake3_hex = blake3::hash(&archive).to_hex().to_string();
            ok_json_response(&serde_json::json!({
                "blake3_hex": blake3_hex,
                "stats": stats,
                "xlsx_bytes_hex": hex::encode(&archive),
            }))
        }
        Err(err) => {
            let code = err.ffi_status_code();
            error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:xlsx-stream",
                "XLSX Finish Failed",
                &err.to_string(),
                None,
            )
        }
    }
}

async fn handle_render_xlsx_stream_framed(req: Request) -> Response {
    let mut in_stream = req.into_body().into_data_stream();
    let mut prefix = Vec::<u8>::new();
    let mut expected_spec_len: Option<usize> = None;

    while expected_spec_len.is_none_or(|len| prefix.len() < 4 + len) {
        let Some(chunk_res) = in_stream.next().await else {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Truncated framed XLSX stream",
                "framed XLSX stream ended before workbook spec prefix was complete",
                None,
            );
        };
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(err) => {
                return error_problem_response(
                    StatusCode::BAD_REQUEST,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:stream-read",
                    "XLSX stream read error",
                    &err.to_string(),
                    None,
                );
            }
        };

        if expected_spec_len.is_none() {
            let need = 4usize.saturating_sub(prefix.len());
            let take = need.min(chunk.len());
            prefix.extend_from_slice(&chunk[..take]);
            if prefix.len() == 4 {
                let spec_len =
                    u32::from_le_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
                if spec_len == 0 || spec_len > MAX_XLSX_SPEC_BYTES {
                    return error_problem_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        AIFINA_RS_ERR_INVALID_JCS_INPUT,
                        "urn:aifina:error:invalid-input",
                        "Invalid framed workbook spec length",
                        &format!(
                            "framed XLSX spec length {spec_len} must be in 1..={MAX_XLSX_SPEC_BYTES}"
                        ),
                        None,
                    );
                }
                expected_spec_len = Some(spec_len);
                prefix.extend_from_slice(&chunk[take..]);
            }
        } else {
            prefix.extend_from_slice(&chunk);
        }

        if let Some(spec_len) = expected_spec_len {
            let total_prefix_limit = 4 + spec_len + MAX_BATCH_BYTES;
            if prefix.len() > total_prefix_limit {
                // Only reject early if the extra remainder after spec_bytes already exceeds
                // MAX_BATCH_BYTES without containing a newline.
                let extra = &prefix[4 + spec_len..];
                if !extra.contains(&b'\n') {
                    return error_problem_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        aifina_render::AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED,
                        "urn:aifina:error:xlsx-limit",
                        "XLSX line limit exceeded",
                        &format!(
                            "unterminated NDJSON line exceeded MAX_BATCH_BYTES ({MAX_BATCH_BYTES}) before newline"
                        ),
                        None,
                    );
                }
            }
        }
    }

    let Some(spec_len) = expected_spec_len else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Missing workbook spec prefix",
            "framed XLSX stream missing workbook spec",
            None,
        );
    };
    let spec_bytes = prefix[4..4 + spec_len].to_vec();
    let initial_remainder = prefix[4 + spec_len..].to_vec();

    start_bounded_xlsx_stream_response(&spec_bytes, initial_remainder, in_stream)
}

async fn handle_render_xlsx_stream_ndjson(req: Request) -> Response {
    let spec_bytes = match decode_meta_header_jcs(req.headers()) {
        Ok(b) if !b.is_empty() => b,
        Ok(_) => {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Missing workbook spec header",
                "streaming XLSX requires x-aifina-meta-jcs-b64 or x-aifina-xlsx-spec header",
                None,
            );
        }
        Err(e) => {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Invalid workbook spec header",
                &e,
                None,
            );
        }
    };

    let in_stream = req.into_body().into_data_stream();
    start_bounded_xlsx_stream_response(&spec_bytes, Vec::new(), in_stream)
}

/// Processes a single incoming NDJSON byte slice with strict `O(1)` memory bounds (`#7`):
/// - Enforces `MAX_BATCH_BYTES` on `line_carry` BEFORE appending bytes and BEFORE seeing `\n`.
/// - Never copies a full chunk into `line_carry` ahead of scanning for `\n`.
/// - Rejects any single line exceeding `MAX_BATCH_BYTES` even when `pending_batch` is empty.
///
/// Returns `true` to continue streaming or `false` if downstream disconnected or errored.
async fn process_bounded_ndjson_slice(
    guard: &mut XlsxWriterAbortGuard,
    pending_batch: &mut Vec<u8>,
    pending_rows: &mut usize,
    line_carry: &mut Vec<u8>,
    mut slice: &[u8],
    tx: &mpsc::Sender<Result<Bytes, std::io::Error>>,
) -> bool {
    while !slice.is_empty() {
        if let Some(nl_idx) = slice.iter().position(|&b| b == b'\n') {
            let segment = &slice[..=nl_idx];
            slice = &slice[nl_idx + 1..];

            let total_line_len = line_carry.len().saturating_add(segment.len());
            if total_line_len > MAX_BATCH_BYTES {
                let _ = tx
                    .send(Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "NDJSON line length {total_line_len} bytes exceeds MAX_BATCH_BYTES ({MAX_BATCH_BYTES})"
                        ),
                    )))
                    .await;
                return false;
            }

            let line: &[u8] = if line_carry.is_empty() {
                segment
            } else {
                line_carry.extend_from_slice(segment);
                line_carry.as_slice()
            };

            if !line.iter().all(u8::is_ascii_whitespace) {
                if !pending_batch.is_empty()
                    && (*pending_rows >= MAX_BATCH_ROWS
                        || pending_batch.len().saturating_add(line.len()) > MAX_BATCH_BYTES)
                    && let Some(ref mut w) = guard.0
                {
                    match w.push_batch(pending_batch) {
                        Ok(zip_chunk) => {
                            pending_batch.clear();
                            *pending_rows = 0;
                            if !zip_chunk.is_empty()
                                && tx.send(Ok(Bytes::from(zip_chunk))).await.is_err()
                            {
                                return false;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                            return false;
                        }
                    }
                }
                pending_batch.extend_from_slice(line);
                *pending_rows += 1;
            }
            line_carry.clear();
        } else {
            // No newline in remaining slice: strictly bound `line_carry` BEFORE appending!
            let next_len = line_carry.len().saturating_add(slice.len());
            if next_len > MAX_BATCH_BYTES {
                let _ = tx
                    .send(Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "unterminated NDJSON line exceeded MAX_BATCH_BYTES ({MAX_BATCH_BYTES}) before newline"
                        ),
                    )))
                    .await;
                return false;
            }
            line_carry.extend_from_slice(slice);
            break;
        }
    }
    true
}

fn start_bounded_xlsx_stream_response(
    spec_bytes: &[u8],
    initial_remainder: Vec<u8>,
    mut in_stream: axum::body::BodyDataStream,
) -> Response {
    let (writer, initial_chunk) = match AifinaRsXlsxWriter::begin(spec_bytes, None) {
        Ok(pair) => pair,
        Err(err) => {
            let code = err.ffi_status_code();
            return error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:xlsx-stream",
                "XLSX Begin Failed",
                &err.to_string(),
                None,
            );
        }
    };

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);

    tokio::spawn(async move {
        let mut guard = XlsxWriterAbortGuard(Some(writer));
        if !initial_chunk.is_empty() && tx.send(Ok(Bytes::from(initial_chunk))).await.is_err() {
            return;
        }

        let mut pending_batch = Vec::<u8>::with_capacity(64 * 1024);
        let mut pending_rows = 0usize;
        let mut line_carry = Vec::<u8>::new();

        if !initial_remainder.is_empty()
            && !process_bounded_ndjson_slice(
                &mut guard,
                &mut pending_batch,
                &mut pending_rows,
                &mut line_carry,
                &initial_remainder,
                &tx,
            )
            .await
        {
            return;
        }

        loop {
            let next_chunk = tokio::select! {
                biased;
                () = tx.closed() => return,
                item = in_stream.next() => item,
            };
            let Some(chunk_res) = next_chunk else {
                break;
            };
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(err) => {
                    let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                    return;
                }
            };
            if !process_bounded_ndjson_slice(
                &mut guard,
                &mut pending_batch,
                &mut pending_rows,
                &mut line_carry,
                &chunk,
                &tx,
            )
            .await
            {
                return;
            }
        }

        // Flush any trailing line without final newline (already guaranteed <= MAX_BATCH_BYTES).
        if !line_carry.iter().all(u8::is_ascii_whitespace) {
            if !pending_batch.is_empty()
                && (pending_rows >= MAX_BATCH_ROWS
                    || pending_batch.len().saturating_add(line_carry.len()) > MAX_BATCH_BYTES)
                && let Some(ref mut w) = guard.0
            {
                match w.push_batch(&pending_batch) {
                    Ok(zip_chunk) => {
                        pending_batch.clear();
                        if !zip_chunk.is_empty()
                            && tx.send(Ok(Bytes::from(zip_chunk))).await.is_err()
                        {
                            return;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                        return;
                    }
                }
            }
            pending_batch.extend_from_slice(&line_carry);
        }

        if !pending_batch.is_empty()
            && let Some(ref mut w) = guard.0
        {
            match w.push_batch(&pending_batch) {
                Ok(zip_chunk) => {
                    if !zip_chunk.is_empty() && tx.send(Ok(Bytes::from(zip_chunk))).await.is_err() {
                        return;
                    }
                }
                Err(err) => {
                    let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                    return;
                }
            }
        }

        if let Some(w) = guard.0.take() {
            match w.finish() {
                Ok((tail, _stats)) => {
                    if !tail.is_empty() {
                        let _ = tx.send(Ok(Bytes::from(tail))).await;
                    }
                }
                Err(err) => {
                    let _ = tx.send(Err(std::io::Error::other(err.to_string()))).await;
                }
            }
        }
    });

    let out_stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        )
        .header(AIFINA_STATUS_HEADER, AIFINA_RS_OK.to_string())
        .body(Body::from_stream(out_stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    let _ = resp.headers_mut();
    resp
}

// ============================================================================
// 3. POST /v1/xml/parse-calamine (ALWAYS isolated in OS sandbox worker, B1)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarCalamineRequest {
    workbook_bytes_hex: String,
    #[serde(default)]
    options: CalamineParseOptions,
}

async fn handle_parse_calamine(
    State(state): State<SidecarState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (meta_jcs, wb) = if is_framed_binary_content_type(&headers) {
        match decode_framed_body(&body) {
            Ok(pair) => pair,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid framed calamine body",
                    &e,
                    None,
                );
            }
        }
    } else if is_raw_binary_content_type(&headers) {
        let meta = match decode_meta_header_jcs(&headers) {
            Ok(m) => m,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid meta header",
                    &e,
                    None,
                );
            }
        };
        (meta, body.to_vec())
    } else {
        let req: SidecarCalamineRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(err) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid JSON",
                    &err.to_string(),
                    None,
                );
            }
        };
        let wb = match hex::decode(&req.workbook_bytes_hex) {
            Ok(b) => b,
            Err(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid hex",
                    "invalid hex in workbook_bytes_hex",
                    None,
                );
            }
        };
        let meta = serde_jcs::to_string(&req.options)
            .unwrap_or_else(|_| "{}".to_owned())
            .into_bytes();
        (meta, wb)
    };

    let worker_bin = state.worker_bin.as_deref().cloned();
    let res = tokio::task::spawn_blocking(move || {
        run_isolated_parser_worker(worker_bin.as_deref(), "parse-calamine", &meta_jcs, &wb)
    })
    .await;

    match res {
        Ok(Ok(exec)) => {
            if exec.envelope.status_code == AIFINA_RS_OK {
                let mut resp = ok_json_response(&exec.envelope.body_json);
                attach_sandbox_mode_header(&mut resp, exec.sandbox_mode);
                resp
            } else {
                let code = exec.envelope.status_code;
                let msg = exec
                    .envelope
                    .error
                    .unwrap_or_else(|| "Calamine parse failed".to_owned());
                let mut resp = error_problem_response(
                    http_status_for_aifina_code(code),
                    code,
                    "urn:aifina:error:calamine-parse",
                    "Calamine Parse Failed",
                    &msg,
                    None,
                );
                attach_sandbox_mode_header(&mut resp, exec.sandbox_mode);
                resp
            }
        }
        Ok(Err(err)) => error_problem_response(
            StatusCode::SERVICE_UNAVAILABLE,
            AIFINA_RS_ERR_STORAGE_IO,
            "urn:aifina:error:sandbox-worker",
            "Isolated Parser Sandbox Failed",
            &err.to_string(),
            None,
        ),
        Err(join_err) => error_problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AIFINA_RS_ERR_PANIC_CAUGHT,
            "urn:aifina:error:worker-join",
            "Worker Task Failed",
            &join_err.to_string(),
            None,
        ),
    }
}

// ============================================================================
// 4. POST /v1/xml/validate-xsd (ALWAYS isolated in OS sandbox worker, B1 + M9)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarValidateXmlRequest {
    xml_bytes_hex: String,
    #[serde(default)]
    xsd_catalog_pack_hex: String,
    #[serde(default)]
    schema_id: Option<String>,
    #[serde(default)]
    expected_encoding: Option<String>,
}

async fn handle_validate_xml_xsd(
    State(state): State<SidecarState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (pack_bytes, xml) = if is_framed_binary_content_type(&headers) {
        match decode_framed_body(&body) {
            Ok(pair) => pair,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid framed XML validation body",
                    &e,
                    None,
                );
            }
        }
    } else if is_raw_binary_content_type(&headers) {
        let meta = match decode_meta_header_jcs(&headers) {
            Ok(m) => m,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid meta header",
                    &e,
                    None,
                );
            }
        };
        (meta, body.to_vec())
    } else {
        let req: SidecarValidateXmlRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(err) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid JSON",
                    &err.to_string(),
                    None,
                );
            }
        };
        let xml = match hex::decode(&req.xml_bytes_hex) {
            Ok(b) => b,
            Err(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid hex",
                    "invalid hex in xml_bytes_hex",
                    None,
                );
            }
        };
        let raw_pack = match hex::decode(&req.xsd_catalog_pack_hex) {
            Ok(b) => b,
            Err(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid hex",
                    "invalid hex in xsd_catalog_pack_hex",
                    None,
                );
            }
        };

        let effective_pack = if req.schema_id.is_some() || req.expected_encoding.is_some() {
            let cp_val: serde_json::Value = if raw_pack.is_empty() {
                serde_json::Value::Null
            } else if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw_pack) {
                v
            } else {
                serde_json::Value::String(String::from_utf8_lossy(&raw_pack).into_owned())
            };
            serde_jcs::to_string(&serde_json::json!({
                "catalog_pack": cp_val,
                "expected_encoding": req.expected_encoding,
                "schema_id": req.schema_id,
            }))
            .unwrap_or_else(|_| "{}".to_owned())
            .into_bytes()
        } else {
            raw_pack
        };
        (effective_pack, xml)
    };

    let worker_bin = state.worker_bin.as_deref().cloned();
    let res = tokio::task::spawn_blocking(move || {
        run_isolated_parser_worker(worker_bin.as_deref(), "validate-xml-xsd", &pack_bytes, &xml)
    })
    .await;

    match res {
        Ok(Ok(exec)) => {
            let code = exec.envelope.status_code;
            if code == AIFINA_RS_OK
                || (code == aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
                    && exec.envelope.body_json.get("valid").is_some())
            {
                let payload = serde_jcs::to_string(&exec.envelope.body_json)
                    .unwrap_or_else(|_| "{}".to_owned());
                let mut resp = (
                    http_status_for_aifina_code(code),
                    [(header::CONTENT_TYPE, "application/json")],
                    payload,
                )
                    .into_response();
                if let Ok(hdr_val) = HeaderValue::from_str(&code.to_string()) {
                    resp.headers_mut()
                        .insert(HeaderName::from_static(AIFINA_STATUS_HEADER), hdr_val);
                }
                attach_sandbox_mode_header(&mut resp, exec.sandbox_mode);
                resp
            } else {
                let msg = exec
                    .envelope
                    .error
                    .unwrap_or_else(|| "XML/XSD validation failed".to_owned());
                let mut resp = error_problem_response(
                    http_status_for_aifina_code(code),
                    code,
                    "urn:aifina:error:xml-xsd",
                    "XML/XSD Validation Failed",
                    &msg,
                    None,
                );
                attach_sandbox_mode_header(&mut resp, exec.sandbox_mode);
                resp
            }
        }
        Ok(Err(err)) => error_problem_response(
            StatusCode::SERVICE_UNAVAILABLE,
            AIFINA_RS_ERR_STORAGE_IO,
            "urn:aifina:error:sandbox-worker",
            "Isolated XML Sandbox Failed",
            &err.to_string(),
            None,
        ),
        Err(join_err) => error_problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AIFINA_RS_ERR_PANIC_CAUGHT,
            "urn:aifina:error:worker-join",
            "Worker Task Failed",
            &join_err.to_string(),
            None,
        ),
    }
}

// ============================================================================
// 5. POST /v1/xml/unpack-1c (ALWAYS isolated in OS sandbox worker, B1 + M11 + M12)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarUnpack1cRequest {
    format: String,
    container_bytes_hex: String,
    #[serde(default = "default_max_expansion_ratio")]
    max_expansion_ratio: u64,
}

const fn default_max_expansion_ratio() -> u64 {
    50
}

async fn handle_unpack_1c(
    State(state): State<SidecarState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (meta_jcs, blob) = if is_framed_binary_content_type(&headers) {
        match decode_framed_body(&body) {
            Ok((m, b)) if !m.is_empty() => (m, b),
            Ok(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Missing framed metadata",
                    "framed unpack-1c body requires non-empty metadata frame",
                    None,
                );
            }
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid framed unpack-1c body",
                    &e,
                    None,
                );
            }
        }
    } else if is_raw_binary_content_type(&headers) {
        let meta = match decode_meta_header_jcs(&headers) {
            Ok(m) if !m.is_empty() => m,
            Ok(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Missing meta header",
                    "raw binary unpack-1c requires x-aifina-meta-jcs-b64 header",
                    None,
                );
            }
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid meta header",
                    &e,
                    None,
                );
            }
        };
        (meta, body.to_vec())
    } else {
        let req: SidecarUnpack1cRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(err) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid JSON",
                    &err.to_string(),
                    None,
                );
            }
        };
        let blob = match hex::decode(&req.container_bytes_hex) {
            Ok(b) => b,
            Err(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid hex",
                    "invalid hex in container_bytes_hex",
                    None,
                );
            }
        };
        let meta = serde_jcs::to_string(&serde_json::json!({
            "format": req.format,
            "max_expansion_ratio": req.max_expansion_ratio,
        }))
        .unwrap_or_else(|_| "{}".to_owned())
        .into_bytes();
        (meta, blob)
    };

    let worker_bin = state.worker_bin.as_deref().cloned();
    let res = tokio::task::spawn_blocking(move || {
        run_isolated_parser_worker(worker_bin.as_deref(), "unpack-1c", &meta_jcs, &blob)
    })
    .await;

    match res {
        Ok(Ok(exec)) => {
            if exec.envelope.status_code == AIFINA_RS_OK {
                let mut resp = ok_json_response(&exec.envelope.body_json);
                attach_sandbox_mode_header(&mut resp, exec.sandbox_mode);
                resp
            } else {
                let code = exec.envelope.status_code;
                let msg = exec
                    .envelope
                    .error
                    .unwrap_or_else(|| "Unpack 1C failed".to_owned());
                let mut resp = error_problem_response(
                    http_status_for_aifina_code(code),
                    code,
                    "urn:aifina:error:unpack-1c",
                    "Unpack 1C Failed",
                    &msg,
                    None,
                );
                attach_sandbox_mode_header(&mut resp, exec.sandbox_mode);
                resp
            }
        }
        Ok(Err(err)) => error_problem_response(
            StatusCode::SERVICE_UNAVAILABLE,
            AIFINA_RS_ERR_STORAGE_IO,
            "urn:aifina:error:sandbox-worker",
            "Isolated Unpack Sandbox Failed",
            &err.to_string(),
            None,
        ),
        Err(join_err) => error_problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AIFINA_RS_ERR_PANIC_CAUGHT,
            "urn:aifina:error:worker-join",
            "Worker Task Failed",
            &join_err.to_string(),
            None,
        ),
    }
}

// ============================================================================
// 6. POST /v1/crypto/cades-enhance
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarCadesEnhanceRequest {
    content_bytes_hex: String,
    cades_bes_der_hex: String,
    tsp_ocsp_bundle: TspOcspEvidenceBundle,
    #[serde(default = "default_cades_profile")]
    target_profile: u8,
}

const fn default_cades_profile() -> u8 {
    1
}

async fn handle_cades_enhance(Json(req): Json<SidecarCadesEnhanceRequest>) -> Response {
    let Ok(content) = hex::decode(&req.content_bytes_hex) else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid hex",
            "invalid hex in content_bytes_hex",
            None,
        );
    };
    let Ok(bes) = hex::decode(&req.cades_bes_der_hex) else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid hex",
            "invalid hex in cades_bes_der_hex",
            None,
        );
    };
    let profile = match CadesTargetProfile::from_u8(req.target_profile) {
        Ok(p) => p,
        Err(err) => {
            let code = err.ffi_status_code();
            return error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:cades",
                "Invalid CAdES Profile",
                &err.to_string(),
                None,
            );
        }
    };

    match enhance_cades(&content, &bes, &req.tsp_ocsp_bundle, profile) {
        Ok(res) => ok_json_response(&serde_json::json!({
            "audit": res.audit,
            "enhanced_cades_der_hex": hex::encode(&res.enhanced_cades_der),
        })),
        Err(err) => {
            let code = err.ffi_status_code();
            error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:cades",
                "CAdES Enhance Failed",
                &err.to_string(),
                None,
            )
        }
    }
}

// ============================================================================
// 7. POST /v1/crypto/mchd-validate
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarMchdDelegationLinkHex {
    xml_bytes_hex: String,
    detached_sig_der_hex: String,
    #[serde(default)]
    notarized: bool,
    #[serde(default)]
    cprr_evidence: Option<CprrStatusEvidence>,
}

#[derive(Debug, Deserialize)]
struct SidecarMchdValidateRequest {
    mchd_xml_bytes_hex: String,
    mchd_detached_sig_der_hex: String,
    trusted_roots_der_hex: Vec<String>,
    #[serde(default)]
    intermediates_der_hex: Vec<String>,
    signer_inn_fl: String,
    signer_snils: String,
    t_precheck_utc_iso: String,
    t_tsp_utc_iso: String,
    required_authority_code: String,
    #[serde(default)]
    deal_amount_minor_i64: Option<i64>,
    cprr_evidence: CprrStatusEvidence,
    #[serde(default)]
    delegation_chain: Vec<SidecarMchdDelegationLinkHex>,
}

async fn handle_mchd_validate(Json(req): Json<SidecarMchdValidateRequest>) -> Response {
    let Ok(mchd_xml_bytes) = hex::decode(&req.mchd_xml_bytes_hex) else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid hex",
            "invalid hex in mchd_xml_bytes_hex",
            None,
        );
    };
    let Ok(mchd_detached_sig_der) = hex::decode(&req.mchd_detached_sig_der_hex) else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid hex",
            "invalid hex in mchd_detached_sig_der_hex",
            None,
        );
    };
    let Ok(trusted_roots_der) = req
        .trusted_roots_der_hex
        .iter()
        .map(hex::decode)
        .collect::<Result<Vec<_>, _>>()
    else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid hex",
            "invalid hex in trusted_roots_der_hex",
            None,
        );
    };
    let Ok(intermediates_der) = req
        .intermediates_der_hex
        .iter()
        .map(hex::decode)
        .collect::<Result<Vec<_>, _>>()
    else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid hex",
            "invalid hex in intermediates_der_hex",
            None,
        );
    };

    let mut delegation_chain = Vec::with_capacity(req.delegation_chain.len());
    for link in &req.delegation_chain {
        let Ok(xml_bytes) = hex::decode(&link.xml_bytes_hex) else {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Invalid hex",
                "invalid hex in delegation_chain.xml_bytes_hex",
                None,
            );
        };
        let Ok(detached_sig_der) = hex::decode(&link.detached_sig_der_hex) else {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Invalid hex",
                "invalid hex in delegation_chain.detached_sig_der_hex",
                None,
            );
        };
        delegation_chain.push(MchdDelegationLink {
            xml_bytes,
            detached_sig_der,
            notarized: link.notarized,
            cprr_evidence: link.cprr_evidence.clone(),
        });
    }

    let mchd_req = MchdValidationRequest {
        mchd_xml_bytes,
        mchd_detached_sig_der,
        trusted_roots_der,
        intermediates_der,
        signer_inn_fl: req.signer_inn_fl,
        signer_snils: req.signer_snils,
        t_precheck_utc_iso: req.t_precheck_utc_iso,
        t_tsp_utc_iso: req.t_tsp_utc_iso,
        required_authority_code: req.required_authority_code,
        deal_amount_minor_i64: req.deal_amount_minor_i64,
        cprr_evidence: req.cprr_evidence,
        delegation_chain,
    };

    match validate_mchd_003(&mchd_req) {
        Ok(verdict) => {
            let code = if verdict.verdict == MchdVerdictKind::Valid {
                AIFINA_RS_OK
            } else {
                AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED
            };
            let payload = serde_jcs::to_string(&verdict).unwrap_or_else(|_| "{}".to_owned());
            let mut resp = (
                http_status_for_aifina_code(code),
                [(header::CONTENT_TYPE, "application/json")],
                payload,
            )
                .into_response();
            if let Ok(hdr_val) = HeaderValue::from_str(&code.to_string()) {
                resp.headers_mut()
                    .insert(HeaderName::from_static(AIFINA_STATUS_HEADER), hdr_val);
            }
            resp
        }
        Err(err) => {
            let code = err.ffi_status_code();
            error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:mchd",
                "MChD 003 Validation Failed",
                &err.to_string(),
                None,
            )
        }
    }
}

// ============================================================================
// 8. POST /v1/wasm/run-hook & POST /v1/wasm/kill-switch (M3 KillSwitch wired!)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarWasmRunRequest {
    #[serde(default)]
    wasm_bytes_hex: String,
    entrypoint_name: String,
    #[serde(default)]
    input_jcs: String,
    #[serde(default)]
    max_fuel: u64,
    #[serde(default)]
    max_memory_mib: u32,
    #[serde(default)]
    timeout_ms: u32,
}

#[derive(Debug, Deserialize)]
struct SidecarKillSwitchRequest {
    action: String,
}

async fn handle_wasm_kill_switch(
    State(state): State<SidecarState>,
    Json(req): Json<SidecarKillSwitchRequest>,
) -> Response {
    match req.action.as_str() {
        "trigger" => {
            state.wasm_kill_switch.trigger();
            ok_json_response(&serde_json::json!({ "triggered": true }))
        }
        "reset" => {
            state.wasm_kill_switch.reset();
            ok_json_response(&serde_json::json!({ "triggered": false }))
        }
        other => error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid kill-switch action",
            &format!("unsupported action '{other}'; expected 'trigger' or 'reset'"),
            None,
        ),
    }
}

async fn handle_wasm_run_hook(
    State(state): State<SidecarState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (req, wasm) = if is_framed_binary_content_type(&headers) {
        let (meta, blob) = match decode_framed_body(&body) {
            Ok(pair) => pair,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid framed WASM body",
                    &e,
                    None,
                );
            }
        };
        let parsed: SidecarWasmRunRequest = match serde_json::from_slice(&meta) {
            Ok(r) => r,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid WASM meta JCS",
                    &e.to_string(),
                    None,
                );
            }
        };
        (parsed, blob)
    } else if is_raw_binary_content_type(&headers) {
        let meta = match decode_meta_header_jcs(&headers) {
            Ok(m) => m,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid meta header",
                    &e,
                    None,
                );
            }
        };
        let parsed: SidecarWasmRunRequest = match serde_json::from_slice(&meta) {
            Ok(r) => r,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid WASM meta JCS",
                    &e.to_string(),
                    None,
                );
            }
        };
        (parsed, body.to_vec())
    } else {
        let parsed: SidecarWasmRunRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid WASM JSON request",
                    &e.to_string(),
                    None,
                );
            }
        };
        let Ok(wasm) = hex::decode(&parsed.wasm_bytes_hex) else {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Invalid hex",
                "invalid hex in wasm_bytes_hex",
                None,
            );
        };
        (parsed, wasm)
    };

    // Observe BOTH global KillSwitch AND this SidecarState's KillSwitch.
    if global_kill_switch().is_triggered() {
        return error_problem_response(
            StatusCode::SERVICE_UNAVAILABLE,
            aifina_wasm_host::AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT,
            "urn:aifina:error:wasm-hook",
            "WASM Hook Execution Interrupted",
            "execution cancelled by global KillSwitch",
            Some("INFRA_RETRYABLE"),
        );
    }

    let sandbox = Arc::clone(&state.wasm_sandbox);
    let ks = state.wasm_kill_switch.clone();
    let limits = WasmSandboxLimits::clamped(req.max_fuel, req.max_memory_mib, req.timeout_ms);
    let entrypoint = req.entrypoint_name;
    let input_bytes = req.input_jcs.into_bytes();

    let res = tokio::task::spawn_blocking(move || {
        sandbox.run_hook_with_kill_switch(&wasm, &entrypoint, &input_bytes, limits, Some(&ks))
    })
    .await;

    match res {
        Ok(Ok(out)) => ok_json_response(&out),
        Ok(Err(err)) => {
            let code = err.ffi_status_code();
            error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:wasm-hook",
                "WASM Hook Execution Failed",
                &err.to_string(),
                err.timeout_outcome(),
            )
        }
        Err(join_err) => error_problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            AIFINA_RS_ERR_PANIC_CAUGHT,
            "urn:aifina:error:worker-join",
            "WASM Task Failed",
            &join_err.to_string(),
            None,
        ),
    }
}

// ============================================================================
// 9. POST /v1/olap/query-arrow (JSON or raw binary Arrow IPC / Parquet + meta header)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarOlapQueryRequest {
    plan_jcs: String,
    #[serde(default)]
    arrow_ipc_bytes_hex: String,
}

async fn handle_olap_query_arrow(headers: HeaderMap, body: Bytes) -> Response {
    let (plan_bytes, arrow_bytes) = if is_framed_binary_content_type(&headers) {
        match decode_framed_body(&body) {
            Ok((m, b)) if !m.is_empty() => (m, b),
            Ok(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Missing framed OLAP plan",
                    "framed OLAP request requires non-empty plan JCS frame",
                    None,
                );
            }
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid framed OLAP body",
                    &e,
                    None,
                );
            }
        }
    } else if is_raw_binary_content_type(&headers) {
        let meta = match decode_meta_header_jcs(&headers) {
            Ok(m) if !m.is_empty() => m,
            Ok(_) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Missing meta header",
                    "raw binary OLAP request requires x-aifina-meta-jcs-b64 header carrying plan JCS",
                    None,
                );
            }
            Err(e) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid meta header",
                    &e,
                    None,
                );
            }
        };
        (meta, body.to_vec())
    } else {
        let req: SidecarOlapQueryRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(err) => {
                return error_problem_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    "urn:aifina:error:invalid-input",
                    "Invalid OLAP JSON",
                    &err.to_string(),
                    None,
                );
            }
        };
        let Ok(arrow_bytes) = hex::decode(&req.arrow_ipc_bytes_hex) else {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:invalid-input",
                "Invalid hex",
                "invalid hex in arrow_ipc_bytes_hex",
                None,
            );
        };
        (req.plan_jcs.into_bytes(), arrow_bytes)
    };

    match execute_olap_query(&plan_bytes, &arrow_bytes) {
        Ok(exec) => ok_json_response(&serde_json::json!({
            "output_arrow_ipc_hex": hex::encode(&exec.output_arrow_ipc),
            "result_jcs": exec.result_jcs,
            "row_count": exec.row_count,
        })),
        Err(err) => {
            let code = err.ffi_status_code();
            error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:olap-query",
                "Arrow OLAP Query Failed",
                &err.to_string(),
                None,
            )
        }
    }
}
