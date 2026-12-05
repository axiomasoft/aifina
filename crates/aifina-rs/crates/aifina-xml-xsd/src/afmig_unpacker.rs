//! Streaming O(1)-memory unpacker and digest verifier for 1C `.afmig` migration containers
//! (`ADR-055`, `extraction-manifest.v1.schema.json`) and `EnterpriseData 1.5..1.20` XML streams.
//!
//! Security & memory guarantees:
//! - Hard ZIP limits (`128 MiB`, `4096` entries, `50:1` ratio) cannot be lifted by caller policy.
//! - Streams directly from `Read + Seek` (`std::fs::File`) in `64 KiB` chunks — never `fs::read`
//!   and never accumulates entire XML batches in memory (`O(1)` RAM).
//! - Rejects undeclared archive files and manifest entries missing a mandatory 64-hex digest.
//! - Rejects any pre-existing symlink anywhere along the destination path (including the final
//!   filename) and stages atomically into a private temp directory rolled back on any failure.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use encoding_rs::{Decoder, WINDOWS_1251};
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::XmlXsdError;
use crate::encoding_1c::DetectedEncoding;
use crate::zip_bomb_guard::{ZipGuardPolicy, stream_zip_reader, validate_archive_entry_path};

/// Streaming chunk read buffer size (`64 KiB` — strict O(1) RAM).
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
/// Maximum allowed `manifest.json` size (`4 MiB`).
const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;
/// Maximum single XML event / tag buffer size (`4 MiB`, guards against gigantic tag DoS).
const MAX_XML_EVENT_BYTES: usize = 4 * 1024 * 1024;
/// Header peek buffer size for encoding detection (`4 KiB`).
const XML_ENCODING_PEEK_BYTES: usize = 4 * 1024;

static STAGING_TXN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Single file entry declaration inside `.afmig` `manifest.json`
/// (`extraction-manifest.v1.schema.json#/$defs/fileDescriptor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigManifestFile {
    /// Relative path inside the `.afmig` archive (`archive_path` in v1 schema; `path` accepted as alias).
    #[serde(alias = "path")]
    pub archive_path: String,
    /// Optional semantic slice role (`COA_CUSTOM`, `CONTROL_OSV`, `SUBLEDGER_*`, etc.).
    #[serde(default)]
    pub role: Option<String>,
    /// Optional extractor adapter status (`EXTRACTED`, `NOT_APPLICABLE`, `UNIMPLEMENTED_ADAPTER`).
    #[serde(default)]
    pub adapter_status: Option<String>,
    /// Optional expected row count for JSONL slices.
    #[serde(default)]
    pub row_count: Option<u64>,
    /// Optional expected uncompressed byte count (`uncompressed_bytes` in v1 schema; `bytes` alias).
    #[serde(default, alias = "bytes")]
    pub uncompressed_bytes: Option<u64>,
    /// Expected lowercase hex `SHA-256` digest (at least one of `sha256` or `blake3` is mandatory).
    #[serde(default)]
    pub sha256: Option<String>,
    /// Optional expected lowercase hex `BLAKE3` digest.
    #[serde(default)]
    pub blake3: Option<String>,
    /// Optional debit control sum in exact stringified kopecks.
    #[serde(default)]
    pub sum_debit_minor_str: Option<String>,
    /// Optional credit control sum in exact stringified kopecks.
    #[serde(default)]
    pub sum_credit_minor_str: Option<String>,
}

/// Parsed `.afmig` container `manifest.json` matching `extraction-manifest.v1.schema.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfmigManifest {
    /// Semantic version of the extraction manifest schema (`"1.0.0"`).
    #[serde(default)]
    pub schema_version: Option<String>,
    /// Canonical container identifier (`"afmig/1"`).
    #[serde(default, alias = "schema")]
    pub package_format: Option<String>,
    /// Optional unique 1C UUID or 26-char ULID of the extraction run.
    #[serde(default)]
    pub extraction_id: Option<String>,
    /// Optional ISO-8601 UTC seal timestamp.
    #[serde(default)]
    pub extracted_at_utc: Option<String>,
    /// Optional `AiFina_Extractor.epf` release version.
    #[serde(default)]
    pub extractor_version: Option<String>,
    /// Optional 1C donor topology (`ACCOUNTING_SINGLE`, `COMPOSITE_MULTI_BASE`, `OPERATIONAL_ONLY`).
    #[serde(default)]
    pub donor_topology: Option<String>,
    /// Optional structured `donor_infobase` metadata object.
    #[serde(default)]
    pub donor_infobase: Option<serde_json::Value>,
    /// Optional `cutoff_boundary` metadata object.
    #[serde(default)]
    pub cutoff_boundary: Option<serde_json::Value>,
    /// Optional `control_totals` metadata object.
    #[serde(default)]
    pub control_totals: Option<serde_json::Value>,
    /// Declared archive payload files with mandatory expected digests.
    #[serde(default)]
    pub files: Vec<AfmigManifestFile>,
}

