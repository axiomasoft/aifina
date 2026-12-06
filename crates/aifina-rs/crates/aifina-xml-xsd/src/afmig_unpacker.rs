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
/// Hard single XML event / tag byte ceiling enforced BEFORE filling the event buffer (`256 KiB`).
const MAX_XML_EVENT_BYTES: usize = 256 * 1024;
/// Maximum JSON nesting depth allowed in streaming NDJSON validation.
const MAX_JSON_DEPTH: usize = 128;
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

/// `BufRead` adapter that enforces a hard per-event byte budget BEFORE `quick-xml` can grow its
/// internal event buffer beyond `max_event_bytes` (strict O(1) peak RAM regardless of chunk size).
struct BoundedEventBufRead<B> {
    inner: B,
    bytes_in_event: usize,
    max_event_bytes: usize,
}

impl<B> BoundedEventBufRead<B> {
    fn new(inner: B, max_event_bytes: usize) -> Self {
        Self {
            inner,
            bytes_in_event: 0,
            max_event_bytes,
        }
    }

    fn reset_event_budget(&mut self) {
        self.bytes_in_event = 0;
    }

    fn into_inner(self) -> B {
        self.inner
    }
}

impl<B: Read> Read for BoundedEventBufRead<B> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.bytes_in_event > self.max_event_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EnterpriseData XML event exceeds hard 256 KiB ceiling",
            ));
        }
        let remain = self
            .max_event_bytes
            .saturating_sub(self.bytes_in_event)
            .saturating_add(1);
        let cap = buf.len().min(remain);
        let n = self.inner.read(&mut buf[..cap])?;
        self.bytes_in_event = self.bytes_in_event.saturating_add(n);
        if self.bytes_in_event > self.max_event_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EnterpriseData XML event exceeds hard 256 KiB ceiling",
            ));
        }
        Ok(n)
    }
}

impl<B: BufRead> BufRead for BoundedEventBufRead<B> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.bytes_in_event > self.max_event_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EnterpriseData XML event exceeds hard 256 KiB ceiling",
            ));
        }
        let buf = self.inner.fill_buf()?;
        let remain = self
            .max_event_bytes
            .saturating_sub(self.bytes_in_event)
            .saturating_add(1);
        Ok(&buf[..buf.len().min(remain)])
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt);
        self.bytes_in_event = self.bytes_in_event.saturating_add(amt);
    }
}

