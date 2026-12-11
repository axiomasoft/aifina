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

mod manifest;
pub use manifest::AfmigChunkReport;
pub use manifest::AfmigManifest;
pub use manifest::AfmigManifestFile;
pub use manifest::AfmigUnpackPolicy;
pub use manifest::AfmigUnpackReport;
pub(crate) mod enterprise_data;
pub use enterprise_data::EnterpriseDataSummary;
pub use enterprise_data::inspect_enterprise_data_xml;
pub use enterprise_data::inspect_enterprise_data_xml_reader;
mod destination;
use destination::verify_no_symlink_escape;
mod ndjson;
use ndjson::StreamingNdjsonValidator;
mod staging;
use staging::StagingTxn;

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