impl AfmigManifest {
    fn validate_contract(&self) -> Result<String, XmlXsdError> {
        let pkg_fmt = self
            .package_format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                XmlXsdError::AfmigContainerInvalid(
                    "manifest.json missing required 'package_format' (expected 'afmig/1')"
                        .to_owned(),
                )
            })?;
        if pkg_fmt != "afmig/1" {
            return Err(XmlXsdError::AfmigContainerInvalid(format!(
                "unsupported manifest package_format '{pkg_fmt}' (expected 'afmig/1')"
            )));
        }

        let schema_ver = self
            .schema_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                XmlXsdError::AfmigContainerInvalid(
                    "manifest.json missing required 'schema_version' (expected '1.0.0')".to_owned(),
                )
            })?;
        if schema_ver != "1.0.0" {
            return Err(XmlXsdError::AfmigContainerInvalid(format!(
                "unsupported manifest schema_version '{schema_ver}' (expected '1.0.0')"
            )));
        }

        if self.files.is_empty() {
            return Err(XmlXsdError::AfmigContainerInvalid(
                "manifest.json 'files' array must not be empty".to_owned(),
            ));
        }

        let mut seen = BTreeSet::new();
        for f in &self.files {
            validate_archive_entry_path(&f.archive_path)?;
            if f.archive_path == "manifest.json" {
                return Err(XmlXsdError::AfmigContainerInvalid(
                    "manifest.json must not list itself in 'files'".to_owned(),
                ));
            }
            if !seen.insert(f.archive_path.clone()) {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "duplicate file entry '{}' in manifest.json",
                    f.archive_path
                )));
            }
            let has_sha = f.sha256.as_deref().is_some_and(is_valid_hex_64);
            let has_b3 = f.blake3.as_deref().is_some_and(is_valid_hex_64);
            if f.sha256.is_some() && !has_sha {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "invalid sha256 hex digest for '{}' in manifest.json (expected 64 hex chars)",
                    f.archive_path
                )));
            }
            if f.blake3.is_some() && !has_b3 {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "invalid blake3 hex digest for '{}' in manifest.json (expected 64 hex chars)",
                    f.archive_path
                )));
            }
            if !has_sha && !has_b3 {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "manifest file '{}' must declare a valid 64-hex sha256 or blake3 digest",
                    f.archive_path
                )));
            }
        }

        Ok(format!("{pkg_fmt}@{schema_ver}"))
    }
}

