//! Resumable 1 MiB chunked CAS store (`HEAD`, `PATCH` with `X-Chunk-Blake3`, data-first
//! `fsync`, full-blob BLAKE3 atomic promote, `GET Range` slicing, and strict tenant filesystem
//! isolation rejecting all traversal / malformed identifiers fail-closed).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use aifina_core::{PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

/// Resumable CAS chunk ceiling (`1 MiB`).
pub const CAS_CHUNK_BYTES: usize = 1_048_576;

/// Validates `org_id` strictly as a canonical `org_<ULID>` single path component.
pub fn validate_cas_org_id(org_id: &str) -> Result<(), ProblemDetails> {
    PrefixedUlid::parse_with_prefix("org", org_id).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "invalid CAS organization identifier",
        )
    })?;
    Ok(())
}

/// Validates `upload_id` strictly as a single safe identifier (`1..=128` `[A-Za-z0-9_-]`, 0 dots/slashes).
pub fn validate_cas_upload_id(upload_id: &str) -> Result<(), ProblemDetails> {
    if upload_id.is_empty()
        || upload_id.len() > 128
        || !upload_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "invalid CAS uploadId: only [A-Za-z0-9_-]{1,128} permitted",
        ));
    }
    Ok(())
}

/// Validates a 256-bit BLAKE3 hex digest strictly (`^[0-9a-fA-F]{64}$`) and returns lowercase hex.
pub fn validate_cas_blake3_hex(hex_str: &str) -> Result<String, ProblemDetails> {
    if hex_str.len() != 64 || !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "invalid CAS BLAKE3 digest: expected exactly 64 hex characters",
        ));
    }
    Ok(hex_str.to_ascii_lowercase())
}

/// Verifies `X-Chunk-Blake3` and chunk size `1..=1 MiB` before persisting chunk bytes.
pub fn verify_cas_chunk_blake3(chunk: &[u8], expected_hex: &str) -> Result<(), &'static str> {
    if chunk.is_empty() || chunk.len() > CAS_CHUNK_BYTES {
        return Err("aifina.cas.invalid_chunk_size");
    }
    if expected_hex.len() != 64 || !expected_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("aifina.cas.chunk_blake3_mismatch");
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
    /// Upload ID.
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

    fn org_dir_checked(&self, org_id: &str) -> Result<PathBuf, ProblemDetails> {
        validate_cas_org_id(org_id)?;
        let org_dir = self.root_dir.join(org_id);
        if org_dir.parent() != Some(self.root_dir.as_path()) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "CAS org path escaped store root",
            ));
        }
        Ok(org_dir)
    }

    fn part_path_checked(&self, org_id: &str, upload_id: &str) -> Result<PathBuf, ProblemDetails> {
        let org_dir = self.org_dir_checked(org_id)?;
        validate_cas_upload_id(upload_id)?;
        let p = org_dir.join(format!("{upload_id}.part"));
        if p.parent() != Some(org_dir.as_path()) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "CAS upload path escaped org directory",
            ));
        }
        Ok(p)
    }

    /// Validated final blob path strictly confined inside `<root_dir>/<org_id>/<blake3_hex>.blob`.
    pub fn final_blob_path_checked(
        &self,
        org_id: &str,
        blake3_hex: &str,
    ) -> Result<PathBuf, ProblemDetails> {
        let org_dir = self.org_dir_checked(org_id)?;
        let clean_hex = validate_cas_blake3_hex(blake3_hex)?;
        let p = org_dir.join(format!("{clean_hex}.blob"));
        if p.parent() != Some(org_dir.as_path()) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "CAS blob path escaped org directory",
            ));
        }
        Ok(p)
    }

    /// Returns the total byte length of a finalized blob strictly within `org_id`'s directory.
    pub fn blob_len(&self, org_id: &str, blake3_hex: &str) -> Result<u64, ProblemDetails> {
        let path = self.final_blob_path_checked(org_id, blake3_hex)?;
        let meta = fs::metadata(&path).map_err(|_| {
            ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("CAS blob `{blake3_hex}` not found"),
            )
        })?;
        Ok(meta.len())
    }

    /// Initiates or deduplicates a resumable upload session.
    pub fn init_upload(
        &self,
        org_id: &str,
        upload_id: &str,
        expected_blake3_hex: &str,
        total_bytes: u64,
    ) -> Result<CasUploadMeta, ProblemDetails> {
        validate_cas_upload_id(upload_id)?;
        let clean_hex = validate_cas_blake3_hex(expected_blake3_hex)?;
        let final_path = self.final_blob_path_checked(org_id, &clean_hex)?;
        let dedup = final_path.is_file();
        let meta = CasUploadMeta {
            org_id: org_id.to_owned(),
            upload_id: upload_id.to_owned(),
            expected_blake3_hex: clean_hex,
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
        validate_cas_org_id(org_id)?;
        validate_cas_upload_id(upload_id)?;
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
        validate_cas_org_id(org_id)?;
        validate_cas_upload_id(upload_id)?;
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

        let part = self.part_path_checked(org_id, upload_id)?;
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
            let final_p = self.final_blob_path_checked(org_id, &meta.expected_blake3_hex)?;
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
        let path = self.final_blob_path_checked(org_id, blake3_hex)?;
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

#[cfg(test)]
mod tests {
    use super::ResumableCasStore;

    #[test]
    fn cas_rejects_path_traversal_and_malformed_digests() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("aifina-cas-iso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ResumableCasStore::new(&dir)?;
        let org_a = "org_01J00000000000000000000001";
        let org_b = "org_01J00000000000000000000002";
        let secret_hex = blake3::hash(b"org-b-secret").to_hex().to_string();

        // Write a real blob into org_b
        let m = store
            .init_upload(org_b, "up_secret", &secret_hex, 12)
            .map_err(|p| p.detail)?;
        assert!(!m.complete);
        let m2 = store
            .patch_chunk(org_b, "up_secret", 0, b"org-b-secret", &secret_hex)
            .map_err(|p| p.detail)?;
        assert!(m2.complete);

        // Org A tries traversal in upload_id and blob_id -> MUST be rejected with 400!
        let bad_up = store.init_upload(
            org_a,
            "../org_01J00000000000000000000002/x",
            &secret_hex,
            12,
        );
        assert!(bad_up.is_err());
        let bad_blob = store.read_blob_slice(org_a, &format!("../{org_b}/{secret_hex}"), 0, 5);
        assert!(bad_blob.is_err());
        let bad_len = store.blob_len(org_a, &format!("../{org_b}/{secret_hex}"));
        assert!(bad_len.is_err());
        let bad_hex = store.init_upload(org_a, "up_ok", "not-a-hex-digest", 10);
        assert!(bad_hex.is_err());
        let bad_org = store.init_upload("../escape", "up_ok", &secret_hex, 10);
        assert!(bad_org.is_err());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
