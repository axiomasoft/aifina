//! Local encrypted Content-Addressed Storage adapter implementing `aifina_ports::FileCustodyPort`.
//!
//! Security & custody invariants (`ADR-005`, `P1.6 §3`):
//! - Strictly validates `^vault://sha256/[0-9a-f]{64}$` (rejects path traversal, uppercase, non-hex).
//! - Derives per-blob 256-bit keys via `HKDF-SHA256(DMK, salt = org_id, info = "aifina.local-cas.v1:{sha256}")`.
//! - Encrypts every blob with `XChaCha20-Poly1305` using a CSPRNG 24-byte nonce and
//!   `AAD = "{org_id}:{sha256}:local-cas-v1"` — enforces hard `org_id` cryptographic isolation
//!   and detects any 1-byte on-disk tampering.
//! - Enforces WORM retention (`retention_until`) and `legal_hold`: guarded `delete_blob` fails
//!   closed with HTTP `423 Locked` (`aifina.archive.legal_hold_locked`).

#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use aifina_core::{OrgId, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort,
};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Vault URI prefix (`vault://sha256/<64_lowercase_hex>`).
pub const VAULT_URI_PREFIX: &str = "vault://sha256/";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CasBlobMetadata {
    org_id: String,
    sha256_hex: String,
    blake3_hex: String,
    size_bytes: u64,
    content_type: String,
    #[serde(default)]
    retention_until_epoch_seconds: Option<i64>,
    #[serde(default)]
    legal_hold: bool,
}

/// Parses and strictly validates a `vault://sha256/[0-9a-f]{64}` reference, returning the
/// 64-character lowercase hex digest (zero path traversal).
pub fn parse_vault_sha256_uri(blob_ref: &CustodyBlobRef) -> Result<&str, ProblemDetails> {
    let raw = blob_ref.0.as_str();
    let Some(digest) = raw.strip_prefix(VAULT_URI_PREFIX) else {
        return Err(ProblemDetails::from_code(
            "aifina.core.invalid_payload",
            format!("invalid vault URI '{raw}': expected ^vault://sha256/[0-9a-f]{{64}}$"),
        )
        .with_status(400));
    };
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ProblemDetails::from_code(
            "aifina.core.invalid_payload",
            format!("invalid vault SHA-256 digest in '{raw}'"),
        )
        .with_status(400));
    }
    Ok(digest)
}

/// Local encrypted CAS custody adapter backed by filesystem storage under `root_dir`.
pub struct LocalVaultCasAdapter {
    root_dir: PathBuf,
    dmk: Zeroizing<[u8; 32]>,
}

