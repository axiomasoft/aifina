//! Isolated subprocess parser worker (`aifina-sidecar --sandbox-worker <op> <input_path>`).
//!
//! Security Invariant (`ADR-002`, B1):
//! Untrusted `.xlsx`, `.afmig`, 1C containers, and XML payloads are NEVER parsed inside the Axum
//! server process on Linux (or macOS); instead the Axum handler invokes this worker inside
//! `bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run`
//! (Linux) or `sandbox-exec ((deny default) (deny network*))` (macOS) with read-only access strictly
//! to the framed input file.

use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

use aifina_xml_xsd::{
    AfmigUnpackPolicy, CalamineParseOptions, XsdCatalogPack, XsdValidationOptions,
    XsdValidationReport, decode_xml_1c_lenient, inspect_enterprise_data_xml,
    parse_calamine_to_ndjson, parse_client_bank_1c, unpack_afmig_bytes,
    validate_xml_xsd_with_report,
};
use quick_xml::Reader as QuickXmlReader;
use quick_xml::events::Event as QuickXmlEvent;
use serde::{Deserialize, Serialize};

const AIFINA_RS_OK: i32 = 0;
const AIFINA_RS_ERR_INVALID_UTF8: i32 = 2;
const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;

/// Deterministic JSON envelope written to stdout by `--sandbox-worker`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerResponseEnvelope {
    /// Exact `AifinaRsStatus` code (`0` for OK).
    pub status_code: i32,
    /// Canonical JCS JSON payload on success (or structured report when `valid == false`).
    pub body_json: serde_json::Value,
    /// Optional human-readable error message when `status_code != 0`.
    pub error: Option<String>,
}