fn is_valid_hex_64(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Unpack policy for `.afmig` containers (`ADR-055`). Caller-supplied values are strictly clamped
/// to the hard ceilings in `ZipGuardPolicy::afmig_strict()` (`128 MiB`, `4096` entries, `50:1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AfmigUnpackPolicy {
    /// Maximum cumulative decompressed bytes (clamped to `<= 128 MiB`).
    pub max_unpacked_bytes: u64,
    /// Maximum compression ratio (clamped to `<= 50:1`).
    pub max_compression_ratio: u64,
    /// Maximum entries in the archive (clamped to `<= 4096`).
    pub max_entries: usize,
    /// Require `manifest.json` to be present and every declared/observed chunk digest to match.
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

impl AfmigUnpackPolicy {
    /// Converts to a `ZipGuardPolicy` strictly clamped to hard `.afmig` ceilings.
    #[must_use]
    pub fn to_clamped_zip_policy(&self) -> ZipGuardPolicy {
        let hard = ZipGuardPolicy::afmig_strict();
        let requested = ZipGuardPolicy {
            max_unpacked_bytes: self.max_unpacked_bytes,
            max_single_entry_bytes: self.max_unpacked_bytes,
            max_compression_ratio: self.max_compression_ratio,
            max_entries: self.max_entries,
            forbid_macros: true,
        };
        requested.clamped_to(hard)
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
    /// Manifest format & schema identifier (e.g. `afmig/1@1.0.0`).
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

// ============================================================================
// True O(1)-Memory Streaming 1C XML Transcoder & EnterpriseData Inspector
// ============================================================================

/// Detects encoding (`UTF-8` vs `windows-1251`) from a bounded initial XML peek buffer,
/// handling deceptive `encoding="UTF-8"` declarations containing CP1251 Cyrillic bytes (`ADR-055`).
fn detect_xml_1c_encoding_from_peek(peek: &[u8]) -> (DetectedEncoding, usize) {
    if peek.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (DetectedEncoding::Utf8Bom, 3);
    }
    let header_len = peek.len().min(512);
    let header_ascii: String = peek[..header_len]
        .iter()
        .map(|&b| if b < 0x80 { char::from(b) } else { ' ' })
        .collect();
    let lower = header_ascii.to_ascii_lowercase();
    if lower.contains("windows-1251") || lower.contains("cp1251") {
        return (DetectedEncoding::Windows1251, 0);
    }
    // Check if the peek prefix is valid UTF-8 (allowing a possibly split multi-byte sequence at
    // the very end of the peek buffer when peek hit the cap).
    let utf8_ok = match std::str::from_utf8(peek) {
        Ok(_) => true,
        Err(err) => err.error_len().is_none() && peek.len() == XML_ENCODING_PEEK_BYTES,
    };
    if utf8_ok {
        (DetectedEncoding::Utf8, 0)
    } else {
        (DetectedEncoding::Windows1251, 0)
    }
}

/// Streaming `Read` adapter that decodes UTF-8 or `windows-1251` and strips illegal XML 1.0
/// control bytes (`< 0x20` other than `\t`, `\n`, `\r`) in `O(1)` memory (`64 KiB` buffers).
struct StreamingXml1cReader<R: Read> {
    inner: R,
    peek_buf: Vec<u8>,
    peek_pos: usize,
    encoding: DetectedEncoding,
    cp1251_decoder: Option<Decoder>,
    in_buf: Vec<u8>,
    out_buf: Vec<u8>,
    out_pos: usize,
    eof: bool,
    sanitized_control_bytes: usize,
}

impl<R: Read> StreamingXml1cReader<R> {
    fn new(mut inner: R) -> Result<Self, XmlXsdError> {
        let mut peek = Vec::with_capacity(XML_ENCODING_PEEK_BYTES);
        let mut tmp = [0u8; 1024];
        while peek.len() < XML_ENCODING_PEEK_BYTES {
            let need = (XML_ENCODING_PEEK_BYTES - peek.len()).min(tmp.len());
            let n = inner.read(&mut tmp[..need]).map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!("I/O error peeking XML header: {err}"))
            })?;
            if n == 0 {
                break;
            }
            peek.extend_from_slice(&tmp[..n]);
        }

        let (encoding, skip_bom) = detect_xml_1c_encoding_from_peek(&peek);
        let cp1251_decoder = if encoding == DetectedEncoding::Windows1251 {
            Some(WINDOWS_1251.new_decoder_without_bom_handling())
        } else {
            None
        };

        Ok(Self {
            inner,
            peek_buf: peek,
            peek_pos: skip_bom,
            encoding,
            cp1251_decoder,
            in_buf: vec![0u8; STREAM_CHUNK_BYTES],
            out_buf: Vec::with_capacity(STREAM_CHUNK_BYTES * 2),
            out_pos: 0,
            eof: false,
            sanitized_control_bytes: 0,
        })
    }

    fn read_raw_chunk(&mut self) -> io::Result<usize> {
        if self.peek_pos < self.peek_buf.len() {
            let avail = self.peek_buf.len() - self.peek_pos;
            let n = avail.min(self.in_buf.len());
            self.in_buf[..n].copy_from_slice(&self.peek_buf[self.peek_pos..self.peek_pos + n]);
            self.peek_pos += n;
            return Ok(n);
        }
        self.inner.read(&mut self.in_buf)
    }

    fn refill(&mut self) -> io::Result<()> {
        self.out_buf.clear();
        self.out_pos = 0;
        if self.eof {
            return Ok(());
        }

        let n = self.read_raw_chunk()?;
        if n == 0 {
            self.eof = true;
            if let Some(ref mut dec) = self.cp1251_decoder {
                let mut tail = [0u8; 64];
                let (_, _, written, _) = dec.decode_to_utf8(&[], &mut tail, true);
                for &b in &tail[..written] {
                    if b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r' {
                        self.sanitized_control_bytes += 1;
                    } else {
                        self.out_buf.push(b);
                    }
                }
            }
            return Ok(());
        }

        if let Some(ref mut dec) = self.cp1251_decoder {
            // Each CP1251 byte expands to at most 2 UTF-8 bytes (3 for replacement).
            let mut decoded = vec![0u8; n.saturating_mul(3).saturating_add(16)];
            let mut src_off = 0usize;
            while src_off < n {
                let (_, read_count, written, _) =
                    dec.decode_to_utf8(&self.in_buf[src_off..n], &mut decoded, false);
                for &b in &decoded[..written] {
                    if b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r' {
                        self.sanitized_control_bytes += 1;
                    } else {
                        self.out_buf.push(b);
                    }
                }
                src_off = src_off.saturating_add(read_count.max(1));
            }
        } else {
            for &b in &self.in_buf[..n] {
                if b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r' {
                    self.sanitized_control_bytes += 1;
                } else {
                    self.out_buf.push(b);
                }
            }
        }

        Ok(())
    }
}

