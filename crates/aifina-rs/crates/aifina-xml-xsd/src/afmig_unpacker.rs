//! Streaming O(1)-memory unpacker and digest verifier for 1C `.afmig` migration containers
//! (`ADR-055`) and `EnterpriseData 1.5..1.20` XML streams.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::XmlXsdError;
use crate::encoding_1c::decode_xml_1c_lenient;
use crate::zip_bomb_guard::{ZipGuardPolicy, stream_zip_entries, validate_archive_entry_path};

/// Streaming chunk read buffer size (`64 KiB` — strict O(1) RAM).
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
/// Maximum allowed `manifest.json` size (`4 MiB`).
const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;

/// Single file entry declaration inside `.afmig` `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigManifestFile {
    /// Relative path inside the `.afmig` archive.
    pub path: String,
    /// Optional expected lowercase hex `SHA-256` digest.
    #[serde(default)]
    pub sha256: Option<String>,
    /// Optional expected lowercase hex `BLAKE3` digest.
    #[serde(default)]
    pub blake3: Option<String>,
    /// Optional expected uncompressed byte count.
    #[serde(default)]
    pub bytes: Option<u64>,
}

/// Parsed `.afmig` container `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigManifest {
    /// Format schema identifier (e.g. `aifina.afmig.v1`).
    pub schema: String,
    /// Optional 1C donor topology (`ACCOUNTING_SINGLE`, `COMPOSITE_MULTI_BASE`, etc.).
    #[serde(default)]
    pub donor_topology: Option<String>,
    /// Declared archive payload files with expected digests.
    #[serde(default)]
    pub files: Vec<AfmigManifestFile>,
}

/// Unpack policy for `.afmig` containers (`ADR-055`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AfmigUnpackPolicy {
    /// Maximum cumulative decompressed bytes (`128 MiB` default).
    pub max_unpacked_bytes: u64,
    /// Maximum compression ratio (`50:1` default for `.afmig`).
    pub max_compression_ratio: u64,
    /// Maximum entries in the archive (`4096` default).
    pub max_entries: usize,
    /// Require `manifest.json` to be present and every declared digest to match.
    pub require_manifest: bool,
}

impl Default for AfmigUnpackPolicy {
    fn default() -> Self {
        let strict = ZipGuardPolicy::afmig_strict();
        Self {
            max_unpacked_bytes: strict.max_unpacked_bytes,
            max_compression_ratio: strict.max_compression_ratio,
            max_entries: strict.max_entries,
            require_manifest: true,
        }
    }
}

/// Streaming verification summary for a single `.afmig` payload entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigChunkReport {
    /// Relative path inside `.afmig`.
    pub path: String,
    /// Actual streamed uncompressed byte count.
    pub bytes: u64,
    /// Computed lowercase hex `SHA-256` digest.
    pub sha256: String,
    /// Computed lowercase hex `BLAKE3` digest.
    pub blake3: String,
    /// Number of JSONL records (for `.jsonl`/`.ndjson`) or XML objects (for `.xml`).
    pub record_count: u64,
    /// Detected `EnterpriseData` version if the entry was an `EnterpriseData` XML batch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enterprise_data_version: Option<String>,
}

/// Complete verification & unpack report for an `.afmig` container (RFC 8785 JCS serializable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigUnpackReport {
    /// Manifest schema string.
    pub manifest_schema: String,
    /// Total unpacked bytes across all entries.
    pub total_unpacked_bytes: u64,
    /// Total number of verified entries.
    pub entry_count: usize,
    /// Per-chunk streaming reports.
    pub chunks: Vec<AfmigChunkReport>,
}

/// Summary of an `EnterpriseData 1.5..1.20` XML stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseDataSummary {
    /// Parsed `Format` version string (e.g. `1.16`).
    pub format_version: String,
    /// Detected source encoding (`UTF-8`, `windows-1251`, etc.).
    pub detected_encoding: String,
    /// Count of top-level data objects inside `<Body>`.
    pub object_count: u64,
    /// Count of stripped illegal XML 1.0 control characters.
    pub sanitized_control_bytes: usize,
}

/// Validates that an `EnterpriseData` version string is within `1.5..=1.20`.
fn validate_enterprise_data_version(version: &str) -> Result<(), XmlXsdError> {
    let trimmed = version.trim();
    let (major_str, minor_str) = trimmed.split_once('.').ok_or_else(|| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "invalid EnterpriseData format version '{trimmed}'"
        ))
    })?;
    let major: u32 = major_str.parse().map_err(|_| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "invalid EnterpriseData major version '{trimmed}'"
        ))
    })?;
    let minor_part = minor_str.split('.').next().unwrap_or(minor_str);
    let minor: u32 = minor_part.parse().map_err(|_| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "invalid EnterpriseData minor version '{trimmed}'"
        ))
    })?;
    if major != 1 || !(5..=20).contains(&minor) {
        return Err(XmlXsdError::AfmigContainerInvalid(format!(
            "unsupported EnterpriseData version '{trimmed}' (supported: 1.5..=1.20)"
        )));
    }
    Ok(())
}