/// Frames `(meta_jcs, raw_blob)` into `[u32_le meta_len][meta_jcs][raw_blob]` with zero hex bloat.
#[must_use]
pub fn encode_worker_frame(meta_jcs: &[u8], blob: &[u8]) -> Vec<u8> {
    let meta_len = u32::try_from(meta_jcs.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(4 + meta_jcs.len() + blob.len());
    out.extend_from_slice(&meta_len.to_le_bytes());
    out.extend_from_slice(meta_jcs);
    out.extend_from_slice(blob);
    out
}

/// Decodes a worker frame `[u32_le meta_len][meta_jcs][raw_blob]`.
pub fn decode_worker_frame(raw: &[u8]) -> Result<(&[u8], &[u8]), String> {
    if raw.len() < 4 {
        return Err("worker frame truncated (< 4 bytes)".to_owned());
    }
    let meta_len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    let body_start = 4usize
        .checked_add(meta_len)
        .ok_or_else(|| "worker frame meta_len overflow".to_owned())?;
    if body_start > raw.len() {
        return Err(format!(
            "worker frame meta_len {meta_len} exceeds total frame size {}",
            raw.len()
        ));
    }
    Ok((&raw[4..body_start], &raw[body_start..]))
}

/// Entrypoint executed inside `bwrap` / OS sandbox when invoked as:
/// `aifina-sidecar --sandbox-worker <op> <input_path>`.
pub fn run_sandbox_worker_cli(op: &str, input_path: &Path) -> Result<String, String> {
    if op == "preflight-probe" {
        let run_empty = match fs::read_dir("/run") {
            Ok(mut entries) => entries.next().is_none(),
            Err(_) => true,
        };
        let env = WorkerResponseEnvelope {
            status_code: AIFINA_RS_OK,
            body_json: serde_json::json!({
                "ok": true,
                "run_empty": run_empty,
            }),
            error: None,
        };
        return serde_jcs::to_string(&env).map_err(|e| e.to_string());
    }

    let raw = fs::read(input_path)
        .map_err(|e| format!("worker failed to read '{}': {e}", input_path.display()))?;
    let (meta_bytes, blob) = decode_worker_frame(&raw)?;

    let env = match op {
        "parse-calamine" => run_parse_calamine(meta_bytes, blob),
        "unpack-1c" => run_unpack_1c(meta_bytes, blob),
        "validate-xml-xsd" => run_validate_xml_xsd(meta_bytes, blob),
        other => WorkerResponseEnvelope {
            status_code: AIFINA_RS_ERR_INVALID_JCS_INPUT,
            body_json: serde_json::json!({}),
            error: Some(format!("unsupported sandbox worker op '{other}'")),
        },
    };

    serde_jcs::to_string(&env).map_err(|e| e.to_string())
}

fn run_parse_calamine(meta_bytes: &[u8], wb: &[u8]) -> WorkerResponseEnvelope {
    let opts: CalamineParseOptions = if meta_bytes.is_empty() {
        CalamineParseOptions::default()
    } else {
        match serde_json::from_slice(meta_bytes) {
            Ok(o) => o,
            Err(err) => {
                return WorkerResponseEnvelope {
                    status_code: AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    body_json: serde_json::json!({}),
                    error: Some(format!("invalid calamine options JCS: {err}")),
                };
            }
        }
    };

    match parse_calamine_to_ndjson(wb, &opts) {
        Ok(ndjson) => WorkerResponseEnvelope {
            status_code: AIFINA_RS_OK,
            body_json: serde_json::json!({ "rows_ndjson": ndjson }),
            error: None,
        },
        Err(err) => WorkerResponseEnvelope {
            status_code: err.ffi_status_code(),
            body_json: serde_json::json!({}),
            error: Some(err.to_string()),
        },
    }
}

#[derive(Debug, Deserialize)]
struct WorkerUnpack1cMeta {
    format: String,
    #[serde(default = "default_max_expansion")]
    max_expansion_ratio: u64,
}

const fn default_max_expansion() -> u64 {
    50
}

fn run_unpack_1c(meta_bytes: &[u8], blob: &[u8]) -> WorkerResponseEnvelope {
    let meta: WorkerUnpack1cMeta = match serde_json::from_slice(meta_bytes) {
        Ok(m) => m,
        Err(err) => {
            return WorkerResponseEnvelope {
                status_code: AIFINA_RS_ERR_INVALID_JCS_INPUT,
                body_json: serde_json::json!({}),
                error: Some(format!("invalid unpack-1c meta JCS: {err}")),
            };
        }
    };

    match execute_unpack_1c_normalized(meta.format.as_str(), meta.max_expansion_ratio, blob) {
        Ok((detected_encoding, records)) => {
            let records_jcs = serde_jcs::to_string(&records).unwrap_or_else(|_| "[]".to_owned());
            WorkerResponseEnvelope {
                status_code: AIFINA_RS_OK,
                body_json: serde_json::json!({
                    "detected_encoding": detected_encoding,
                    "record_count": records.len(),
                    "records_jcs": records_jcs,
                }),
                error: None,
            }
        }
        Err((code, msg)) => WorkerResponseEnvelope {
            status_code: code,
            body_json: serde_json::json!({}),
            error: Some(msg),
        },
    }
}

fn run_validate_xml_xsd(pack_bytes: &[u8], xml: &[u8]) -> WorkerResponseEnvelope {
    match execute_validate_xml_xsd(xml, pack_bytes) {
        Ok((report, code)) => WorkerResponseEnvelope {
            status_code: code,
            body_json: serde_json::to_value(&report).unwrap_or_else(|_| serde_json::json!({})),
            error: if code == AIFINA_RS_OK {
                None
            } else {
                Some("XSD schema validation failed".to_owned())
            },
        },
        Err((code, msg)) => WorkerResponseEnvelope {
            status_code: code,
            body_json: serde_json::json!({}),
            error: Some(msg),
        },
    }
}

fn normalize_xml_encoding_label(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase().replace('_', "-");
    match lower.as_str() {
        "utf8" | "utf-8" | "utf-8-bom" => "utf-8".to_owned(),
        "windows-1251" | "win1251" | "cp1251" | "cp-1251" => "windows-1251".to_owned(),
        "ibm866" | "cp866" | "cp-866" | "866" | "dos" => "ibm866".to_owned(),
        other => other.to_owned(),
    }
}

fn filter_catalog_strict_schema(
    base: XsdCatalogPack,
    requested_id: &str,
) -> Result<(XsdCatalogPack, String), (i32, String)> {
    let req = requested_id.trim();
    if let Some((k, s)) = base
        .schemas
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(req))
    {
        let mut filtered = XsdCatalogPack::default();
        filtered.schemas.insert(k.clone(), s.clone());
        return Ok((filtered, k.clone()));
    }
    let matches: Vec<(String, _)> = base
        .schemas
        .iter()
        .filter(|(_, s)| s.schema_id.eq_ignore_ascii_case(req))
        .map(|(k, s)| (k.clone(), s.clone()))
        .collect();
    if matches.len() == 1 {
        let (k, s) = matches[0].clone();
        let mut filtered = XsdCatalogPack::default();
        filtered.schemas.insert(k.clone(), s);
        return Ok((filtered, k));
    }
    Err((
        aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION,
        format!("requested XSD schema '{req}' not found in .atcp catalog pack"),
    ))
}