impl<R: Read> Read for StreamingXml1cReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.out_pos >= self.out_buf.len() {
            if self.eof {
                return Ok(0);
            }
            self.refill()?;
        }
        let avail = self.out_buf.len() - self.out_pos;
        let to_copy = avail.min(buf.len());
        buf[..to_copy].copy_from_slice(&self.out_buf[self.out_pos..self.out_pos + to_copy]);
        self.out_pos += to_copy;
        Ok(to_copy)
    }
}

/// Inspects an `EnterpriseData 1.5..1.20` XML stream in strict `O(1)` memory via `quick-xml`
/// streaming, handling UTF-8/CP1251 auto-detection & control-byte sanitization while rejecting
/// `<!DOCTYPE` and `<!ENTITY`.
pub fn inspect_enterprise_data_xml_reader<R: Read>(
    source: R,
) -> Result<EnterpriseDataSummary, XmlXsdError> {
    let xml_stream = StreamingXml1cReader::new(source)?;
    let detected_encoding = xml_stream.encoding.as_label().to_owned();
    let buf_reader = BufReader::with_capacity(STREAM_CHUNK_BYTES, xml_stream);
    let mut reader = Reader::from_reader(buf_reader);
    reader.config_mut().trim_text(true);

    let mut event_buf = Vec::with_capacity(4096);
    let mut depth: usize = 0;
    let mut in_body = false;
    let mut body_depth: usize = 0;
    let mut in_format = false;
    let mut format_version: Option<String> = None;
    let mut object_count: u64 = 0;

    loop {
        event_buf.clear();
        let ev = reader.read_event_into(&mut event_buf).map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!("malformed EnterpriseData XML: {err}"))
        })?;
        match ev {
            Event::Start(ref e) => {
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
            Event::Empty(ref e) => {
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
            Event::Text(ref t) => {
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
                        let ver = trimmed.rsplit('/').next().unwrap_or(trimmed);
                        format_version = Some(ver.to_owned());
                    }
                }
            }
            Event::End(ref e) => {
                let tag = local_name_from_bytes(e.name().as_ref())?;
                if tag == "Format" {
                    in_format = false;
                }
                if in_body && depth == body_depth {
                    in_body = false;
                }
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "DOCTYPE forbidden in EnterpriseData XML".to_owned(),
                ));
            }
            Event::Eof => break,
            _ => {}
        }
        if event_buf.len() > MAX_XML_EVENT_BYTES {
            return Err(XmlXsdError::XmlMalformedOrEncoding(
                "EnterpriseData XML event exceeds 4 MiB ceiling".to_owned(),
            ));
        }
    }

    let sanitized_control_bytes = reader.into_inner().into_inner().sanitized_control_bytes;

    let version = format_version.ok_or_else(|| {
        XmlXsdError::AfmigContainerInvalid(
            "EnterpriseData XML missing Format / FormatVersion header".to_owned(),
        )
    })?;
    validate_enterprise_data_version(&version)?;

    Ok(EnterpriseDataSummary {
        format_version: version,
        detected_encoding,
        object_count,
        sanitized_control_bytes,
    })
}

