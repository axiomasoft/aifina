//! Content-addressed `.atcp/2.0` pack CAS store (`blobs/sha256/<first2>/<sha256>.zst`),
//! deterministic 64-chunk dictionary index (`CHUNKED_DICT_SHARDS = 64`), and period-pinning GC.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use aifina_core::canonicalize_jcs_bytes;
use aifina_ports::ChunkedDictIndexEntry;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Canonical number of deterministic dictionary chunks for incremental CAS delta downloads.
pub const CHUNKED_DICT_SHARDS: u32 = 64;

/// Errors returned by [`PackCasStore`] and [`crate::OfflineTufAttestationCache`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PackCasError {
    /// Invalid lowercase 64-char SHA-256 hex digest.
    #[error("invalid CAS sha256 digest `{0}`")]
    InvalidDigest(String),
    /// Blob missing from CAS directory.
    #[error("CAS blob not found: {0}")]
    BlobNotFound(String),
    /// Decompressed blob bytes failed SHA-256 integrity verification.
    #[error("CAS blob digest mismatch: expected={expected}, actual={actual}")]
    DigestMismatch {
        /// Expected SHA-256 hex digest.
        expected: String,
        /// Recomputed SHA-256 hex digest.
        actual: String,
    },
    /// Offline TUF attestation record failed HMAC or monotonicity checks.
    #[error("offline TUF attestation rejected: {0}")]
    AttestationInvalid(String),
    /// Filesystem or zstd codec error.
    #[error("CAS I/O error: {0}")]
    Io(String),
}

/// Validates and normalizes a 64-character SHA-256 hex digest.
pub fn validate_sha256_hex(hex_str: &str) -> Result<String, PackCasError> {
    if hex_str.len() != 64 || !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(PackCasError::InvalidDigest(hex_str.to_owned()));
    }
    Ok(hex_str.to_ascii_lowercase())
}

/// Computes the canonical relative CAS path `blobs/sha256/<first2>/<sha256>.zst`.
pub fn cas_blob_relative_path(sha256_hex: &str) -> Result<PathBuf, PackCasError> {
    let clean = validate_sha256_hex(sha256_hex)?;
    let prefix = &clean[..2];
    Ok(PathBuf::from("blobs")
        .join("sha256")
        .join(prefix)
        .join(format!("{clean}.zst")))
}

/// Reference to a stored content-addressed blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredCasBlob {
    /// Lowercase SHA-256 hex digest of uncompressed content.
    pub sha256_hex: String,
    /// Uncompressed content byte length.
    pub raw_size_bytes: u64,
    /// Zstandard compressed byte length on disk.
    pub compressed_size_bytes: u64,
    /// Relative path `blobs/sha256/<first2>/<sha256>.zst`.
    pub relative_path: String,
}

/// 64-chunk deterministic dictionary index stored over [`PackCasStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkedDictionaryIndex {
    /// Logical dictionary identifier (e.g. `"okved2"`).
    pub dict_key: String,
    /// Always [`CHUNKED_DICT_SHARDS`] (`64`).
    pub chunk_count: u32,
    /// Ordered 64 chunk entries pointing to content-addressed CAS blobs.
    pub chunks: Vec<ChunkedDictIndexEntry>,
}

impl ChunkedDictionaryIndex {
    /// Returns the chunk indices whose `blob_sha256_hex` differs from `other` (incremental delta sync).
    #[must_use]
    pub fn diff_changed_chunks(&self, other: &Self) -> Vec<u32> {
        let existing: BTreeMap<u32, &str> = self
            .chunks
            .iter()
            .map(|c| (c.chunk_index, c.blob_sha256_hex.as_str()))
            .collect();
        other
            .chunks
            .iter()
            .filter(|c| existing.get(&c.chunk_index) != Some(&c.blob_sha256_hex.as_str()))
            .map(|c| c.chunk_index)
            .collect()
    }
}

/// Port queried by [`PackCasStore::garbage_collect`] to protect bitemporal period-pinned packs.
pub trait PeriodPinnedPackProvider: Send + Sync {
    /// Returns every lowercase SHA-256 blob digest referenced by active or historical period pins.
    fn pinned_blob_digests(&self) -> Result<BTreeSet<String>, PackCasError>;
}

/// Summary returned by [`PackCasStore::garbage_collect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackCasGcReport {
    /// Number of unreferenced blobs deleted from disk.
    pub deleted_blobs: usize,
    /// Number of blobs retained because they were active or period-pinned.
    pub retained_blobs: usize,
    /// Total compressed bytes reclaimed.
    pub reclaimed_bytes: u64,
}