/// Strict XML/XSD validator honoring explicit `schema_id` and `expected_encoding` (M9).
pub fn execute_validate_xml_xsd(
    xml: &[u8],
    pack_bytes: &[u8],
) -> Result<(XsdValidationReport, i32), (i32, String)> {
    let mut explicit_schema_id: Option<String> = None;
    let mut expected_encoding: Option<String> = None;

    let base_catalog = if pack_bytes.is_empty() {
        XsdCatalogPack::builtin_fns_sfr_baseline()
    } else {
        let trimmed_start = pack_bytes
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .unwrap_or(0);
        let head = &pack_bytes[trimmed_start..];
        if head.starts_with(b"<") {
            XsdCatalogPack::from_bytes(pack_bytes)
                .map_err(|e| (e.ffi_status_code(), e.to_string()))?
        } else if head.starts_with(b"{") {
            let val: serde_json::Value = serde_json::from_slice(pack_bytes).map_err(|e| {
                (
                    AIFINA_RS_ERR_INVALID_JCS_INPUT,
                    format!("invalid XSD validation envelope JSON: {e}"),
                )
            })?;
            let is_envelope = val.get("schema_id").is_some()
                || val.get("expected_encoding").is_some()
                || val.get("catalog_pack").is_some();
            if is_envelope {
                explicit_schema_id = val
                    .get("schema_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                expected_encoding = val
                    .get("expected_encoding")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                if let Some(cp) = val.get("catalog_pack") {
                    if cp.is_null() {
                        XsdCatalogPack::builtin_fns_sfr_baseline()
                    } else if let Some(s) = cp.as_str() {
                        XsdCatalogPack::from_bytes(s.as_bytes())
                            .map_err(|e| (e.ffi_status_code(), e.to_string()))?
                    } else {
                        let cp_bytes = serde_json::to_vec(cp).map_err(|e| {
                            (
                                AIFINA_RS_ERR_INVALID_JCS_INPUT,
                                format!("invalid catalog_pack JSON: {e}"),
                            )
                        })?;
                        XsdCatalogPack::from_bytes(&cp_bytes)
                            .map_err(|e| (e.ffi_status_code(), e.to_string()))?
                    }
                } else if val.get("schemas").is_some() {
                    XsdCatalogPack::from_bytes(pack_bytes)
                        .map_err(|e| (e.ffi_status_code(), e.to_string()))?
                } else {
                    XsdCatalogPack::builtin_fns_sfr_baseline()
                }
            } else {
                XsdCatalogPack::from_bytes(pack_bytes)
                    .map_err(|e| (e.ffi_status_code(), e.to_string()))?
            }
        } else {
            let raw_id = std::str::from_utf8(pack_bytes)
                .map_err(|_| {
                    (
                        AIFINA_RS_ERR_INVALID_UTF8,
                        "xsd_catalog_pack schema identifier must be valid UTF-8".to_owned(),
                    )
                })?
                .trim();
            if !raw_id.is_empty() {
                explicit_schema_id = Some(raw_id.to_owned());
            }
            XsdCatalogPack::builtin_fns_sfr_baseline()
        }
    };

    let (catalog, schema_key) = if let Some(ref req_schema) = explicit_schema_id {
        let (filtered, matched_key) = filter_catalog_strict_schema(base_catalog, req_schema)?;
        (filtered, Some(matched_key))
    } else {
        (base_catalog, None)
    };

    let opts = XsdValidationOptions {
        schema_key,
        extract_cells: true,
    };
    let report = validate_xml_xsd_with_report(xml, &catalog, &opts)
        .map_err(|e| (e.ffi_status_code(), e.to_string()))?;

    if let Some(ref exp_enc) = expected_encoding {
        let norm_exp = normalize_xml_encoding_label(exp_enc);
        let norm_det = normalize_xml_encoding_label(&report.detected_encoding);
        if norm_exp != norm_det {
            return Err((
                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                format!(
                    "XML encoding mismatch: expected '{norm_exp}', detected '{}'",
                    report.detected_encoding
                ),
            ));
        }
    }

    let code = if report.valid {
        AIFINA_RS_OK
    } else {
        aifina_xml_xsd::AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION
    };
    Ok((report, code))
}

fn xml_local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    s.rsplit(':').next().unwrap_or(&s).to_owned()
}