/// Inspects an `EnterpriseData 1.5..1.20` XML byte slice in streaming O(1) memory.
pub fn inspect_enterprise_data_xml(raw_xml: &[u8]) -> Result<EnterpriseDataSummary, XmlXsdError> {
    inspect_enterprise_data_xml_reader(Cursor::new(raw_xml))
}

fn local_name_from_bytes(raw: &[u8]) -> Result<String, XmlXsdError> {
    let s = std::str::from_utf8(raw).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid UTF-8 XML tag: {err}"))
    })?;
    Ok(s.rsplit_once(':').map_or(s, |(_, local)| local).to_owned())
}

// ============================================================================
// Symlink-Safe Atomic Staging Transaction (Major 6 & Major 7)
// ============================================================================

/// Rejects any pre-existing symlink along every component of `rel_path` under `staging_root`
/// (including both intermediate directories and the final filename!) and ensures any existing
/// ancestor resolves strictly inside `staging_root`.
fn verify_no_symlink_escape(staging_root: &Path, rel_path: &str) -> Result<PathBuf, XmlXsdError> {
    validate_archive_entry_path(rel_path)?;

    let mut cur = staging_root.to_path_buf();
    for segment in rel_path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        cur.push(segment);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                        "symlink destination escape blocked at '{}'",
                        cur.display()
                    )));
                }
                if meta.is_dir() {
                    let canon = fs::canonicalize(&cur).map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to canonicalize staging subdir '{}': {err}",
                            cur.display()
                        ))
                    })?;
                    if !canon.starts_with(staging_root) {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "staging escape blocked for '{rel_path}'"
                        )));
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "failed to stat staging target '{}': {err}",
                    cur.display()
                )));
            }
        }
    }
    Ok(cur)
}

/// Atomic staging transaction: writes streamed chunks into a private temporary directory inside
/// `staging_root` via `create_new(true)`, automatically deletes everything on drop unless
/// `commit()` is called after 100% of manifest & digest verifications pass.
struct StagingTxn<'a> {
    staging_root: &'a Path,
    tmp_dir: PathBuf,
    staged_pairs: Vec<(PathBuf, String)>,
    committed: bool,
}

impl<'a> StagingTxn<'a> {
    fn begin(staging_root: &'a Path) -> Result<Self, XmlXsdError> {
        let seq = STAGING_TXN_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_dir = staging_root.join(format!(".afmig_staging_tmp_{pid}_{seq}"));
        fs::create_dir(&tmp_dir).map_err(|err| {
            XmlXsdError::AfmigContainerInvalid(format!(
                "failed to create atomic staging temp dir '{}': {err}",
                tmp_dir.display()
            ))
        })?;
        Ok(Self {
            staging_root,
            tmp_dir,
            staged_pairs: Vec::new(),
            committed: false,
        })
    }

    fn create_temp_file(&mut self, rel_path: &str) -> Result<File, XmlXsdError> {
        // Pre-validate that final destination has no symlink components.
        let _ = verify_no_symlink_escape(self.staging_root, rel_path)?;

        let idx = self.staged_pairs.len();
        let temp_path = self.tmp_dir.join(format!("chunk_{idx}.part"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|err| {
                XmlXsdError::AfmigContainerInvalid(format!(
                    "failed to create atomic temp file for '{rel_path}': {err}"
                ))
            })?;
        self.staged_pairs.push((temp_path, rel_path.to_owned()));
        Ok(file)
    }

    fn commit(mut self) -> Result<(), XmlXsdError> {
        for (temp_path, rel_path) in &self.staged_pairs {
            let final_dest = verify_no_symlink_escape(self.staging_root, rel_path)?;
            if let Some(parent) = final_dest.parent() {
                fs::create_dir_all(parent).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "failed to create staging parent for '{rel_path}': {err}"
                    ))
                })?;
                let canon_parent = fs::canonicalize(parent).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "failed to canonicalize staging parent for '{rel_path}': {err}"
                    ))
                })?;
                if !canon_parent.starts_with(self.staging_root) {
                    return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                        "staging escape blocked for '{rel_path}'"
                    )));
                }
            }
            // Re-verify final target is not a symlink right before rename.
            if let Ok(meta) = fs::symlink_metadata(&final_dest)
                && (meta.file_type().is_symlink() || meta.is_dir())
            {
                return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                    "refusing to overwrite symlink or directory at '{}'",
                    final_dest.display()
                )));
            }
            fs::rename(temp_path, &final_dest).map_err(|err| {
                XmlXsdError::AfmigContainerInvalid(format!(
                    "failed to atomically commit '{rel_path}' into staging: {err}"
                ))
            })?;
        }
        self.committed = true;
        let _ = fs::remove_dir_all(&self.tmp_dir);
        Ok(())
    }
}