impl LocalVaultCasAdapter {
    /// Creates a new [`LocalVaultCasAdapter`] rooted at `root_dir` using the 256-bit `DMK`.
    pub fn new(
        root_dir: impl Into<PathBuf>,
        dmk: Zeroizing<[u8; 32]>,
    ) -> Result<Self, ProblemDetails> {
        let root_dir = root_dir.into();
        fs::create_dir_all(&root_dir).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.storage_io",
                format!("failed to create CAS root '{}': {e}", root_dir.display()),
            )
            .with_status(500)
        })?;
        Ok(Self { root_dir, dmk })
    }

    /// Returns the filesystem root directory of this CAS store.
    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Returns the encrypted blob path on disk for `(org_id, sha256_hex)`.
    #[must_use]
    pub fn encrypted_blob_path(&self, org_id: &OrgId, sha256_hex: &str) -> PathBuf {
        self.root_dir
            .join(org_id.as_str())
            .join("cas")
            .join("sha256")
            .join(format!("{sha256_hex}.enc"))
    }

    fn metadata_path(&self, org_id: &OrgId, sha256_hex: &str) -> PathBuf {
        self.root_dir
            .join(org_id.as_str())
            .join("cas")
            .join("meta")
            .join(format!("{sha256_hex}.jcs.json"))
    }

    fn derive_blob_key(
        &self,
        org_id: &OrgId,
        sha256_hex: &str,
    ) -> Result<Zeroizing<[u8; 32]>, ProblemDetails> {
        let hk = Hkdf::<Sha256>::new(Some(org_id.as_str().as_bytes()), self.dmk.as_slice());
        let info = format!("aifina.local-cas.v1:{sha256_hex}");
        let mut key = Zeroizing::new([0u8; 32]);
        hk.expand(info.as_bytes(), key.as_mut()).map_err(|_| {
            ProblemDetails::from_code("aifina.infra.crypto_error", "HKDF-SHA256 expand failed")
                .with_status(500)
        })?;
        Ok(key)
    }

    fn aad_for(org_id: &OrgId, sha256_hex: &str) -> String {
        format!("{}:{sha256_hex}:local-cas-v1", org_id.as_str())
    }

    fn atomic_write(path: &Path, data: &[u8]) -> Result<(), ProblemDetails> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.storage_io",
                    format!("failed to create CAS parent dir: {e}"),
                )
                .with_status(500)
            })?;
        }
        let tmp = path.with_extension("tmp");
        {
            let mut file = File::create(&tmp).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.storage_io",
                    format!("failed to create CAS temp file: {e}"),
                )
                .with_status(500)
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
            }
            file.write_all(data).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.storage_io",
                    format!("failed to write CAS temp file: {e}"),
                )
                .with_status(500)
            })?;
            file.sync_all().map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.storage_io",
                    format!("failed to fsync CAS temp file: {e}"),
                )
                .with_status(500)
            })?;
        }
        fs::rename(&tmp, path).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.storage_io",
                format!("failed to commit CAS file: {e}"),
            )
            .with_status(500)
        })
    }

    fn decrypt_blob(&self, org_id: &OrgId, sha256_hex: &str) -> Result<Vec<u8>, ProblemDetails> {
        let path = self.encrypted_blob_path(org_id, sha256_hex);
        if !path.exists() {
            return Err(ProblemDetails::from_code(
                "aifina.archive.blob_not_found",
                format!(
                    "blob {VAULT_URI_PREFIX}{sha256_hex} not found for org {}",
                    org_id.as_str()
                ),
            )
            .with_status(404));
        }
        let raw = fs::read(&path).map_err(|e| {
            ProblemDetails::from_code("aifina.infra.storage_io", format!("CAS read failed: {e}"))
                .with_status(500)
        })?;
        if raw.len() < 24 + 16 {
            return Err(ProblemDetails::from_code(
                "aifina.archive.blob_corrupt",
                format!("CAS blob {sha256_hex} truncated"),
            )
            .with_status(422));
        }
        let key = self.derive_blob_key(org_id, sha256_hex)?;
        let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&key[..]));
        let aad = Self::aad_for(org_id, sha256_hex);
        let plaintext = cipher
            .decrypt(
                XNonce::from_slice(&raw[..24]),
                Payload {
                    msg: &raw[24..],
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.archive.blob_corrupt",
                    format!("AEAD authentication failed for {VAULT_URI_PREFIX}{sha256_hex}"),
                )
                .with_status(422)
            })?;
        let actual_sha256 = hex::encode(Sha256::digest(&plaintext));
        if actual_sha256 != sha256_hex {
            return Err(ProblemDetails::from_code(
                "aifina.archive.blob_corrupt",
                format!("decrypted SHA-256 mismatch: expected {sha256_hex}, got {actual_sha256}"),
            )
            .with_status(422));
        }
        Ok(plaintext)
    }

    fn load_metadata(
        &self,
        org_id: &OrgId,
        sha256_hex: &str,
    ) -> Result<CasBlobMetadata, ProblemDetails> {
        let meta_path = self.metadata_path(org_id, sha256_hex);
        if !meta_path.exists() {
            return Err(ProblemDetails::from_code(
                "aifina.archive.blob_not_found",
                format!("metadata for {VAULT_URI_PREFIX}{sha256_hex} not found"),
            )
            .with_status(404));
        }
        let bytes = fs::read(&meta_path).map_err(|e| {
            ProblemDetails::from_code("aifina.infra.storage_io", e.to_string()).with_status(500)
        })?;
        let meta: CasBlobMetadata = serde_json::from_slice(&bytes).map_err(|e| {
            ProblemDetails::from_code("aifina.archive.blob_corrupt", e.to_string()).with_status(422)
        })?;
        if meta.org_id != org_id.as_str() || meta.sha256_hex != sha256_hex {
            return Err(ProblemDetails::from_code(
                "aifina.archive.blob_corrupt",
                "metadata org_id or sha256 mismatch",
            )
            .with_status(422));
        }
        Ok(meta)
    }

    fn save_metadata(&self, org_id: &OrgId, meta: &CasBlobMetadata) -> Result<(), ProblemDetails> {
        let jcs = canonicalize_jcs_bytes(meta).map_err(|e| {
            ProblemDetails::from_code("aifina.infra.storage_io", e.to_string()).with_status(500)
        })?;
        let meta_path = self.metadata_path(org_id, &meta.sha256_hex);
        Self::atomic_write(&meta_path, &jcs)
    }
}