fn assemble_xml_text_segments(segments: &[(bool, String)]) -> String {
    if segments.is_empty() {
        return String::new();
    }
    let mut start = 0usize;
    while start < segments.len() && !segments[start].0 && segments[start].1.trim().is_empty() {
        start += 1;
    }
    let mut end = segments.len();
    while end > start && !segments[end - 1].0 && segments[end - 1].1.trim().is_empty() {
        end -= 1;
    }
    if start >= end {
        return String::new();
    }
    let slice_len = end - start;
    let mut out = String::new();
    for (idx, (is_cdata, text)) in segments[start..end].iter().enumerate() {
        if *is_cdata {
            out.push_str(text);
        } else {
            let mut s = text.as_str();
            if idx == 0 {
                s = s.trim_start();
            }
            if idx + 1 == slice_len {
                s = s.trim_end();
            }
            out.push_str(s);
        }
    }
    out
}

fn extract_enterprise_data_records(
    xml_bytes: &[u8],
    format_version: &str,
) -> Result<Vec<serde_json::Value>, (i32, String)> {
    let decoded =
        decode_xml_1c_lenient(xml_bytes).map_err(|e| (e.ffi_status_code(), e.to_string()))?;
    let mut reader = QuickXmlReader::from_str(&decoded.decoded_utf8);
    reader.config_mut().trim_text(false);

    struct XmlNode {
        tag: String,
        attrs: serde_json::Map<String, serde_json::Value>,
        fields: serde_json::Map<String, serde_json::Value>,
        text_segments: Vec<(bool, String)>,
    }

    fn insert_child_field(
        parent: &mut serde_json::Map<String, serde_json::Value>,
        key: String,
        val: serde_json::Value,
    ) {
        if let Some(existing) = parent.get_mut(&key) {
            if let serde_json::Value::Array(arr) = existing {
                arr.push(val);
            } else {
                let prev = std::mem::replace(existing, serde_json::Value::Null);
                *existing = serde_json::Value::Array(vec![prev, val]);
            }
        } else {
            parent.insert(key, val);
        }
    }

    let mut records = Vec::new();
    let mut in_body = false;
    let mut body_depth = 0usize;
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(QuickXmlEvent::DocType(_)) => {
                return Err((
                    aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                    "DOCTYPE/XXE declaration is forbidden in EnterpriseData XML".to_owned(),
                ));
            }
            Ok(QuickXmlEvent::Start(e)) => {
                let name = xml_local_name(e.name().as_ref());
                if !in_body {
                    if name == "Body" {
                        in_body = true;
                        body_depth = 0;
                    }
                } else {
                    body_depth += 1;
                    let mut attrs = serde_json::Map::new();
                    for attr_res in e.attributes() {
                        let attr = attr_res.map_err(|err| {
                            (
                                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                                format!("EnterpriseData XML attribute error: {err}"),
                            )
                        })?;
                        let k = xml_local_name(attr.key.as_ref());
                        let v = attr.unescape_value().map_err(|err| {
                            (
                                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                                format!("EnterpriseData XML attribute unescape error: {err}"),
                            )
                        })?;
                        attrs.insert(k, serde_json::Value::String(v.into_owned()));
                    }
                    stack.push(XmlNode {
                        tag: name,
                        attrs,
                        fields: serde_json::Map::new(),
                        text_segments: Vec::new(),
                    });
                }
            }
            Ok(QuickXmlEvent::Empty(e)) => {
                if in_body {
                    let name = xml_local_name(e.name().as_ref());
                    let mut attrs = serde_json::Map::new();
                    for attr_res in e.attributes() {
                        let attr = attr_res.map_err(|err| {
                            (
                                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                                format!("EnterpriseData XML attribute error: {err}"),
                            )
                        })?;
                        let k = xml_local_name(attr.key.as_ref());
                        let v = attr.unescape_value().map_err(|err| {
                            (
                                aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                                format!("EnterpriseData XML attribute unescape error: {err}"),
                            )
                        })?;
                        attrs.insert(k, serde_json::Value::String(v.into_owned()));
                    }
                    if body_depth == 0 {
                        records.push(serde_json::json!({
                            "attributes": attrs,
                            "fields": {},
                            "format_version": format_version,
                            "object_type": name,
                            "record_type": "enterprise_data_object",
                        }));
                    } else if let Some(parent) = stack.last_mut() {
                        let val = if attrs.is_empty() {
                            serde_json::Value::String(String::new())
                        } else {
                            serde_json::Value::Object(attrs)
                        };
                        insert_child_field(&mut parent.fields, name, val);
                    }
                }
            }
            Ok(QuickXmlEvent::Text(e)) => {
                if in_body && let Some(top) = stack.last_mut() {
                    let t = e.unescape().map_err(|err| {
                        (
                            aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                            format!("EnterpriseData XML text entity unescape error: {err}"),
                        )
                    })?;
                    if !t.is_empty() {
                        top.text_segments.push((false, t.into_owned()));
                    }
                }
            }
            Ok(QuickXmlEvent::CData(e)) => {
                if in_body && let Some(top) = stack.last_mut() {
                    let cdata = std::str::from_utf8(e.as_ref()).map_err(|err| {
                        (
                            aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                            format!("EnterpriseData XML CDATA UTF-8 decode error: {err}"),
                        )
                    })?;
                    top.text_segments.push((true, cdata.to_owned()));
                }
            }
            Ok(QuickXmlEvent::End(e)) => {
                let name = xml_local_name(e.name().as_ref());
                if in_body {
                    if body_depth == 0 && name == "Body" {
                        in_body = false;
                    } else if let Some(mut node) = stack.pop() {
                        body_depth = body_depth.saturating_sub(1);
                        let final_text = assemble_xml_text_segments(&node.text_segments);
                        if body_depth == 0 {
                            if !final_text.is_empty() {
                                node.fields.insert(
                                    "_text".to_owned(),
                                    serde_json::Value::String(final_text),
                                );
                            }
                            records.push(serde_json::json!({
                                "attributes": node.attrs,
                                "fields": node.fields,
                                "format_version": format_version,
                                "object_type": node.tag,
                                "record_type": "enterprise_data_object",
                            }));
                        } else if let Some(parent) = stack.last_mut() {
                            let val = if node.fields.is_empty() && node.attrs.is_empty() {
                                serde_json::Value::String(final_text)
                            } else {
                                let mut obj = node.fields;
                                if !node.attrs.is_empty() {
                                    obj.insert(
                                        "_attributes".to_owned(),
                                        serde_json::Value::Object(node.attrs),
                                    );
                                }
                                if !final_text.is_empty() {
                                    obj.insert(
                                        "_text".to_owned(),
                                        serde_json::Value::String(final_text),
                                    );
                                }
                                serde_json::Value::Object(obj)
                            };
                            insert_child_field(&mut parent.fields, node.tag, val);
                        }
                    }
                }
            }
            Ok(QuickXmlEvent::Eof) => break,
            Err(err) => {
                return Err((
                    aifina_xml_xsd::AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
                    format!("EnterpriseData XML record extraction error: {err}"),
                ));
            }
            _ => {}
        }
        buf.clear();
    }
    Ok(records)
}