/// Inspects an `EnterpriseData 1.5..1.20` XML stream in strict `O(1)` memory via `quick-xml`
/// streaming, handling UTF-8/CP1251 auto-detection & control-byte sanitization while rejecting
/// `<!DOCTYPE`, `<!ENTITY`, and single XML events exceeding `MAX_XML_EVENT_BYTES` BEFORE buffer
/// growth.
pub fn inspect_enterprise_data_xml_reader<R: Read>(
    source: R,
) -> Result<EnterpriseDataSummary, XmlXsdError> {
    let xml_stream = StreamingXml1cReader::new(source)?;
    let detected_encoding = xml_stream.encoding.as_label().to_owned();
    let buf_reader = BufReader::with_capacity(STREAM_CHUNK_BYTES, xml_stream);
    let bounded_reader = BoundedEventBufRead::new(buf_reader, MAX_XML_EVENT_BYTES);
    let mut reader = Reader::from_reader(bounded_reader);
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
        if event_buf.capacity() > STREAM_CHUNK_BYTES {
            event_buf.shrink_to(4096);
        }
        reader.get_mut().reset_event_budget();
        let ev = reader.read_event_into(&mut event_buf).map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!("malformed EnterpriseData XML: {err}"))
        })?;
        if reader.get_ref().bytes_in_event > MAX_XML_EVENT_BYTES {
            return Err(XmlXsdError::XmlMalformedOrEncoding(
                "EnterpriseData XML event exceeds hard 256 KiB ceiling".to_owned(),
            ));
        }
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
                            .normalized_value(quick_xml::XmlVersion::default())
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
                                .normalized_value(quick_xml::XmlVersion::default())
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
                    let decoded = t.xml10_content().map_err(|err| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "invalid EnterpriseData text: {err}"
                        ))
                    })?;
                    let text = quick_xml::escape::unescape(&decoded)
                        .map_err(|err| {
                            XmlXsdError::XmlMalformedOrEncoding(format!(
                                "invalid EnterpriseData text entity: {err}"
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
    }

    let sanitized_control_bytes = reader
        .into_inner()
        .into_inner()
        .into_inner()
        .sanitized_control_bytes;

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

/// True `O(1)`-memory streaming RFC 8259 NDJSON validator (zero line buffering, zero DOM
/// allocation): validates UTF-8 and strict RFC 8259 grammar on fixed-size byte chunks while
/// counting non-empty JSONL records.
#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonContainer {
    Array,
    Object,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonNumState {
    AfterMinus,
    LeadingZero,
    IntDigits,
    AfterDot,
    FracDigits,
    AfterExp,
    AfterExpSign,
    ExpDigits,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JsonStreamState {
    LineStart,
    ExpectValue,
    ArrayStart,
    ObjectStart,
    ObjectKey,
    ObjectColon,
    AfterValue,
    InString { is_key: bool },
    InStringEscape { is_key: bool },
    InStringUnicode { is_key: bool, rem: u8 },
    InNumber(JsonNumState),
    InKeyword { target: &'static [u8], pos: usize },
}

struct StreamingNdjsonValidator {
    state: JsonStreamState,
    stack: Vec<JsonContainer>,
    utf8_carry: [u8; 4],
    utf8_carry_len: usize,
    record_count: u64,
}

impl StreamingNdjsonValidator {
    fn new() -> Self {
        Self {
            state: JsonStreamState::LineStart,
            stack: Vec::with_capacity(16),
            utf8_carry: [0u8; 4],
            utf8_carry_len: 0,
            record_count: 0,
        }
    }

    fn validate_utf8_chunk(
        &mut self,
        mut chunk: &[u8],
        entry_name: &str,
    ) -> Result<(), XmlXsdError> {
        if self.utf8_carry_len > 0 {
            let mut combined = [0u8; 8];
            let carry_len = self.utf8_carry_len;
            combined[..carry_len].copy_from_slice(&self.utf8_carry[..carry_len]);
            let take = (4usize.saturating_sub(carry_len)).min(chunk.len());
            combined[carry_len..carry_len + take].copy_from_slice(&chunk[..take]);
            let total = carry_len + take;
            match std::str::from_utf8(&combined[..total]) {
                Ok(_) => {
                    self.utf8_carry_len = 0;
                    chunk = &chunk[take..];
                }
                Err(err) => {
                    if err.valid_up_to() > 0 {
                        let consumed_from_chunk = err.valid_up_to().saturating_sub(carry_len);
                        self.utf8_carry_len = 0;
                        chunk = &chunk[consumed_from_chunk..];
                    } else if err.error_len().is_none() {
                        // Still incomplete multi-byte character (chunk was tiny).
                        self.utf8_carry[..total].copy_from_slice(&combined[..total]);
                        self.utf8_carry_len = total;
                        return Ok(());
                    } else {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "non-UTF-8 NDJSON byte sequence in '{entry_name}'"
                        )));
                    }
                }
            }
        }

        let mut rest = chunk;
        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(_) => break,
                Err(err) => {
                    if err.error_len().is_some() {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "non-UTF-8 NDJSON byte sequence in '{entry_name}'"
                        )));
                    }
                    let tail = &rest[err.valid_up_to()..];
                    if tail.len() > 4 {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "non-UTF-8 NDJSON byte sequence in '{entry_name}'"
                        )));
                    }
                    self.utf8_carry[..tail.len()].copy_from_slice(tail);
                    self.utf8_carry_len = tail.len();
                    rest = &[];
                }
            }
        }
        Ok(())
    }

    fn start_value(&mut self, b: u8, entry_name: &str) -> Result<(), XmlXsdError> {
        match b {
            b'{' => {
                if self.stack.len() >= MAX_JSON_DEPTH {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "NDJSON nesting depth exceeds {MAX_JSON_DEPTH} in '{entry_name}'"
                    )));
                }
                self.stack.push(JsonContainer::Object);
                self.state = JsonStreamState::ObjectStart;
                Ok(())
            }
            b'[' => {
                if self.stack.len() >= MAX_JSON_DEPTH {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "NDJSON nesting depth exceeds {MAX_JSON_DEPTH} in '{entry_name}'"
                    )));
                }
                self.stack.push(JsonContainer::Array);
                self.state = JsonStreamState::ArrayStart;
                Ok(())
            }
            b'"' => {
                self.state = JsonStreamState::InString { is_key: false };
                Ok(())
            }
            b'-' => {
                self.state = JsonStreamState::InNumber(JsonNumState::AfterMinus);
                Ok(())
            }
            b'0' => {
                self.state = JsonStreamState::InNumber(JsonNumState::LeadingZero);
                Ok(())
            }
            b'1'..=b'9' => {
                self.state = JsonStreamState::InNumber(JsonNumState::IntDigits);
                Ok(())
            }
            b't' => {
                self.state = JsonStreamState::InKeyword {
                    target: b"true",
                    pos: 1,
                };
                Ok(())
            }
            b'f' => {
                self.state = JsonStreamState::InKeyword {
                    target: b"false",
                    pos: 1,
                };
                Ok(())
            }
            b'n' => {
                self.state = JsonStreamState::InKeyword {
                    target: b"null",
                    pos: 1,
                };
                Ok(())
            }
            _ => Err(XmlXsdError::AfmigContainerInvalid(format!(
                "invalid JSONL record in '{entry_name}': unexpected token byte 0x{b:02x}"
            ))),
        }
    }

    fn handle_after_value(&mut self, b: u8, entry_name: &str) -> Result<(), XmlXsdError> {
        match b {
            b' ' | b'\t' | b'\r' => Ok(()),
            b'\n' => {
                if self.stack.is_empty() {
                    self.record_count = self.record_count.saturating_add(1);
                    self.state = JsonStreamState::LineStart;
                    Ok(())
                } else {
                    Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "invalid JSONL record in '{entry_name}': unclosed container at newline"
                    )))
                }
            }
            b',' => match self.stack.last() {
                Some(JsonContainer::Array) => {
                    self.state = JsonStreamState::ExpectValue;
                    Ok(())
                }
                Some(JsonContainer::Object) => {
                    self.state = JsonStreamState::ObjectKey;
                    Ok(())
                }
                None => Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "invalid JSONL record in '{entry_name}': unexpected trailing comma"
                ))),
            },
            b']' => {
                if self.stack.last() == Some(&JsonContainer::Array) {
                    let _ = self.stack.pop();
                    self.state = JsonStreamState::AfterValue;
                    Ok(())
                } else {
                    Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "invalid JSONL record in '{entry_name}': mismatched ']'"
                    )))
                }
            }
            b'}' => {
                if self.stack.last() == Some(&JsonContainer::Object) {
                    let _ = self.stack.pop();
                    self.state = JsonStreamState::AfterValue;
                    Ok(())
                } else {
                    Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "invalid JSONL record in '{entry_name}': mismatched '}}'"
                    )))
                }
            }
            _ => Err(XmlXsdError::AfmigContainerInvalid(format!(
                "invalid JSONL record in '{entry_name}': trailing token byte 0x{b:02x}"
            ))),
        }
    }

    fn feed(&mut self, chunk: &[u8], entry_name: &str) -> Result<(), XmlXsdError> {
        self.validate_utf8_chunk(chunk, entry_name)?;
        for &b in chunk {
            match self.state {
                JsonStreamState::LineStart => match b {
                    b' ' | b'\t' | b'\r' | b'\n' => {}
                    _ => self.start_value(b, entry_name)?,
                },
                JsonStreamState::ExpectValue => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b'\n' => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': unexpected newline expecting value"
                        )));
                    }
                    _ => self.start_value(b, entry_name)?,
                },
                JsonStreamState::ArrayStart => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b']' => {
                        let _ = self.stack.pop();
                        self.state = JsonStreamState::AfterValue;
                    }
                    b'\n' => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': unclosed array at newline"
                        )));
                    }
                    _ => self.start_value(b, entry_name)?,
                },
                JsonStreamState::ObjectStart => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b'}' => {
                        let _ = self.stack.pop();
                        self.state = JsonStreamState::AfterValue;
                    }
                    b'"' => self.state = JsonStreamState::InString { is_key: true },
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': expected object key or '}}'"
                        )));
                    }
                },
                JsonStreamState::ObjectKey => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b'"' => self.state = JsonStreamState::InString { is_key: true },
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': expected object key string"
                        )));
                    }
                },
                JsonStreamState::ObjectColon => match b {
                    b' ' | b'\t' | b'\r' => {}
                    b':' => self.state = JsonStreamState::ExpectValue,
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': expected ':' after object key"
                        )));
                    }
                },
                JsonStreamState::AfterValue => self.handle_after_value(b, entry_name)?,
                JsonStreamState::InString { is_key } => match b {
                    b'"' => {
                        self.state = if is_key {
                            JsonStreamState::ObjectColon
                        } else {
                            JsonStreamState::AfterValue
                        };
                    }
                    b'\\' => self.state = JsonStreamState::InStringEscape { is_key },
                    0x00..=0x1F => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': unescaped control char in string"
                        )));
                    }
                    _ => {}
                },
                JsonStreamState::InStringEscape { is_key } => match b {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        self.state = JsonStreamState::InString { is_key };
                    }
                    b'u' => {
                        self.state = JsonStreamState::InStringUnicode { is_key, rem: 4 };
                    }
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': invalid string escape"
                        )));
                    }
                },
                JsonStreamState::InStringUnicode { is_key, rem } => {
                    if !b.is_ascii_hexdigit() {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': invalid \\uXXXX escape"
                        )));
                    }
                    if rem <= 1 {
                        self.state = JsonStreamState::InString { is_key };
                    } else {
                        self.state = JsonStreamState::InStringUnicode {
                            is_key,
                            rem: rem - 1,
                        };
                    }
                }
                JsonStreamState::InKeyword { target, pos } => {
                    if pos < target.len() && b == target[pos] {
                        if pos + 1 == target.len() {
                            self.state = JsonStreamState::AfterValue;
                        } else {
                            self.state = JsonStreamState::InKeyword {
                                target,
                                pos: pos + 1,
                            };
                        }
                    } else {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': malformed literal"
                        )));
                    }
                }
                JsonStreamState::InNumber(ns) => match (ns, b) {
                    (JsonNumState::AfterMinus, b'0') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::LeadingZero);
                    }
                    (JsonNumState::AfterMinus, b'1'..=b'9') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::IntDigits);
                    }
                    (JsonNumState::LeadingZero, b'.') | (JsonNumState::IntDigits, b'.') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::AfterDot);
                    }
                    (JsonNumState::LeadingZero, b'e' | b'E')
                    | (JsonNumState::IntDigits, b'e' | b'E')
                    | (JsonNumState::FracDigits, b'e' | b'E') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::AfterExp);
                    }
                    (JsonNumState::IntDigits, b'0'..=b'9') => {}
                    (JsonNumState::AfterDot, b'0'..=b'9')
                    | (JsonNumState::FracDigits, b'0'..=b'9') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::FracDigits);
                    }
                    (JsonNumState::AfterExp, b'+' | b'-') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::AfterExpSign);
                    }
                    (JsonNumState::AfterExp, b'0'..=b'9')
                    | (JsonNumState::AfterExpSign, b'0'..=b'9')
                    | (JsonNumState::ExpDigits, b'0'..=b'9') => {
                        self.state = JsonStreamState::InNumber(JsonNumState::ExpDigits);
                    }
                    (
                        JsonNumState::LeadingZero
                        | JsonNumState::IntDigits
                        | JsonNumState::FracDigits
                        | JsonNumState::ExpDigits,
                        _,
                    ) => {
                        self.state = JsonStreamState::AfterValue;
                        self.handle_after_value(b, entry_name)?;
                    }
                    _ => {
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "invalid JSONL record in '{entry_name}': malformed number"
                        )));
                    }
                },
            }
        }
        Ok(())
    }

    fn finish(self, entry_name: &str) -> Result<u64, XmlXsdError> {
        if self.utf8_carry_len > 0 {
            return Err(XmlXsdError::AfmigContainerInvalid(format!(
                "truncated UTF-8 sequence at EOF in '{entry_name}'"
            )));
        }
        if !self.stack.is_empty() {
            return Err(XmlXsdError::AfmigContainerInvalid(format!(
                "invalid JSONL record in '{entry_name}': unclosed container at EOF"
            )));
        }
        match self.state {
            JsonStreamState::LineStart => Ok(self.record_count),
            JsonStreamState::AfterValue
            | JsonStreamState::InNumber(
                JsonNumState::LeadingZero
                | JsonNumState::IntDigits
                | JsonNumState::FracDigits
                | JsonNumState::ExpDigits,
            ) => Ok(self.record_count.saturating_add(1)),
            _ => Err(XmlXsdError::AfmigContainerInvalid(format!(
                "invalid JSONL record in '{entry_name}': truncated value at EOF"
            ))),
        }
    }
}