/// Content-addressed `.atcp/2.0` blob store (`blobs/sha256/<first2>/<sha256>.zst`).
#[derive(Debug, Clone)]
pub struct PackCasStore {
    root_dir: PathBuf,
    zstd_level: i32,
}

impl PackCasStore {
    /// Creates a CAS store rooted at `root_dir` (default Zstandard compression level 3).
    pub fn new(root_dir: impl Into<PathBuf>) -> Result<Self, PackCasError> {
        let root_dir = root_dir.into();
        fs::create_dir_all(root_dir.join("blobs").join("sha256"))
            .map_err(|e| PackCasError::Io(e.to_string()))?;
        Ok(Self {
            root_dir,
            zstd_level: 3,
        })
    }

    /// Returns the absolute filesystem path for `sha256_hex` under `blobs/sha256/<first2>/<sha256>.zst`.
    pub fn blob_path(&self, sha256_hex: &str) -> Result<PathBuf, PackCasError> {
        Ok(self.root_dir.join(cas_blob_relative_path(sha256_hex)?))
    }

    /// Compresses `raw_bytes` with Zstandard and persists it atomically under its SHA-256 digest.
    pub fn put_blob(&self, raw_bytes: &[u8]) -> Result<StoredCasBlob, PackCasError> {
        let sha256_hex = hex::encode(Sha256::digest(raw_bytes));
        let rel = cas_blob_relative_path(&sha256_hex)?;
        let dest = self.root_dir.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| PackCasError::Io(e.to_string()))?;
        }
        let compressed = zstd::bulk::compress(raw_bytes, self.zstd_level)
            .map_err(|e| PackCasError::Io(format!("zstd compress failed: {e}")))?;
        if !dest.exists() {
            write_atomic(&dest, &compressed)?;
        }
        Ok(StoredCasBlob {
            sha256_hex,
            raw_size_bytes: u64::try_from(raw_bytes.len()).unwrap_or(u64::MAX),
            compressed_size_bytes: u64::try_from(compressed.len()).unwrap_or(u64::MAX),
            relative_path: rel.to_string_lossy().replace('\\', "/"),
        })
    }

    /// Reads, decompresses, and verifies the SHA-256 digest of a stored CAS blob.
    pub fn get_blob(&self, sha256_hex: &str) -> Result<Vec<u8>, PackCasError> {
        let clean = validate_sha256_hex(sha256_hex)?;
        let path = self.blob_path(&clean)?;
        if !path.exists() {
            return Err(PackCasError::BlobNotFound(clean));
        }
        let compressed = fs::read(&path).map_err(|e| PackCasError::Io(e.to_string()))?;
        let raw = zstd::stream::decode_all(compressed.as_slice())
            .map_err(|e| PackCasError::Io(format!("zstd decompress failed: {e}")))?;
        let actual = hex::encode(Sha256::digest(&raw));
        if actual != clean {
            return Err(PackCasError::DigestMismatch {
                expected: clean,
                actual,
            });
        }
        Ok(raw)
    }

    /// Shards a dictionary of `(key, canonical_value)` entries deterministically into 64 CAS chunks.
    pub fn store_chunked_dictionary(
        &self,
        dict_key: &str,
        entries: &BTreeMap<String, String>,
    ) -> Result<ChunkedDictionaryIndex, PackCasError> {
        let mut buckets: Vec<BTreeMap<&str, &str>> =
            (0..CHUNKED_DICT_SHARDS).map(|_| BTreeMap::new()).collect();
        for (k, v) in entries {
            let digest = Sha256::digest(k.as_bytes());
            let shard = usize::from(digest[0]) % (CHUNKED_DICT_SHARDS as usize);
            buckets[shard].insert(k.as_str(), v.as_str());
        }
        let mut chunks = Vec::with_capacity(CHUNKED_DICT_SHARDS as usize);
        for (idx, bucket) in buckets.into_iter().enumerate() {
            let entry_count = u64::try_from(bucket.len()).unwrap_or(u64::MAX);
            let jcs = canonicalize_jcs_bytes(&bucket)
                .map_err(|e| PackCasError::Io(format!("dictionary chunk JCS failed: {e}")))?;
            let stored = self.put_blob(&jcs)?;
            chunks.push(ChunkedDictIndexEntry {
                dict_key: dict_key.to_owned(),
                chunk_index: u32::try_from(idx).unwrap_or(0),
                chunk_count: CHUNKED_DICT_SHARDS,
                blob_sha256_hex: stored.sha256_hex,
                entry_count,
            });
        }
        Ok(ChunkedDictionaryIndex {
            dict_key: dict_key.to_owned(),
            chunk_count: CHUNKED_DICT_SHARDS,
            chunks,
        })
    }

    /// Deletes only blobs that are neither in `active_digests` nor protected by `pinner`.
    pub fn garbage_collect(
        &self,
        pinner: &dyn PeriodPinnedPackProvider,
        active_digests: &BTreeSet<String>,
    ) -> Result<PackCasGcReport, PackCasError> {
        let mut protected = pinner.pinned_blob_digests()?;
        for d in active_digests {
            protected.insert(validate_sha256_hex(d)?);
        }
        let mut report = PackCasGcReport {
            deleted_blobs: 0,
            retained_blobs: 0,
            reclaimed_bytes: 0,
        };
        let sha_root = self.root_dir.join("blobs").join("sha256");
        if !sha_root.exists() {
            return Ok(report);
        }
        for shard_entry in fs::read_dir(&sha_root).map_err(|e| PackCasError::Io(e.to_string()))? {
            let shard_dir = shard_entry
                .map_err(|e| PackCasError::Io(e.to_string()))?
                .path();
            if !shard_dir.is_dir() {
                continue;
            }
            for blob_entry in
                fs::read_dir(&shard_dir).map_err(|e| PackCasError::Io(e.to_string()))?
            {
                let path = blob_entry
                    .map_err(|e| PackCasError::Io(e.to_string()))?
                    .path();
                let Some(stem) = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|n| n.strip_suffix(".zst"))
                else {
                    continue;
                };
                let digest = stem.to_ascii_lowercase();
                if protected.contains(&digest) {
                    report.retained_blobs += 1;
                } else {
                    let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    fs::remove_file(&path).map_err(|e| PackCasError::Io(e.to_string()))?;
                    report.deleted_blobs += 1;
                    report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(size);
                }
            }
        }
        Ok(report)
    }
}

