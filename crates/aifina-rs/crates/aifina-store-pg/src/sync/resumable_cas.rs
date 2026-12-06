//! Resumable 1 MiB chunked CAS store (`HEAD`, `PATCH` with `X-Chunk-Blake3`, data-first
//! `fsync`, full-blob BLAKE3 atomic promote, and `GET Range` slicing).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

/// Resumable CAS chunk ceiling (`1 MiB`).
pub const CAS_CHUNK_BYTES: usize = 1_048_576;

/// Verifies `X-Chunk-Blake3` and chunk size `1..=1 MiB` before persisting chunk bytes.
pub fn verify_cas_chunk_blake3(chunk: &[u8], expected_hex: &str) -> Result<(), &'static str> {
    if chunk.is_empty() || chunk.len() > CAS_CHUNK_BYTES {
        return Err("aifina.cas.invalid_chunk_size");
    }
    let actual = blake3::hash(chunk).to_hex();
    if actual.as_str() != expected_hex.to_ascii_lowercase() {
        return Err("aifina.cas.chunk_blake3_mismatch");
    }
    Ok(())
}

/// Upload metadata tracked by [`ResumableCasStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CasUploadMeta {
    /// Owning org ID.
    pub org_id: String,
    /// Upload ID / expected full-blob BLAKE3 hex.
    pub upload_id: String,
    /// Expected full-blob BLAKE3 hex.
    pub expected_blake3_hex: String,
    /// Expected total byte size.
    pub total_bytes: u64,
    /// Confirmed durable byte offset (`Upload-Offset`).
    pub confirmed_offset: u64,
    /// Whether upload completed and promoted atomically.
    pub complete: bool,
}

/// `HEAD` status returned by [`ResumableCasStore::head_upload`].
pub type CasHeadState = CasUploadMeta;

/// Disk-backed resumable 1 MiB CAS upload & range download store (data-first `fsync`, receipt-second).
pub struct ResumableCasStore {
    root_dir: PathBuf,
    sessions: Mutex<HashMap<(String, String), CasUploadMeta>>,
}

impl ResumableCasStore {
    /// Creates a resumable CAS store rooted at `root_dir`.
    pub fn new(root_dir: impl Into<PathBuf>) -> Result<Self, String> {
        let root_dir = root_dir.into();
        fs::create_dir_all(&root_dir).map_err(|e| format!("cas dir create failed: {e}"))?;
        Ok(Self {
            root_dir,
            sessions: Mutex::new(HashMap::new()),
        })
    }

    fn part_path(&self, org_id: &str, upload_id: &str) -> PathBuf {
        self.root_dir.join(org_id).join(format!("{upload_id}.part"))
    }

    /// Final blob path for `(org_id, blake3_hex)`.
    #[must_use]
    pub fn final_blob_path(&self, org_id: &str, blake3_hex: &str) -> PathBuf {
        self.root_dir
            .join(org_id)
            .join(format!("{blake3_hex}.blob"))
    }

