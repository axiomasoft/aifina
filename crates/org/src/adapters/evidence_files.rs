//! Persistent snapshots of signed privacy evidence.

use crate::pii_vault::{PiiVaultError, ScheduledRetentionMandate, SignedWormActHistory};
use erp_sdk_org::adapters::evidence_files::{load_json_evidence_file, replace_jcs_atomic};
use std::path::Path;

fn map_err(err: erp_sdk_org::pii_vault::PiiVaultError) -> PiiVaultError {
    match err {
        erp_sdk_org::pii_vault::PiiVaultError::WormHistoryUnverifiable(s) => {
            PiiVaultError::WormHistoryUnverifiable(s)
        }
        erp_sdk_org::pii_vault::PiiVaultError::Storage(s) => PiiVaultError::Storage(s),
        other => PiiVaultError::Storage(other.to_string()),
    }
}

impl SignedWormActHistory {
    /// Loads and parses a persisted [`SignedWormActHistory`] from `path`.
    pub fn load_from_file(path: &Path) -> Result<Self, PiiVaultError> {
        load_json_evidence_file(path, "WORM history").map_err(map_err)
    }

    /// Atomically persists this [`SignedWormActHistory`] as canonical RFC 8785 JCS to `path`.
    pub fn save_atomic_jcs(&self, path: &Path) -> Result<(), PiiVaultError> {
        replace_jcs_atomic(path, self, "WORM history").map_err(map_err)
    }
}

/// Atomically persists the ordered, signed retention mandates as canonical RFC 8785 JCS.
pub fn persist_mandates_atomic_jcs(
    path: &Path,
    mandates: &[ScheduledRetentionMandate],
) -> Result<(), PiiVaultError> {
    replace_jcs_atomic(path, mandates, "retention mandates").map_err(map_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use std::fs;

    #[test]
    fn failed_history_replacement_returns_storage_error_and_cleans_up()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("history");
        fs::create_dir(&path)?;
        let history =
            SignedWormActHistory::build_signed(0, &[], &SigningKey::from_bytes(&[1; 32]))?;
        assert!(matches!(
            history.save_atomic_jcs(&path),
            Err(PiiVaultError::Storage(_))
        ));
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
