//! Axum 0.8 compute routes and `CatchPanicLayer` RFC 9457 panic handler (`aifina-sidecar`).
//!
//! Parity Guarantee (`ADR-002`, P1.4 §4.4):
//! Every route invokes the exact same pure library crates (`aifina-render`, `aifina-xml-xsd`,
//! `aifina-crypto-gost`, `aifina-wasm-host`, `aifina-olap`) as `aifina-ffi` and emits identical
//! `AifinaRsStatus` codes in `x-aifina-status-code` and RFC 9457 JSON error bodies.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_crypto_gost::{
    CadesTargetProfile, CprrStatusEvidence, MchdDelegationLink, MchdValidationRequest,
    MchdVerdictKind, TspOcspEvidenceBundle, enhance_cades, validate_mchd_003,
};
use aifina_olap::execute_olap_query;
use aifina_render::{
    AifinaRsXlsxWriter, DocKind, EmbeddedXmlAttachment, PdfaProfile, RenderTypstPdfaRequest,
    StampMode, TypstTemplateBundle, WorkbookSpec, compile_pdfa,
};
use aifina_wasm_host::run_wasm_hook;
use aifina_xml_xsd::{
    AfmigUnpackPolicy, CalamineParseOptions, XsdCatalogPack, XsdValidationOptions,
    inspect_enterprise_data_xml, parse_calamine_to_ndjson, parse_client_bank_1c,
    unpack_afmig_bytes, validate_xml_xsd_with_report,
};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tower_http::catch_panic::CatchPanicLayer;

use crate::bwrap_runner::{StartupPreflightReport, run_startup_preflight};

/// Canonical header carrying the exact `AifinaRsStatus` (`int32`) for 1:1 FFI parity.
pub const AIFINA_STATUS_HEADER: &str = "x-aifina-status-code";

const AIFINA_RS_OK: i32 = 0;
const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
const AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED: i32 = 42;
const AIFINA_RS_ERR_PANIC_CAUGHT: i32 = 255;

/// Shared stateless sidecar application state.
#[derive(Debug, Clone)]
pub struct SidecarState {
    /// Cached `StartupPreflightReport` computed at sidecar startup.
    pub preflight: Arc<StartupPreflightReport>,
    /// Optional Bearer auth token enforced on loopback TCP (`Windows On-Prem`).
    pub bearer_token: Option<Arc<String>>,
}

impl Default for SidecarState {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SidecarState {
    /// Builds sidecar state by running `StartupPreflight`.
    #[must_use]
    pub fn new(bearer_token: Option<String>) -> Self {
        Self {
            preflight: Arc::new(run_startup_preflight()),
            bearer_token: bearer_token.map(Arc::new),
        }
    }
}

/// Builds the complete Axum 0.8 `Router` with `CatchPanicLayer` -> RFC 9457 (`status_code = 255`).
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
        .route("/v1/olap/query-arrow", post(handle_olap_query_arrow))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_optional_bearer_auth,
        ));

    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(api_routes)
        .merge(extra)
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(CatchPanicLayer::custom(handle_caught_panic))
        .with_state(state)
}