    /// Initiates or deduplicates a resumable upload session.
    pub fn init_upload(
        &self,
        org_id: &str,
        upload_id: &str,
        expected_blake3_hex: &str,
        total_bytes: u64,
    ) -> Result<CasUploadMeta, ProblemDetails> {
        let final_path = self.final_blob_path(org_id, expected_blake3_hex);
        let dedup = final_path.is_file();
        let meta = CasUploadMeta {
            org_id: org_id.to_owned(),
            upload_id: upload_id.to_owned(),
            expected_blake3_hex: expected_blake3_hex.to_ascii_lowercase(),
            total_bytes,
            confirmed_offset: if dedup { total_bytes } else { 0 },
            complete: dedup,
        };
        let mut g = self.sessions.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", "cas lock poisoned")
        })?;
        Ok(g.entry((org_id.to_owned(), upload_id.to_owned()))
            .or_insert(meta)
            .clone())
    }

    /// Returns `HEAD` state (`Upload-Offset`, `Upload-Complete`).
    pub fn head_upload(
        &self,
        org_id: &str,
        upload_id: &str,
    ) -> Result<CasHeadState, ProblemDetails> {
        let g = self.sessions.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", "cas lock poisoned")
        })?;
        g.get(&(org_id.to_owned(), upload_id.to_owned()))
            .cloned()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.resource.not_found",
                    format!("upload `{upload_id}` not found"),
                )
            })
    }

    /// Validates `offset` and `X-Chunk-Blake3`, fsyncs chunk into `.part` (data-first),
    /// and promotes atomically after final-blob BLAKE3 verification.
    pub fn patch_chunk(
        &self,
        org_id: &str,
        upload_id: &str,
        offset: u64,
        chunk: &[u8],
        chunk_blake3_hex: &str,
    ) -> Result<CasUploadMeta, ProblemDetails> {
        if let Err(code) = verify_cas_chunk_blake3(chunk, chunk_blake3_hex) {
            return Err(ProblemDetails::from_code(
                code,
                "CAS chunk validation failed",
            ));
        }
        let mut meta = self.head_upload(org_id, upload_id)?;
        if meta.complete {
            return Ok(meta);
        }
        if offset != meta.confirmed_offset
            || offset.saturating_add(chunk.len() as u64) > meta.total_bytes
        {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!(
                    "offset mismatch: got {offset}, expected {}",
                    meta.confirmed_offset
                ),
            )
            .with_status(409));
        }

        let part = self.part_path(org_id, upload_id);
        if let Some(parent) = part.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
            })?;
        }
        let mut f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&part)
            .map_err(|e| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
            })?;
        f.seek(SeekFrom::Start(offset))
            .and_then(|_| f.write_all(chunk))
            .and_then(|_| f.sync_all())
            .map_err(|e| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
            })?;

        meta.confirmed_offset = offset + chunk.len() as u64;
        if meta.confirmed_offset == meta.total_bytes {
            let mut hasher = blake3::Hasher::new();
            let mut buf = vec![0u8; 65_536];
            let mut rf = File::open(&part).map_err(|e| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
            })?;
            loop {
                let n = rf.read(&mut buf).map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
                })?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            if hasher.finalize().to_hex().as_str() != meta.expected_blake3_hex {
                return Err(ProblemDetails::from_code(
                    "aifina.cas.chunk_blake3_mismatch",
                    "final assembled CAS blob BLAKE3 mismatch",
                ));
            }
            let final_p = self.final_blob_path(org_id, &meta.expected_blake3_hex);
            fs::rename(&part, &final_p).map_err(|e| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
            })?;
            meta.complete = true;
        }
        let mut g = self.sessions.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", "cas lock poisoned")
        })?;
        g.insert((org_id.to_owned(), upload_id.to_owned()), meta.clone());
        Ok(meta)
    }

    /// Reads an exact byte slice `[start, end_inclusive]` from a completed blob.
    pub fn read_blob_slice(
        &self,
        org_id: &str,
        blake3_hex: &str,
        start: u64,
        end_inc: u64,
    ) -> Result<Vec<u8>, ProblemDetails> {
        let path = self.final_blob_path(org_id, &blake3_hex.to_ascii_lowercase());
        let mut f = File::open(&path).map_err(|_| {
            ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("blob `{blake3_hex}` not found"),
            )
        })?;
        let len = f
            .metadata()
            .map_err(|e| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
            })?
            .len();
        if start >= len || end_inc < start || end_inc >= len {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "range not satisfiable",
            )
            .with_status(416));
        }
        let count = usize::try_from(end_inc - start + 1).unwrap_or(0);
        let mut buf = vec![0u8; count];
        f.seek(SeekFrom::Start(start))
            .and_then(|_| f.read_exact(&mut buf))
            .map_err(|e| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
            })?;
        Ok(buf)
    }
}
