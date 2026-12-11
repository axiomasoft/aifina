//! Persistent snapshots of signed privacy evidence.

use crate::pii_vault::{PiiVaultError, ScheduledRetentionMandate, SignedWormActHistory};
use aifina_core::canonicalize_jcs_bytes;
use serde::Serialize;
use std::{fs, io::Write, path::Path};

impl SignedWormActHistory {
    /// Loads and parses a persisted [`SignedWormActHistory`] from `path`.
    pub fn load_from_file(path: &Path) -> Result<Self, PiiVaultError> {
        let bytes = fs::read(path).map_err(|e| {
            PiiVaultError::WormHistoryUnverifiable(format!(
                "failed to read external WORM history '{}': {e}",
                path.display()
            ))
        })?;
        serde_json::from_slice(&bytes).map_err(|e| {
            PiiVaultError::WormHistoryUnverifiable(format!(
                "corrupted external WORM history '{}': {e}",
                path.display()
            ))
        })
    }

    /// Atomically persists this [`SignedWormActHistory`] as canonical RFC 8785 JCS to `path`.
    pub fn save_atomic_jcs(&self, path: &Path) -> Result<(), PiiVaultError> {
        replace_jcs(path, self, "WORM history")
    }
}

/// Atomically persists the ordered, signed retention mandates as canonical RFC 8785 JCS.
pub fn persist_mandates_atomic_jcs(
    path: &Path,
    mandates: &[ScheduledRetentionMandate],
) -> Result<(), PiiVaultError> {
    replace_jcs(path, mandates, "retention mandates")
}

fn replace_jcs<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
    kind: &str,
) -> Result<(), PiiVaultError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let storage = |e: std::io::Error| {
        PiiVaultError::Storage(format!("persist {kind} '{}': {e}", path.display()))
    };
    let jcs = canonicalize_jcs_bytes(value)
        .map_err(|e| PiiVaultError::Storage(format!("{kind} JCS encode: {e}")))?;
    fs::create_dir_all(parent).map_err(storage)?;
    #[cfg(unix)]
    let directory = fs::File::open(parent).map_err(storage)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(storage)?;
    tmp.write_all(&jcs).map_err(storage)?;
    tmp.as_file().sync_all().map_err(storage)?;
    tmp.persist(path).map_err(|e| storage(e.error))?;
    #[cfg(unix)]
    directory.sync_all().map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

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