/// Atomic staging transaction: writes streamed chunks into a private temporary directory inside
/// `staging_root` via `create_new(true)`. On `commit()`, performs two-phase validation, backs up
/// any pre-existing destination files into `tmp_dir/.backup`, and rolls back ALL previously
/// published files (restoring backups and removing newly created files/dirs) if ANY step fails,
/// preventing a half-old / half-new staging state.
struct StagingTxn<'a> {
    staging_root: &'a Path,
    tmp_dir: PathBuf,
    staged_pairs: Vec<(PathBuf, String)>,
    published: Vec<(PathBuf, Option<PathBuf>)>,
    created_dirs: Vec<PathBuf>,
    committed: bool,
    preserve_tmp_dir: bool,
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
            published: Vec::new(),
            created_dirs: Vec::new(),
            committed: false,
            preserve_tmp_dir: false,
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

    fn ensure_parent_dirs_tracked(
        &mut self,
        parent: &Path,
        rel_path: &str,
    ) -> Result<(), XmlXsdError> {
        let Ok(rel_parent) = parent.strip_prefix(self.staging_root) else {
            return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                "staging escape blocked for '{rel_path}'"
            )));
        };
        let mut cur = self.staging_root.to_path_buf();
        for comp in rel_parent.components() {
            cur.push(comp);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "staging parent '{}' is a symlink or non-directory",
                            cur.display()
                        )));
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&cur).map_err(|e| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to create staging parent '{}': {e}",
                            cur.display()
                        ))
                    })?;
                    self.created_dirs.push(cur.clone());
                }
                Err(err) => {
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "failed to stat staging parent '{}': {err}",
                        cur.display()
                    )));
                }
            }
        }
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
        Ok(())
    }

    fn rollback(&mut self) {
        while let Some((final_dest, backup_opt)) = self.published.pop() {
            match backup_opt {
                Some(backup_path) => {
                    if fs::rename(&backup_path, &final_dest).is_err() {
                        // Preserve `tmp_dir` and its `.backup` contents so the original file is
                        // never destroyed if the reverse rename fails.
                        self.preserve_tmp_dir = true;
                    }
                }
                None => {
                    let _ = fs::remove_file(&final_dest);
                }
            }
        }
        while let Some(dir) = self.created_dirs.pop() {
            let _ = fs::remove_dir(&dir);
        }
        if !self.preserve_tmp_dir {
            let _ = fs::remove_dir_all(&self.tmp_dir);
        }
    }

    fn commit(mut self) -> Result<(), XmlXsdError> {
        // Phase 0: Pre-validate EVERY destination path before touching any existing file.
        let mut planned: Vec<(PathBuf, PathBuf, String)> =
            Vec::with_capacity(self.staged_pairs.len());
        let mut seen_dests: BTreeSet<PathBuf> = BTreeSet::new();
        for (temp_path, rel_path) in &self.staged_pairs {
            let final_dest = verify_no_symlink_escape(self.staging_root, rel_path)?;
            if !seen_dests.insert(final_dest.clone()) {
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "duplicate staging destination '{rel_path}'"
                )));
            }
            if let Ok(meta) = fs::symlink_metadata(&final_dest)
                && (meta.file_type().is_symlink() || meta.is_dir())
            {
                return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                    "refusing to overwrite symlink or directory at '{}'",
                    final_dest.display()
                )));
            }
            planned.push((temp_path.clone(), final_dest, rel_path.clone()));
        }

        let backup_dir = self.tmp_dir.join(".backup");
        fs::create_dir(&backup_dir).map_err(|err| {
            XmlXsdError::AfmigContainerInvalid(format!(
                "failed to create atomic staging backup dir: {err}"
            ))
        })?;

        // Phase 1: Backup pre-existing files and rename staged files into place. Any failure
        // immediately rolls back ALL previously published files to their exact prior state.
        for (idx, (temp_path, final_dest, rel_path)) in planned.into_iter().enumerate() {
            if let Some(parent) = final_dest.parent()
                && let Err(err) = self.ensure_parent_dirs_tracked(parent, &rel_path)
            {
                self.rollback();
                return Err(err);
            }

            let backup_path = match fs::symlink_metadata(&final_dest) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || meta.is_dir() {
                        self.rollback();
                        return Err(XmlXsdError::ZipBombOrPathTraversal(format!(
                            "refusing to overwrite symlink or directory at '{}'",
                            final_dest.display()
                        )));
                    }
                    let bak = backup_dir.join(format!("orig_{idx}.bak"));
                    if let Err(err) = fs::rename(&final_dest, &bak) {
                        self.rollback();
                        return Err(XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to back up existing '{rel_path}' during atomic commit: {err}"
                        )));
                    }
                    Some(bak)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                Err(err) => {
                    self.rollback();
                    return Err(XmlXsdError::AfmigContainerInvalid(format!(
                        "failed to stat destination '{rel_path}' during atomic commit: {err}"
                    )));
                }
            };

            if let Err(err) = fs::rename(&temp_path, &final_dest) {
                if let Some(ref bak) = backup_path
                    && fs::rename(bak, &final_dest).is_err()
                {
                    self.preserve_tmp_dir = true;
                }
                self.rollback();
                let backup_note = if self.preserve_tmp_dir {
                    format!(
                        " (rollback restore failed; backup preserved in '{}')",
                        self.tmp_dir.display()
                    )
                } else {
                    String::new()
                };
                return Err(XmlXsdError::AfmigContainerInvalid(format!(
                    "failed to atomically commit '{rel_path}' into staging: {err}{backup_note}"
                )));
            }

            self.published.push((final_dest, backup_path));
        }

        // Phase 2: All files published cleanly — discard backups and temp directory.
        self.committed = true;
        let _ = fs::remove_dir_all(&self.tmp_dir);
        Ok(())
    }
}

