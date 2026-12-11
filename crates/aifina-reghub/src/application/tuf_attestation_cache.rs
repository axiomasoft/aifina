//! Offline-safe TUF verification attestation cache sealed with a local HMAC-SHA256 key.
//!
//! Allows air-gapped and offline startups to verify previously TUF-authorized pack digests
//! without online repository access while enforcing monotonic `timestamp.version` and tamper
//! detection fail-closed.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use aifina_core::canonicalize_jcs_bytes;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use super::pack_cas::{PackCasError, validate_sha256_hex, write_atomic};

type HmacSha256 = Hmac<Sha256>;

const ATTESTATION_HMAC_PREFIX: &[u8] = b"AIFINA_TUF_ATTESTATION_CACHE_V1:";

/// Offline-safe TUF verification attestation persisted locally for air-gapped / offline startups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TufAttestationRecord {
    /// Logical pack or module identifier.
    pub pack_id: String,
    /// Lowercase hex SHA-256 of the verified `.atcp` or `.afpkg` artifact.
    pub pack_sha256: String,
    /// TUF `root.json` version that authorized this release.
    pub verified_root_version: u64,
    /// Monotonic TUF `timestamp.json` version observed during online/USB verification.
    pub verified_timestamp_version: u64,
    /// UTC epoch seconds when verification succeeded.
    pub verified_at_utc_secs: i64,
    /// Local HMAC-SHA256 hex seal over canonical attestation fields.
    pub hmac_seal: String,
}

/// Disk-backed offline TUF attestation cache sealed with a local HMAC key.
#[derive(Debug, Clone)]
pub struct OfflineTufAttestationCache {
    path: PathBuf,
    hmac_key: [u8; 32],
}

impl OfflineTufAttestationCache {
    /// Opens an offline TUF attestation cache at `path`.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, hmac_key: [u8; 32]) -> Self {
        Self {
            path: path.into(),
            hmac_key,
        }
    }

    fn seal_for(&self, rec: &TufAttestationRecord) -> [u8; 32] {
        let mut mac = match HmacSha256::new_from_slice(&self.hmac_key) {
            Ok(m) => m,
            Err(_) => return [0u8; 32],
        };
        mac.update(ATTESTATION_HMAC_PREFIX);
        mac.update(rec.pack_id.as_bytes());
        mac.update(b":");
        mac.update(rec.pack_sha256.as_bytes());
        mac.update(&rec.verified_root_version.to_le_bytes());
        mac.update(&rec.verified_timestamp_version.to_le_bytes());
        mac.update(&rec.verified_at_utc_secs.to_le_bytes());
        mac.finalize().into_bytes().into()
    }

    /// Records a TUF-verified artifact atomically, rejecting timestamp version rollbacks.
    pub fn record_verified(
        &self,
        pack_id: &str,
        pack_sha256: &str,
        verified_root_version: u64,
        verified_timestamp_version: u64,
        verified_at_utc_secs: i64,
    ) -> Result<TufAttestationRecord, PackCasError> {
        let clean_sha = validate_sha256_hex(pack_sha256)?;
        let mut entries = self.load_all_verified()?;
        if let Some(prev) = entries.get(pack_id)
            && verified_timestamp_version < prev.verified_timestamp_version
        {
            return Err(PackCasError::AttestationInvalid(format!(
                "timestamp rollback for `{pack_id}`: {verified_timestamp_version} < {}",
                prev.verified_timestamp_version
            )));
        }
        let mut rec = TufAttestationRecord {
            pack_id: pack_id.to_owned(),
            pack_sha256: clean_sha,
            verified_root_version,
            verified_timestamp_version,
            verified_at_utc_secs,
            hmac_seal: String::new(),
        };
        rec.hmac_seal = hex::encode(self.seal_for(&rec));
        entries.insert(pack_id.to_owned(), rec.clone());
        let bytes = canonicalize_jcs_bytes(&entries)
            .map_err(|e| PackCasError::Io(format!("attestation JCS failed: {e}")))?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| PackCasError::Io(e.to_string()))?;
        }
        write_atomic(&self.path, &bytes)?;
        Ok(rec)
    }

    /// Verifies that `(pack_id, pack_sha256)` has a valid, untampered offline TUF attestation.
    pub fn verify_offline(
        &self,
        pack_id: &str,
        expected_sha256: &str,
    ) -> Result<TufAttestationRecord, PackCasError> {
        let clean_sha = validate_sha256_hex(expected_sha256)?;
        let entries = self.load_all_verified()?;
        let rec = entries.get(pack_id).ok_or_else(|| {
            PackCasError::AttestationInvalid(format!("no offline TUF attestation for `{pack_id}`"))
        })?;
        if !rec.pack_sha256.eq_ignore_ascii_case(&clean_sha) {
            return Err(PackCasError::AttestationInvalid(format!(
                "offline attestation digest mismatch for `{pack_id}`"
            )));
        }
        Ok(rec.clone())
    }

    fn load_all_verified(&self) -> Result<BTreeMap<String, TufAttestationRecord>, PackCasError> {
        if !self.path.exists() {
            return Ok(BTreeMap::new());
        }
        let raw = fs::read(&self.path).map_err(|e| PackCasError::Io(e.to_string()))?;
        let map: BTreeMap<String, TufAttestationRecord> = serde_json::from_slice(&raw)
            .map_err(|e| PackCasError::AttestationInvalid(format!("corrupt cache: {e}")))?;
        for rec in map.values() {
            let stored = hex::decode(&rec.hmac_seal)
                .map_err(|_| PackCasError::AttestationInvalid("malformed HMAC hex".into()))?;
            let expected = self.seal_for(rec);
            if stored.len() != 32 || !bool::from(stored.as_slice().ct_eq(&expected)) {
                return Err(PackCasError::AttestationInvalid(format!(
                    "HMAC seal invalid for `{}`",
                    rec.pack_id
                )));
            }
        }
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use sha2::Digest;

    use super::*;

    #[test]
    fn offline_tuf_attestation_cache_verifies_hmac_and_blocks_rollback()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("tuf_attestations.jcs.json");
        let cache = OfflineTufAttestationCache::new(&path, [0x33u8; 32]);
        let sha_v1 = hex::encode(Sha256::digest(b"pack-v1"));
        let sha_v2 = hex::encode(Sha256::digest(b"pack-v2"));

        cache.record_verified("pack.ru.2026", &sha_v1, 1, 10, 1_700_000_000)?;
        let ok = cache.verify_offline("pack.ru.2026", &sha_v1)?;
        assert_eq!(ok.verified_timestamp_version, 10);

        assert!(matches!(
            cache.record_verified("pack.ru.2026", &sha_v2, 1, 9, 1_700_000_100),
            Err(PackCasError::AttestationInvalid(_))
        ));

        let mut raw = fs::read_to_string(&path)?;
        raw = raw.replace(&sha_v1, &sha_v2);
        fs::write(&path, raw)?;
        assert!(matches!(
            cache.verify_offline("pack.ru.2026", &sha_v2),
            Err(PackCasError::AttestationInvalid(_))
        ));
        Ok(())
    }
}