impl Drop for StagingTxn<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_dir_all(&self.tmp_dir);
        }
    }
}

/// Streaming `Read` tee that computes `SHA-256`, `BLAKE3`, byte count, and writes raw bytes to
/// an optional staging file as bytes are consumed by a downstream streaming parser (e.g. `quick-xml`).
struct TeeHashStageReader<'a, R: Read + ?Sized> {
    inner: &'a mut R,
    sha256: &'a mut Sha256,
    blake3: &'a mut blake3::Hasher,
    total_bytes: &'a mut u64,
    out_file: Option<&'a mut File>,
}

impl<R: Read + ?Sized> Read for TeeHashStageReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            let slice = &buf[..n];
            self.sha256.update(slice);
            self.blake3.update(slice);
            if let Some(f) = self.out_file.as_deref_mut() {
                f.write_all(slice)?;
            }
            *self.total_bytes = self
                .total_bytes
                .saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        }
        Ok(n)
    }
}

// ============================================================================
// Public Unpack Entrypoints
// ============================================================================

/// Streams and verifies an `.afmig` container in-memory in O(1) RAM per chunk (computing `SHA-256`
/// and `BLAKE3` on every entry and validating NDJSON / `EnterpriseData` payloads against
/// `manifest.json`).
pub fn unpack_afmig_bytes(
    archive_bytes: &[u8],
    policy: &AfmigUnpackPolicy,
) -> Result<AfmigUnpackReport, XmlXsdError> {
    let len = u64::try_from(archive_bytes.len()).unwrap_or(u64::MAX);
    unpack_afmig_reader_internal(Cursor::new(archive_bytes), len, policy, None)
}

/// Streams, verifies, and atomically extracts an in-memory `.afmig` container into a canonicalized
/// `staging_dir`.
pub fn unpack_afmig_to_staging_dir(
    archive_bytes: &[u8],
    staging_dir: &Path,
    policy: &AfmigUnpackPolicy,
) -> Result<AfmigUnpackReport, XmlXsdError> {
    let canonical_root = prepare_canonical_staging_root(staging_dir)?;
    let len = u64::try_from(archive_bytes.len()).unwrap_or(u64::MAX);
    unpack_afmig_reader_internal(
        Cursor::new(archive_bytes),
        len,
        policy,
        Some(&canonical_root),
    )
}

/// Streams, verifies, and atomically extracts an `.afmig` container directly from an OS file path
/// into `staging_dir` in strict `O(1)` memory (never calls `fs::read` on the archive).
pub fn unpack_afmig_file_to_staging_dir(
    container_path: &Path,
    staging_dir: &Path,
    policy: &AfmigUnpackPolicy,
) -> Result<AfmigUnpackReport, XmlXsdError> {
    let file = File::open(container_path).map_err(|err| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "failed to open .afmig container '{}': {err}",
            container_path.display()
        ))
    })?;
    let archive_len = file
        .metadata()
        .map_err(|err| {
            XmlXsdError::AfmigContainerInvalid(format!(
                "failed to stat .afmig container '{}': {err}",
                container_path.display()
            ))
        })?
        .len();
    let canonical_root = prepare_canonical_staging_root(staging_dir)?;
    unpack_afmig_reader_internal(file, archive_len, policy, Some(&canonical_root))
}

fn prepare_canonical_staging_root(staging_dir: &Path) -> Result<PathBuf, XmlXsdError> {
    fs::create_dir_all(staging_dir).map_err(|err| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "failed to prepare staging directory '{}': {err}",
            staging_dir.display()
        ))
    })?;
    fs::canonicalize(staging_dir).map_err(|err| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "failed to canonicalize staging directory '{}': {err}",
            staging_dir.display()
        ))
    })
}