impl Drop for StagingTxn<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.rollback();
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
    if !policy.require_manifest {
        return Err(XmlXsdError::AfmigContainerInvalid(
            "require_manifest=false is forbidden: .afmig containers unconditionally require manifest.json with verified digests"
                .to_owned(),
        ));
    }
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
            let mut validator = StreamingNdjsonValidator::new();
            let mut chunk = [0u8; STREAM_CHUNK_BYTES];
            loop {
                let n = entry_reader.read(&mut chunk).map_err(|err| {
                    XmlXsdError::AfmigContainerInvalid(format!(
                        "I/O error streaming NDJSON '{}': {err}",
                        meta.name
                    ))
                })?;
                if n == 0 {
                    break;
                }
                let slice = &chunk[..n];
                sha256_hasher.update(slice);
                blake3_hasher.update(slice);
                if let Some(f) = out_file.as_mut() {
                    f.write_all(slice).map_err(|err| {
                        XmlXsdError::AfmigContainerInvalid(format!(
                            "failed to write staged NDJSON '{}': {err}",
                            meta.name
                        ))
                    })?;
                }
                total_bytes = total_bytes.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
                validator.feed(slice, &meta.name)?;
            }
            record_count = validator.finish(&meta.name)?;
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
        None => {
            return Err(XmlXsdError::AfmigContainerInvalid(
                "missing required manifest.json in .afmig container".to_owned(),
            ));
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_txn_commit_rolls_back_all_published_files_on_mid_commit_failure()
    -> Result<(), String> {
        let seq = STAGING_TXN_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "aifina_staging_rollback_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let canon_root = fs::canonicalize(&root).map_err(|e| e.to_string())?;

        // Pre-existing file `existing.jsonl` that must be restored verbatim if commit fails on file #3.
        let existing_path = canon_root.join("existing.jsonl");
        fs::write(&existing_path, b"OLD_DATA_V1\n").map_err(|e| e.to_string())?;

        let mut txn = StagingTxn::begin(&canon_root).map_err(|e| e.to_string())?;
        {
            let mut f1 = txn
                .create_temp_file("existing.jsonl")
                .map_err(|e| e.to_string())?;
            f1.write_all(b"NEW_DATA_V2\n").map_err(|e| e.to_string())?;
            let mut f2 = txn
                .create_temp_file("sub/brand_new.jsonl")
                .map_err(|e| e.to_string())?;
            f2.write_all(b"BRAND_NEW\n").map_err(|e| e.to_string())?;
            let mut f3 = txn
                .create_temp_file("third_fails.jsonl")
                .map_err(|e| e.to_string())?;
            f3.write_all(b"THIRD\n").map_err(|e| e.to_string())?;
        }

        // Sabotage the 3rd staged temp file so Phase 1 succeeds on files #1 and #2, then fails on #3!
        let third_temp = txn.staged_pairs[2].0.clone();
        fs::remove_file(&third_temp).map_err(|e| e.to_string())?;

        let err = txn
            .commit()
            .err()
            .ok_or_else(|| "commit must fail when 3rd rename fails".to_owned())?;
        assert!(matches!(err, XmlXsdError::AfmigContainerInvalid(_)));

        // File #1 MUST still contain OLD_DATA_V1 (rolled back from backup), NOT NEW_DATA_V2!
        let restored = fs::read(&existing_path).map_err(|e| e.to_string())?;
        assert_eq!(restored, b"OLD_DATA_V1\n");
        // File #2 and its newly created parent directory MUST be completely gone!
        assert!(!canon_root.join("sub/brand_new.jsonl").exists());
        assert!(!canon_root.join("sub").exists());
        assert!(!canon_root.join("third_fails.jsonl").exists());

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn streaming_xml_rejects_oversized_event_before_consuming_full_stream() -> Result<(), String> {
        struct CountingGiantXml {
            pos: usize,
            bytes_read: usize,
        }
        impl Read for CountingGiantXml {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                const PREFIX: &[u8] =
                    b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><Message><Format>1.16</Format><Body><Big>";
                const TOTAL_A: usize = 4 * 1024 * 1024;
                let mut written = 0;
                while written < buf.len() {
                    if self.pos < PREFIX.len() {
                        buf[written] = PREFIX[self.pos];
                        self.pos += 1;
                        written += 1;
                    } else if self.pos < PREFIX.len() + TOTAL_A {
                        buf[written] = b'A';
                        self.pos += 1;
                        written += 1;
                    } else {
                        break;
                    }
                }
                self.bytes_read += written;
                Ok(written)
            }
        }

        let mut src = CountingGiantXml {
            pos: 0,
            bytes_read: 0,
        };
        let err = inspect_enterprise_data_xml_reader(&mut src)
            .err()
            .ok_or_else(|| "4 MiB single XML event must be rejected".to_owned())?;
        assert!(matches!(err, XmlXsdError::XmlMalformedOrEncoding(_)));
        // Must abort right around MAX_XML_EVENT_BYTES + BufReader chunk, well below the 4 MiB payload!
        assert!(
            src.bytes_read < 512 * 1024,
            "stream consumed {} bytes instead of aborting early at MAX_XML_EVENT_BYTES",
            src.bytes_read
        );
        Ok(())
    }

    #[test]
    fn streaming_ndjson_validates_large_line_in_constant_memory_and_rejects_malformed()
    -> Result<(), String> {
        let mut v = StreamingNdjsonValidator::new();
        v.feed(b"{\"id\":1,\"name\":\"\xD0\x9E\xD0\x9E\xD0\x9E ", "a.jsonl")
            .map_err(|e| e.to_string())?;
        // Split a 2-byte UTF-8 Cyrillic char across chunk boundary (`\xD0` | `\x90` = 'А').
        v.feed(b"\xD0", "a.jsonl").map_err(|e| e.to_string())?;
        v.feed(
            b"\x90\",\"amt\":-12.5e+2,\"ok\":true,\"n\":null}\n",
            "a.jsonl",
        )
        .map_err(|e| e.to_string())?;
        // 2nd record: 1 MiB single JSON string fed in 16 KiB slices (O(1) RAM!).
        v.feed(b"{\"blob\":\"", "a.jsonl")
            .map_err(|e| e.to_string())?;
        let slice_a = [b'x'; 16 * 1024];
        for _ in 0..64 {
            v.feed(&slice_a, "a.jsonl").map_err(|e| e.to_string())?;
        }
        v.feed(b"\"}\n", "a.jsonl").map_err(|e| e.to_string())?;
        let count = v.finish("a.jsonl").map_err(|e| e.to_string())?;
        assert_eq!(count, 2);

        // Trailing garbage on line rejected.
        let mut bad = StreamingNdjsonValidator::new();
        assert!(bad.feed(b"{\"a\":1} {\"b\":2}\n", "bad.jsonl").is_err());
        // Invalid UTF-8 rejected.
        let mut bad_utf8 = StreamingNdjsonValidator::new();
        assert!(bad_utf8.feed(b"{\"a\":\"\xFF\"}\n", "bad.jsonl").is_err());
        Ok(())
    }

    #[test]
    fn staging_txn_rollback_preserves_tmp_dir_backup_when_restore_rename_fails()
    -> Result<(), String> {
        let base = std::env::temp_dir().join(format!(
            "afmig_rollback_preserve_test_{}_{}",
            std::process::id(),
            STAGING_TXN_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&base).map_err(|e| e.to_string())?;
        let orig_dir = base.join("sub");
        fs::create_dir_all(&orig_dir).map_err(|e| e.to_string())?;
        let final_dest = orig_dir.join("data.jsonl");
        let original_payload = b"{\"original\":true}\n";
        fs::write(&final_dest, original_payload).map_err(|e| e.to_string())?;

        let (tmp_dir_path, backup_path) = {
            let mut txn = StagingTxn::begin(&base).map_err(|e| e.to_string())?;
            let backup_dir = txn.tmp_dir.join(".backup");
            fs::create_dir(&backup_dir).map_err(|e| e.to_string())?;
            let bak = backup_dir.join("orig_0.bak");
            fs::rename(&final_dest, &bak).map_err(|e| e.to_string())?;
            // Simulate a non-empty directory occupying `final_dest` so reverse `fs::rename` fails.
            fs::create_dir(&final_dest).map_err(|e| e.to_string())?;
            fs::write(final_dest.join("blocker"), b"x").map_err(|e| e.to_string())?;
            txn.published.push((final_dest.clone(), Some(bak.clone())));

            let saved_tmp = txn.tmp_dir.clone();
            txn.rollback();
            assert!(
                txn.preserve_tmp_dir,
                "rollback must record failure when backup rename fails"
            );
            (saved_tmp, bak)
            // `txn` drops here and calls `rollback()` a second time; backup MUST still survive!
        };

        assert!(
            tmp_dir_path.exists(),
            "tmp_dir with backup must NOT be deleted when rollback rename fails"
        );
        let recovered = fs::read(&backup_path).map_err(|e| e.to_string())?;
        assert_eq!(recovered.as_slice(), original_payload);

        let _ = fs::remove_dir_all(&base);
        Ok(())
    }
}