/// Unpacks any 1C container format into a canonical JSON ARRAY of normalized records (M11).
pub fn execute_unpack_1c_normalized(
    format: &str,
    max_expansion_ratio: u64,
    blob: &[u8],
) -> Result<(String, Vec<serde_json::Value>), (i32, String)> {
    match format {
        "afmig" => {
            let policy = AfmigUnpackPolicy {
                max_compression_ratio: max_expansion_ratio.clamp(1, 50),
                ..AfmigUnpackPolicy::default()
            };
            let report = unpack_afmig_bytes(blob, &policy)
                .map_err(|e| (e.ffi_status_code(), e.to_string()))?;
            let max_total = policy.to_clamped_zip_policy().max_unpacked_bytes;

            let mut archive = zip::ZipArchive::new(Cursor::new(blob)).map_err(|e| {
                (
                    aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                    format!("failed to reopen verified .afmig archive: {e}"),
                )
            })?;
            let mut records = Vec::new();
            let mut total_read = 0u64;
            for chunk in &report.chunks {
                let mut entry = archive.by_name(&chunk.path).map_err(|e| {
                    (
                        aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                        format!("verified .afmig entry '{}' missing: {e}", chunk.path),
                    )
                })?;
                let mut content = Vec::new();
                let limit = max_total.saturating_sub(total_read).saturating_add(1);
                entry
                    .by_ref()
                    .take(limit)
                    .read_to_end(&mut content)
                    .map_err(|e| {
                        (
                            aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                            format!("failed reading .afmig entry '{}': {e}", chunk.path),
                        )
                    })?;
                total_read = total_read.saturating_add(content.len() as u64);
                if total_read > max_total {
                    return Err((
                        aifina_xml_xsd::AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL,
                        "unpacked .afmig records exceeded hard byte ceiling".to_owned(),
                    ));
                }

                let lower = chunk.path.to_ascii_lowercase();
                if lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
                    let text = std::str::from_utf8(&content).map_err(|_| {
                        (
                            aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                            format!("non-UTF-8 JSONL entry '{}'", chunk.path),
                        )
                    })?;
                    for line in text.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let val: serde_json::Value =
                            serde_json::from_str(trimmed).map_err(|e| {
                                (
                                    aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                                    format!("invalid JSONL record in '{}': {e}", chunk.path),
                                )
                            })?;
                        records.push(serde_json::json!({
                            "record": val,
                            "record_type": "afmig_jsonl_record",
                            "source_path": chunk.path,
                        }));
                    }
                } else if lower.ends_with(".xml") {
                    let ver = chunk.enterprise_data_version.as_deref().unwrap_or("1.0");
                    let xml_recs = extract_enterprise_data_records(&content, ver)?;
                    for rec in xml_recs {
                        records.push(serde_json::json!({
                            "record": rec,
                            "record_type": "afmig_xml_record",
                            "source_path": chunk.path,
                        }));
                    }
                }
            }
            Ok(("utf-8".to_owned(), records))
        }
        "enterprise_data_xml" => {
            let summary = inspect_enterprise_data_xml(blob)
                .map_err(|e| (e.ffi_status_code(), e.to_string()))?;
            let records = extract_enterprise_data_records(blob, &summary.format_version)?;
            Ok((summary.detected_encoding, records))
        }
        "client_bank_exchange_103" => {
            let doc =
                parse_client_bank_1c(blob).map_err(|e| (e.ffi_status_code(), e.to_string()))?;
            let records: Vec<serde_json::Value> = doc
                .documents
                .into_iter()
                .map(|d| {
                    serde_json::json!({
                        "doc_type": d.doc_type,
                        "fields": d.fields,
                        "record_type": "client_bank_document",
                    })
                })
                .collect();
            Ok((doc.encoding.as_label().to_owned(), records))
        }
        "xlsx_calamine" => {
            let opts = CalamineParseOptions::default();
            let ndjson = parse_calamine_to_ndjson(blob, &opts)
                .map_err(|e| (e.ffi_status_code(), e.to_string()))?;
            let mut records = Vec::new();
            for line in ndjson.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
                    (
                        aifina_xml_xsd::AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
                        format!("invalid calamine NDJSON line: {e}"),
                    )
                })?;
                records.push(val);
            }
            Ok(("utf-8".to_owned(), records))
        }
        other => Err((
            AIFINA_RS_ERR_INVALID_JCS_INPUT,
            format!("unsupported unpack1c format '{other}'"),
        )),
    }
}