pub(super) fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), PackCasError> {
    let tmp = dest.with_extension("tmp");
    let mut f = fs::File::create(&tmp).map_err(|e| PackCasError::Io(e.to_string()))?;
    f.write_all(bytes)
        .map_err(|e| PackCasError::Io(e.to_string()))?;
    f.sync_all().map_err(|e| PackCasError::Io(e.to_string()))?;
    drop(f);
    fs::rename(&tmp, dest).map_err(|e| PackCasError::Io(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StaticPinner(BTreeSet<String>);
    impl PeriodPinnedPackProvider for StaticPinner {
        fn pinned_blob_digests(&self) -> Result<BTreeSet<String>, PackCasError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn cas_layout_64_chunk_dictionary_and_period_pinned_gc()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let cas = PackCasStore::new(tmp.path().join("cas"))?;

        let blob_a = cas.put_blob(b"canonical-rate-table-v1")?;
        let expected_rel = format!(
            "blobs/sha256/{}/{}.zst",
            &blob_a.sha256_hex[..2],
            blob_a.sha256_hex
        );
        assert_eq!(blob_a.relative_path, expected_rel);
        assert_eq!(
            cas.get_blob(&blob_a.sha256_hex)?,
            b"canonical-rate-table-v1"
        );

        let blob_unpinned = cas.put_blob(b"ephemeral-unpinned-blob")?;
        let blob_active = cas.put_blob(b"active-release-blob")?;

        let mut dict_v1 = BTreeMap::new();
        for i in 0..200u32 {
            dict_v1.insert(format!("code_{i:03}"), format!("Label {i}"));
        }
        let idx_v1 = cas.store_chunked_dictionary("okved2", &dict_v1)?;
        assert_eq!(idx_v1.chunk_count, CHUNKED_DICT_SHARDS);
        assert_eq!(idx_v1.chunks.len(), 64);

        let mut dict_v2 = dict_v1;
        dict_v2.insert("code_042".into(), "Updated Label 42".into());
        let idx_v2 = cas.store_chunked_dictionary("okved2", &dict_v2)?;
        let changed = idx_v1.diff_changed_chunks(&idx_v2);
        assert_eq!(
            changed.len(),
            1,
            "single entry edit must only dirty 1 of 64 chunks"
        );

        let pinner = StaticPinner(BTreeSet::from([blob_a.sha256_hex.clone()]));
        let active = BTreeSet::from([blob_active.sha256_hex.clone()]);
        let gc = cas.garbage_collect(&pinner, &active)?;
        assert!(gc.deleted_blobs >= 1);
        assert_eq!(gc.retained_blobs, 2);
        assert!(cas.get_blob(&blob_a.sha256_hex).is_ok());
        assert!(cas.get_blob(&blob_active.sha256_hex).is_ok());
        assert!(matches!(
            cas.get_blob(&blob_unpinned.sha256_hex),
            Err(PackCasError::BlobNotFound(_))
        ));
        Ok(())
    }
}