/// Inspects an `EnterpriseData 1.5..1.20` XML payload using lenient 1C encoding detection and
/// `quick-xml` streaming while rejecting `DOCTYPE`/`ENTITY`.
pub fn inspect_enterprise_data_xml(raw_xml: &[u8]) -> Result<EnterpriseDataSummary, XmlXsdError> {
    let decoded = decode_xml_1c_lenient(raw_xml)?;
    let upper = decoded.decoded_utf8.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err(XmlXsdError::XmlMalformedOrEncoding(
            "DOCTYPE/ENTITY forbidden in EnterpriseData XML".to_owned(),
        ));
    }

    let mut reader = Reader::from_str(&decoded.decoded_utf8);
    reader.config_mut().trim_text(true);

    let mut depth: usize = 0;
    let mut in_body = false;
    let mut body_depth: usize = 0;
    let mut in_format = false;
    let mut format_version: Option<String> = None;
    let mut object_count: u64 = 0;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                depth += 1;
                let tag = local_name_from_bytes(e.name().as_ref())?;
                if tag == "Format" {
                    in_format = true;
                } else if tag == "Body" {
                    in_body = true;
                    body_depth = depth;
                } else if in_body && depth == body_depth + 1 {
                    object_count = object_count.saturating_add(1);
                }
                for attr_res in e.attributes() {
                    let attr = attr_res.map_err(|err| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed EnterpriseData attribute: {err}"
                        ))
                    })?;
                    let key = local_name_from_bytes(attr.key.as_ref())?;
                    if key == "FormatVersion" || key == "ВерсияФормата" {
                        let val = attr
                            .unescape_value()
                            .map_err(|err| {
                                XmlXsdError::XmlMalformedOrEncoding(format!(
                                    "invalid EnterpriseData attribute value: {err}"
                                ))
                            })?
                            .into_owned();
                        format_version = Some(val);
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                let tag = local_name_from_bytes(e.name().as_ref())?;
                if in_body && depth == body_depth {
                    object_count = object_count.saturating_add(1);
                }
                if tag == "Message" {
                    for attr_res in e.attributes() {
                        let attr = attr_res.map_err(|err| {
                            XmlXsdError::XmlMalformedOrEncoding(format!(
                                "malformed EnterpriseData attribute: {err}"
                            ))
                        })?;
                        let key = local_name_from_bytes(attr.key.as_ref())?;
                        if key == "FormatVersion" {
                            let val = attr
                                .unescape_value()
                                .map_err(|err| {
                                    XmlXsdError::XmlMalformedOrEncoding(format!(
                                        "invalid EnterpriseData attribute value: {err}"
                                    ))
                                })?
                                .into_owned();
                            format_version = Some(val);
                        }
                    }
                }
            }
            Ok(Event::Text(ref t)) => {
                if in_format {
                    let text = t
                        .unescape()
                        .map_err(|err| {
                            XmlXsdError::XmlMalformedOrEncoding(format!(
                                "invalid EnterpriseData text: {err}"
                            ))
                        })?
                        .into_owned();
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        // Extract version suffix from `http://v8.1c.ru/edi/edi_stnd/EnterpriseData/1.16`
                        // or plain `1.16`.
                        let ver = trimmed.rsplit('/').next().unwrap_or(trimmed);
                        format_version = Some(ver.to_owned());
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = local_name_from_bytes(e.name().as_ref())?;
                if tag == "Format" {
                    in_format = false;
                }
                if in_body && depth == body_depth {
                    in_body = false;
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::DocType(_)) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "DOCTYPE forbidden in EnterpriseData XML".to_owned(),
                ));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(format!(
                    "malformed EnterpriseData XML: {err}"
                )));
            }
        }
    }

    let version = format_version.ok_or_else(|| {
        XmlXsdError::AfmigContainerInvalid(
            "EnterpriseData XML missing Format / FormatVersion header".to_owned(),
        )
    })?;
    validate_enterprise_data_version(&version)?;

    Ok(EnterpriseDataSummary {
        format_version: version,
        detected_encoding: decoded.encoding.as_label().to_owned(),
        object_count,
        sanitized_control_bytes: decoded.sanitized_control_bytes,
    })
}