fn unpack_afmig_reader_internal<R: Read + Seek>(
    reader: R,
    archive_len: u64,
    policy: &AfmigUnpackPolicy,
    staging_root: Option<&Path>,
) -> Result<AfmigUnpackReport, XmlXsdError> {
    // Major 9: Strictly clamp caller policy to hard .afmig ceilings (128 MiB / 4096 entries / 50:1).
    let zip_policy = policy.to_clamped_zip_policy();

    let mut staging_txn = match staging_root {
        Some(root) => Some(StagingTxn::begin(root)?),
        None => None,
    };

    let mut manifest: Option<AfmigManifest> = None;
    let mut chunks: Vec<AfmigChunkReport> = Vec::new();
    let mut observed_by_path: BTreeMap<String, AfmigChunkReport> = BTreeMap::new();

    let summary = stream_zip_reader(reader, archive_len, &zip_policy, |meta, entry_reader| {
        validate_archive_entry_path(&meta.name)?;

        let mut out_file = match staging_txn.as_mut() {
            Some(txn) => Some(txn.create_temp_file(&meta.name)?),
            None => None,
        };

        let mut sha256_hasher = Sha256::new();
        let mut blake3_hasher = blake3::Hasher::new();
        let mut total_bytes: u64 = 0;

        if meta.name == "manifest.json" {
            let mut raw = Vec::new();
            let mut buf = [0u8; STREAM_CHUNK_BYTES];
            loop {
                let n = entry_reader.read(&mut buf).map_err(|err| {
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
            let mut buf_reader = BufReader::with_capacity(STREAM_CHUNK_BYTES, entry_reader);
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
            // Major 8: Stream XML directly through TeeHashStageReader + StreamingXml1cReader in O(1) RAM!
            let tee = TeeHashStageReader {
                inner: entry_reader,
                sha256: &mut sha256_hasher,
                blake3: &mut blake3_hasher,
                total_bytes: &mut total_bytes,
                out_file: out_file.as_mut(),
            };
            let ed = inspect_enterprise_data_xml_reader(tee)?;
            record_count = ed.object_count;
            enterprise_data_version = Some(ed.format_version);
        } else {
            let mut chunk = [0u8; STREAM_CHUNK_BYTES];
            loop {
                let n = entry_reader.read(&mut chunk).map_err(|err| {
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

    // Major 6: Validate manifest contract, mandatory digests, exact 1-to-1 file inventory
    // (rejecting ANY undeclared chunk!), byte lengths, and row counts BEFORE committing staging!
    let manifest_schema = match manifest {
        Some(m) => {
            let schema_label = m.validate_contract()?;
            let declared_paths: BTreeSet<&str> =
                m.files.iter().map(|f| f.archive_path.as_str()).collect();

            // Reject any undeclared file present in the archive!
            for obs_path in observed_by_path.keys() {
                if !declared_paths.contains(obs_path.as_str()) {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "archive contains undeclared file '{obs_path}' not listed in manifest.json"
                    )));
                }
            }

            for declared in &m.files {
                let observed = observed_by_path
                    .get(&declared.archive_path)
                    .ok_or_else(|| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "manifest declares missing file '{}'",
                            declared.archive_path
                        ))
                    })?;
                if let Some(expected_sha) = &declared.sha256
                    && !observed.sha256.eq_ignore_ascii_case(expected_sha.trim())
                {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "SHA-256 mismatch for '{}': expected {expected_sha}, got {}",
                        declared.archive_path, observed.sha256
                    )));
                }
                if let Some(expected_b3) = &declared.blake3
                    && !observed.blake3.eq_ignore_ascii_case(expected_b3.trim())
                {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "BLAKE3 mismatch for '{}': expected {expected_b3}, got {}",
                        declared.archive_path, observed.blake3
                    )));
                }
                if let Some(expected_bytes) = declared.uncompressed_bytes
                    && observed.bytes != expected_bytes
                {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "byte length mismatch for '{}': expected {expected_bytes}, got {}",
                        declared.archive_path, observed.bytes
                    )));
                }
                if let Some(expected_rows) = declared.row_count
                    && observed.record_count != expected_rows
                {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "row count mismatch for '{}': expected {expected_rows}, got {}",
                        declared.archive_path, observed.record_count
                    )));
                }
            }
            schema_label
        }
        None if policy.require_manifest => {
            return Err(XmlXsdError::AfmigContainerInvalid(
                "missing required manifest.json in .afmig container".to_owned(),
            ));
        }
        None => "unmanifested".to_owned(),
    };

    // Only commit verified files into staging_root after ALL checks succeeded!
    if let Some(txn) = staging_txn {
        txn.commit()?;
    }

    Ok(AfmigUnpackReport {
        manifest_schema,
        total_unpacked_bytes: summary.total_unpacked_bytes,
        entry_count: summary.entry_count,
        chunks,
    })
}