impl FileCustodyPort for LocalVaultCasAdapter {
    fn put_immutable_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        bytes: &'a [u8],
        content_type: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = hex::encode(Sha256::digest(bytes));
            let blake3_hex = blake3::hash(bytes).to_hex().to_string();
            let blob_ref = CustodyBlobRef(format!("{VAULT_URI_PREFIX}{sha256_hex}"));
            let blob_path = self.encrypted_blob_path(org_id, &sha256_hex);
            let size_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);

            if blob_path.exists() && self.metadata_path(org_id, &sha256_hex).exists() {
                // Verify existing blob integrity before deduplicating.
                let _ = self.decrypt_blob(org_id, &sha256_hex)?;
                return Ok(CustodyPutReceipt {
                    blob_ref,
                    sha256_hex,
                    size_bytes,
                    deduplicated: true,
                });
            }

            let key = self.derive_blob_key(org_id, &sha256_hex)?;
            let mut nonce = [0u8; 24];
            getrandom::fill(&mut nonce).map_err(|e| {
                ProblemDetails::from_code("aifina.infra.crypto_error", e.to_string())
                    .with_status(500)
            })?;
            let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&key[..]));
            let aad = Self::aad_for(org_id, &sha256_hex);
            let ct = cipher
                .encrypt(
                    XNonce::from_slice(&nonce),
                    Payload {
                        msg: bytes,
                        aad: aad.as_bytes(),
                    },
                )
                .map_err(|_| {
                    ProblemDetails::from_code(
                        "aifina.infra.crypto_error",
                        "XChaCha20-Poly1305 encryption failed",
                    )
                    .with_status(500)
                })?;

            let mut disk_blob = Vec::with_capacity(24 + ct.len());
            disk_blob.extend_from_slice(&nonce);
            disk_blob.extend_from_slice(&ct);
            Self::atomic_write(&blob_path, &disk_blob)?;

            let meta = CasBlobMetadata {
                org_id: org_id.as_str().to_owned(),
                sha256_hex: sha256_hex.clone(),
                blake3_hex,
                size_bytes,
                content_type: content_type.to_owned(),
                retention_until_epoch_seconds: None,
                legal_hold: false,
            };
            self.save_metadata(org_id, &meta)?;

            Ok(CustodyPutReceipt {
                blob_ref,
                sha256_hex,
                size_bytes,
                deduplicated: false,
            })
        })
    }

    fn get_blob_stream<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        range_start: Option<u64>,
        range_end_inclusive: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = parse_vault_sha256_uri(blob_ref)?;
            let plaintext = self.decrypt_blob(org_id, sha256_hex)?;
            if range_start.is_none() && range_end_inclusive.is_none() {
                return Ok(plaintext);
            }
            let len = plaintext.len();
            if len == 0 {
                return Ok(Vec::new());
            }
            let start = usize::try_from(range_start.unwrap_or(0)).unwrap_or(len);
            let end_incl =
                usize::try_from(range_end_inclusive.unwrap_or(u64::try_from(len - 1).unwrap_or(0)))
                    .unwrap_or(len - 1)
                    .min(len - 1);
            if start > end_incl || start >= len {
                return Err(ProblemDetails::from_code(
                    "aifina.core.invalid_payload",
                    "invalid byte range requested",
                )
                .with_status(416));
            }
            Ok(plaintext[start..=end_incl].to_vec())
        })
    }

    fn apply_retention_hold<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = parse_vault_sha256_uri(blob_ref)?;
            let mut meta = self.load_metadata(org_id, sha256_hex)?;
            match mode {
                CustodyHoldMode::WormRetention => {
                    let prev = meta.retention_until_epoch_seconds.unwrap_or(0);
                    meta.retention_until_epoch_seconds = Some(prev.max(retain_until_epoch_seconds));
                }
                CustodyHoldMode::LegalHold => {
                    meta.legal_hold = true;
                    let prev = meta.retention_until_epoch_seconds.unwrap_or(0);
                    meta.retention_until_epoch_seconds = Some(prev.max(retain_until_epoch_seconds));
                }
            }
            self.save_metadata(org_id, &meta)?;
            Ok(CustodyHoldReceipt {
                blob_ref: blob_ref.clone(),
                mode,
                retain_until_epoch_seconds: meta
                    .retention_until_epoch_seconds
                    .unwrap_or(retain_until_epoch_seconds),
                locked_http_423: true,
            })
        })
    }

    fn verify_custody_integrity<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = parse_vault_sha256_uri(blob_ref)?;
            match self.decrypt_blob(org_id, sha256_hex) {
                Ok(plaintext) => {
                    let actual_sha256 = hex::encode(Sha256::digest(&plaintext));
                    let intact = actual_sha256 == sha256_hex;
                    Ok(CustodyIntegrityVerdict {
                        blob_ref: blob_ref.clone(),
                        intact,
                        expected_sha256_hex: sha256_hex.to_owned(),
                        actual_sha256_hex: actual_sha256,
                    })
                }
                Err(_) => Ok(CustodyIntegrityVerdict {
                    blob_ref: blob_ref.clone(),
                    intact: false,
                    expected_sha256_hex: sha256_hex.to_owned(),
                    actual_sha256_hex: "CORRUPT_OR_AEAD_MISMATCH".to_owned(),
                }),
            }
        })
    }

    fn delete_blob<'a>(
        &'a self,
        org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let sha256_hex = parse_vault_sha256_uri(blob_ref)?;
            let meta = self.load_metadata(org_id, sha256_hex)?;
            let now_secs = jiff::Timestamp::now().as_second();
            let under_retention = meta
                .retention_until_epoch_seconds
                .is_some_and(|until| until > now_secs);
            if meta.legal_hold || under_retention {
                return Err(ProblemDetails::from_code(
                    "aifina.archive.legal_hold_locked",
                    format!(
                        "cannot delete {VAULT_URI_PREFIX}{sha256_hex}: active legal_hold={} retention_until={:?}",
                        meta.legal_hold, meta.retention_until_epoch_seconds
                    ),
                )
                .with_status(423)
                .with_hint(
                    "Blob is protected by WORM retention or legal hold and cannot be deleted.",
                ));
            }
            let blob_path = self.encrypted_blob_path(org_id, sha256_hex);
            if blob_path.exists() {
                fs::remove_file(&blob_path).map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.storage_io", e.to_string())
                        .with_status(500)
                })?;
            }
            let meta_path = self.metadata_path(org_id, sha256_hex);
            if meta_path.exists() {
                fs::remove_file(&meta_path).map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.storage_io", e.to_string())
                        .with_status(500)
                })?;
            }
            Ok(())
        })
    }
}