fn local_name_from_bytes(raw: &[u8]) -> Result<String, XmlXsdError> {
    let s = std::str::from_utf8(raw).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid UTF-8 XML tag: {err}"))
    })?;
    Ok(s.rsplit_once(':').map_or(s, |(_, local)| local).to_owned())
}

/// Streams and verifies an `.afmig` container in-memory in O(1) RAM per chunk (computing `SHA-256`
/// and `BLAKE3` on every entry and validating NDJSON / `EnterpriseData` payloads against
/// `manifest.json`).
pub fn unpack_afmig_bytes(
    archive_bytes: &[u8],
    policy: &AfmigUnpackPolicy,
) -> Result<AfmigUnpackReport, XmlXsdError> {
    unpack_afmig_internal(archive_bytes, policy, None)
}

/// Streams, verifies, and extracts an `.afmig` container into a canonicalized `staging_dir`.
pub fn unpack_afmig_to_staging_dir(
    archive_bytes: &[u8],
    staging_dir: &Path,
    policy: &AfmigUnpackPolicy,
) -> Result<AfmigUnpackReport, XmlXsdError> {
    fs::create_dir_all(staging_dir).map_err(|err| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "failed to prepare staging directory '{}': {err}",
            staging_dir.display()
        ))
    })?;
    let canonical_root = fs::canonicalize(staging_dir).map_err(|err| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "failed to canonicalize staging directory '{}': {err}",
            staging_dir.display()
        ))
    })?;
    unpack_afmig_internal(archive_bytes, policy, Some(&canonical_root))
}