async fn enforce_optional_bearer_auth(
    State(state): State<SidecarState>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(ref expected) = state.bearer_token {
        let provided = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "));
        if provided != Some(expected.as_str()) {
            return error_problem_response(
                StatusCode::UNAUTHORIZED,
                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                "urn:aifina:error:unauthorized",
                "Unauthorized",
                "missing or invalid Bearer token for authenticated loopback sidecar",
                None,
            );
        }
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
// 1. POST /v1/render/typst-pdfa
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

fn synthesize_builtin_typst_template(template_id: &str) -> String {
    let safe_id = template_id.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "#set page(paper: \"a4\", margin: 18mm)\n#set text(font: \"Liberation Sans\", size: 10pt)\n= AiFina Form: {safe_id}\n#for (k, v) in sys.inputs.pairs() [\n  *#k*: #v \\\n]\n"
    )
}

async fn handle_render_typst_pdfa(Json(req): Json<SidecarRenderTypstRequest>) -> Response {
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

    let main_typ = if let Some(m) = req.main_typ {
        m
    } else if let Some(tid) = req.template_id.as_deref() {
        if tid.trim().is_empty() {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                aifina_render::AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
                "urn:aifina:error:typst-compile",
                "Typst compile failed",
                "template_id must be non-empty",
                None,
            );
        }
        if tid.contains("@preview") || tid.contains("..") {
            return error_problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                aifina_render::AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
                "urn:aifina:error:typst-sandbox",
                "Typst sandbox violation",
                &format!("forbidden sandbox template_id '{tid}'"),
                None,
            );
        }
        synthesize_builtin_typst_template(tid)
    } else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid input",
            "either main_typ or template_id is required",
            None,
        );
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

    let embedded_xml = match req.embedded_xml_hex {
        Some(h) if !h.is_empty() => match hex::decode(&h) {
            Ok(bytes) => Some(EmbeddedXmlAttachment {
                filename: req
                    .embedded_xml_filename
                    .unwrap_or_else(|| "ON_NSCHFDOPPR_5_03.xml".to_owned()),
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
// 2. POST /v1/render/xlsx-stream
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarXlsxStreamRequest {
    spec: WorkbookSpec,
    batches_ndjson: Vec<String>,
}

async fn handle_render_xlsx_stream(Json(req): Json<SidecarXlsxStreamRequest>) -> Response {
    let spec_bytes = match serde_jcs::to_string(&req.spec) {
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

    for batch in &req.batches_ndjson {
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

// ============================================================================
// 3. POST /v1/xml/parse-calamine (& /v1/render/calamine-parse)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarCalamineRequest {
    workbook_bytes_hex: String,
    #[serde(default)]
    options: CalamineParseOptions,
}

async fn handle_parse_calamine(Json(req): Json<SidecarCalamineRequest>) -> Response {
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
    match parse_calamine_to_ndjson(&wb, &req.options) {
        Ok(ndjson) => ok_json_response(&serde_json::json!({
            "rows_ndjson": ndjson,
        })),
        Err(err) => {
            let code = err.ffi_status_code();
            error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:calamine-parse",
                "Calamine Parse Failed",
                &err.to_string(),
                None,
            )
        }
    }
}

// ============================================================================
// 4. POST /v1/xml/validate-xsd (& /v1/xml/validate-xml-xsd)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarValidateXmlRequest {
    xml_bytes_hex: String,
    #[serde(default)]
    xsd_catalog_pack_hex: String,
}

async fn handle_validate_xml_xsd(Json(req): Json<SidecarValidateXmlRequest>) -> Response {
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
    let pack = match hex::decode(&req.xsd_catalog_pack_hex) {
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

    let catalog = match XsdCatalogPack::from_bytes(&pack) {
        Ok(c) => c,
        Err(err) => {
            let code = err.ffi_status_code();
            return error_problem_response(
                http_status_for_aifina_code(code),
                code,
                "urn:aifina:error:xml-xsd",
                "XSD Catalog Invalid",
                &err.to_string(),
                None,
            );
        }
    };

    match validate_xml_xsd_with_report(&xml, &catalog, &XsdValidationOptions::default()) {
        Ok(report) => {
            let code = if report.valid {
                AIFINA_RS_OK
            } else {
                aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
            };
            let payload = serde_jcs::to_string(&report).unwrap_or_else(|_| "{}".to_owned());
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
                "urn:aifina:error:xml-xsd",
                "XML/XSD Validation Failed",
                &err.to_string(),
                None,
            )
        }
    }
}

// ============================================================================
// 5. POST /v1/xml/unpack-1c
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

async fn handle_unpack_1c(Json(req): Json<SidecarUnpack1cRequest>) -> Response {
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

    match req.format.as_str() {
        "afmig" => {
            let policy = AfmigUnpackPolicy {
                max_compression_ratio: req.max_expansion_ratio.clamp(1, 50),
                ..AfmigUnpackPolicy::default()
            };
            match unpack_afmig_bytes(&blob, &policy) {
                Ok(report) => ok_json_response(&serde_json::json!({
                    "detected_encoding": "utf-8",
                    "record_count": report.chunks.len(),
                    "records_jcs": serde_jcs::to_string(&report).unwrap_or_default(),
                })),
                Err(err) => {
                    let code = err.ffi_status_code();
                    error_problem_response(
                        http_status_for_aifina_code(code),
                        code,
                        "urn:aifina:error:unpack-1c",
                        "Unpack 1C Failed",
                        &err.to_string(),
                        None,
                    )
                }
            }
        }
        "enterprise_data_xml" => match inspect_enterprise_data_xml(&blob) {
            Ok(summary) => ok_json_response(&serde_json::json!({
                "detected_encoding": summary.detected_encoding,
                "record_count": summary.object_count,
                "records_jcs": serde_jcs::to_string(&summary).unwrap_or_default(),
            })),
            Err(err) => {
                let code = err.ffi_status_code();
                error_problem_response(
                    http_status_for_aifina_code(code),
                    code,
                    "urn:aifina:error:unpack-1c",
                    "Unpack 1C Failed",
                    &err.to_string(),
                    None,
                )
            }
        },
        "client_bank_exchange_103" => match parse_client_bank_1c(&blob) {
            Ok(doc) => ok_json_response(&serde_json::json!({
                "detected_encoding": doc.encoding,
                "record_count": doc.documents.len(),
                "records_jcs": serde_jcs::to_string(&doc).unwrap_or_default(),
            })),
            Err(err) => {
                let code = err.ffi_status_code();
                error_problem_response(
                    http_status_for_aifina_code(code),
                    code,
                    "urn:aifina:error:unpack-1c",
                    "Unpack 1C Failed",
                    &err.to_string(),
                    None,
                )
            }
        },
        "xlsx_calamine" => {
            let opts = CalamineParseOptions::default();
            match parse_calamine_to_ndjson(&blob, &opts) {
                Ok(ndjson) => {
                    let lines: Vec<serde_json::Value> = ndjson
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .filter_map(|l| serde_json::from_str(l).ok())
                        .collect();
                    ok_json_response(&serde_json::json!({
                        "detected_encoding": "utf-8",
                        "record_count": lines.len(),
                        "records_jcs": serde_jcs::to_string(&lines).unwrap_or_default(),
                    }))
                }
                Err(err) => {
                    let code = err.ffi_status_code();
                    error_problem_response(
                        http_status_for_aifina_code(code),
                        code,
                        "urn:aifina:error:unpack-1c",
                        "Unpack 1C Failed",
                        &err.to_string(),
                        None,
                    )
                }
            }
        }
        other => error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Unsupported format",
            &format!("unsupported unpack1c format '{other}'"),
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
// 8. POST /v1/wasm/run-hook
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarWasmRunRequest {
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

async fn handle_wasm_run_hook(Json(req): Json<SidecarWasmRunRequest>) -> Response {
    let Ok(wasm) = hex::decode(&req.wasm_bytes_hex) else {
        return error_problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            "urn:aifina:error:invalid-input",
            "Invalid hex",
            "invalid hex in wasm_bytes_hex",
            None,
        );
    };

    match run_wasm_hook(
        &wasm,
        &req.entrypoint_name,
        req.input_jcs.as_bytes(),
        req.max_fuel,
        req.max_memory_mib,
        req.timeout_ms,
    ) {
        Ok(res) => ok_json_response(&res),
        Err(err) => {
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
    }
}

// ============================================================================
// 9. POST /v1/olap/query-arrow
// ============================================================================

#[derive(Debug, Deserialize)]
struct SidecarOlapQueryRequest {
    plan_jcs: String,
    #[serde(default)]
    arrow_ipc_bytes_hex: String,
}

async fn handle_olap_query_arrow(Json(req): Json<SidecarOlapQueryRequest>) -> Response {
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

    match execute_olap_query(req.plan_jcs.as_bytes(), &arrow_bytes) {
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