fn unpack_afmig_internal(
    archive_bytes: &[u8],
    policy: &AfmigUnpackPolicy,
    staging_root: Option<&Path>,
) -> Result<AfmigUnpackReport, XmlXsdError> {
    let zip_policy = ZipGuardPolicy {
        max_unpacked_bytes: policy.max_unpacked_bytes,
        max_single_entry_bytes: policy.max_unpacked_bytes,
        max_compression_ratio: policy.max_compression_ratio,
        max_entries: policy.max_entries,
        forbid_macros: true,
    };

    let mut manifest: Option<AfmigManifest> = None;
    let mut chunks: Vec<AfmigChunkReport> = Vec::new();
    let mut observed_by_path: BTreeMap<String, AfmigChunkReport> = BTreeMap::new();

    let summary = stream_zip_entries(archive_bytes, &zip_policy, |meta, reader| {
        validate_archive_entry_path(&meta.name)?;

        let mut out_file = if let Some(root) = staging_root {
            let dest = root.join(&meta.name);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "failed to create staging parent for '{}': {err}",
                        meta.name
                    ))
                })?;
                let canon_parent = fs::canonicalize(parent).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "failed to canonicalize staging parent for '{}': {err}",
                        meta.name
                    ))
                })?;
                if !canon_parent.starts_with(root) {
                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                        "staging escape blocked for '{}'",
                        meta.name
                    )));
                }
            }
            Some(File::create(&dest).map_err(|err| {
                XmlXsdError::AfmigContainerInvalid(format!(
                    "failed to create staged file '{}': {err}",
                    meta.name
                ))
            })?)
        } else {
            None
        };

        let mut sha256_hasher = Sha256::new();
        let mut blake3_hasher = blake3::Hasher::new();
        let mut total_bytes: u64 = 0;

        if meta.name == "manifest.json" {
            let mut raw = Vec::new();
            let mut buf = [0u8; STREAM_CHUNK_BYTES];
            loop {
                let n = reader.read(&mut buf).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "error reading manifest.json: {err}"
                    ))
                })?;
                if n == 0 {
                    break;
                }
                if raw.len().saturating_add(n) > MAX_MANIFEST_BYTES {
                    return Err(XmlXsdError::AfmigContainerInvalid(
                        "manifest.json exceeds 4 MiB ceiling".to_owned(),
                    ));
                }
                sha256_hasher.update(&buf[..n]);
                blake3_hasher.update(&buf[..n]);
                if let Some(f) = out_file.as_mut() {
                    f.write_all(&buf[..n]).map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to write manifest.json: {err}"
                        ))
                    })?;
                }
                raw.extend_from_slice(&buf[..n]);
                total_bytes = total_bytes.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
            }
            let parsed: AfmigManifest = serde_json::from_slice(&raw).map_err(|err| {
                XmlXsdError::AfmigContainerInvalid(format!("invalid manifest.json: {err}"))
            })?;
            manifest = Some(parsed);
            return Ok(());
        }

        let lower = meta.name.to_ascii_lowercase();
        let mut record_count: u64 = 0;
        let mut enterprise_data_version: Option<String> = None;

        if lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
            let mut buf_reader = BufReader::with_capacity(STREAM_CHUNK_BYTES, reader);
            let mut line_buf = Vec::new();
            loop {
                line_buf.clear();
                let n = buf_reader.read_until(b'\n', &mut line_buf).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "I/O error streaming NDJSON '{}': {err}",
                        meta.name
                    ))
                })?;
                if n == 0 {
                    break;
                }
                sha256_hasher.update(&line_buf);
                blake3_hasher.update(&line_buf);
                if let Some(f) = out_file.as_mut() {
                    f.write_all(&line_buf).map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to write staged NDJSON '{}': {err}",
                            meta.name
                        ))
                    })?;
                }
                total_bytes = total_bytes.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));

                let trimmed = std::str::from_utf8(&line_buf)
                    .map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "non-UTF-8 NDJSON line in '{}': {err}",
                            meta.name
                        ))
                    })?
                    .trim();
                if !trimmed.is_empty() {
                    let _: serde_json::Value = serde_json::from_str(trimmed).map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{}': {err}",
                            meta.name
                        ))
                    })?;
                    record_count = record_count.saturating_add(1);
                }
            }
        } else if lower.ends_with(".xml") {
            let mut xml_buf = Vec::new();
            let mut chunk = [0u8; STREAM_CHUNK_BYTES];
            loop {
                let n = reader.read(&mut chunk).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "I/O error streaming XML '{}': {err}",
                        meta.name
                    ))
                })?;
                if n == 0 {
                    break;
                }
                sha256_hasher.update(&chunk[..n]);
                blake3_hasher.update(&chunk[..n]);
                if let Some(f) = out_file.as_mut() {
                    f.write_all(&chunk[..n]).map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to write staged XML '{}': {err}",
                            meta.name
                        ))
                    })?;
                }
                xml_buf.extend_from_slice(&chunk[..n]);
                total_bytes = total_bytes.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
            }
            let ed = inspect_enterprise_data_xml(&xml_buf)?;
            record_count = ed.object_count;
            enterprise_data_version = Some(ed.format_version);
        } else {
            let mut chunk = [0u8; STREAM_CHUNK_BYTES];
            loop {
                let n = reader.read(&mut chunk).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "I/O error streaming entry '{}': {err}",
                        meta.name
                    ))
                })?;
                if n == 0 {
                    break;
                }
                sha256_hasher.update(&chunk[..n]);
                blake3_hasher.update(&chunk[..n]);
                if let Some(f) = out_file.as_mut() {
                    f.write_all(&chunk[..n]).map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to write staged entry '{}': {err}",
                            meta.name
                        ))
                    })?;
                }
                total_bytes = total_bytes.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
            }
        }

        let report = AfmigChunkReport {
            path: meta.name.clone(),
            bytes: total_bytes,
            sha256: hex::encode(sha256_hasher.finalize()),
            blake3: blake3_hasher.finalize().to_hex().to_string(),
            record_count,
            enterprise_data_version,
        };
        observed_by_path.insert(meta.name.clone(), report.clone());
        chunks.push(report);
        Ok(())
    })?;

    let manifest_schema = match manifest {
        Some(m) => {
            for declared in &m.files {
                let observed = observed_by_path.get(&declared.path).ok_or_else(|| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "manifest declares missing file '{}'",
                        declared.path
                    ))
                })?;
                if let Some(expected_sha) = &declared.sha256
                    && !observed.sha256.eq_ignore_ascii_case(expected_sha)
                {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "SHA-256 mismatch for '{}': expected {expected_sha}, got {}",
                        declared.path, observed.sha256
                    )));
                }
                if let Some(expected_b3) = &declared.blake3
                    && !observed.blake3.eq_ignore_ascii_case(expected_b3)
                {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "BLAKE3 mismatch for '{}': expected {expected_b3}, got {}",
                        declared.path, observed.blake3
                    )));
                }
                if let Some(expected_bytes) = declared.bytes
                    && observed.bytes != expected_bytes
                {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "byte length mismatch for '{}': expected {expected_bytes}, got {}",
                        declared.path, observed.bytes
                    )));
                }
            }
            m.schema
        }
        None if policy.require_manifest => {
            return Err(XmlXsdError::AfmigContainerInvalid(
                "missing required manifest.json in .afmig container".to_owned(),
            ));
        }
        None => "unmanifested".to_owned(),
    };

    Ok(AfmigUnpackReport {
        manifest_schema,
        total_unpacked_bytes: summary.total_unpacked_bytes,
        entry_count: summary.entry_count,
        chunks,
    })
}
