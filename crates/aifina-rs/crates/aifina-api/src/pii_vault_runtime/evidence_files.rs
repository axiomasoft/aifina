//! Files holding signed destruction history, retention mandates and signing keys.

use super::*;
use aifina_core::canonicalize_jcs_bytes;
use std::io::Write;

pub(super) fn evidence_file_exists(path: &Path) -> Result<bool, PiiVaultError> {
    path.try_exists().map_err(|e| {
        PiiVaultError::Storage(format!("inspect evidence file '{}': {e}", path.display()))
    })
}

/// Persistent external WORM destruction history file configuration (stored outside DB & backups).
pub(super) struct ExternalWormHistoryConfig {
    pub(super) path: PathBuf,
    pub(super) signing_key: SigningKey,
}

/// Write-ahead external WORM destruction history sink invoked strictly BEFORE Phase 4 DB commit
/// inside [`aifina_org::pii_vault::PiiDestructionOrchestrator`] (`Blocker 6`).
pub(super) struct FileWormDestructionHistorySink {
    pub(super) config: Arc<Mutex<Option<ExternalWormHistoryConfig>>>,
}

impl WormDestructionHistorySink for FileWormDestructionHistorySink {
    fn append_and_fsync_act(
        &self,
        act: &DestructionActRecord,
        journal_payload_jcs: &str,
        verified_through_utc_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let g = self
            .config
            .lock()
            .map_err(|_| PiiVaultError::Storage("worm history lock poisoned".to_owned()))?;
        let Some(cfg) = g.as_ref() else {
            return Err(PiiVaultError::WormHistoryUnverifiable(
                "external WORM destruction history file is not configured".to_owned(),
            ));
        };
        cfg.append_act(
            act.clone(),
            journal_payload_jcs.to_owned(),
            verified_through_utc_ms,
        )
    }
}

impl ExternalWormHistoryConfig {
    pub(super) fn append_act(
        &self,
        act: DestructionActRecord,
        journal_payload_jcs: String,
        verified_through_utc_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let updated = if evidence_file_exists(&self.path)? {
            let existing = SignedWormActHistory::load_from_file(&self.path)?;
            existing.append_act_and_sign(
                act,
                journal_payload_jcs,
                verified_through_utc_ms,
                &self.signing_key,
            )?
        } else {
            SignedWormActHistory::build_signed(
                verified_through_utc_ms,
                &[(act, journal_payload_jcs)],
                &self.signing_key,
            )?
        };
        updated.save_atomic_jcs(&self.path)
    }
}

/// Loads a persistent 32-byte Ed25519 signing key seed from `path` (64-char hex or raw 32 bytes),
/// or creates one atomically with `0o600` permissions if `create_if_missing` is `true`.
pub fn load_or_init_external_signing_key(
    path: &Path,
    create_if_missing: bool,
) -> Result<SigningKey, PiiVaultError> {
    if create_if_missing && !evidence_file_exists(path)? {
        initialize_signing_key(path)?;
    }
    let raw = Zeroizing::new(fs::read(path).map_err(|e| {
        PiiVaultError::Storage(format!(
            "failed to read external signing key '{}': {e}",
            path.display()
        ))
    })?);
    let mut seed = Zeroizing::new([0u8; 32]);
    if raw.len() == 32 {
        seed.copy_from_slice(&raw);
    } else {
        let trimmed = Zeroizing::new(String::from_utf8_lossy(&raw).trim().to_owned());
        let decoded = Zeroizing::new(hex::decode(trimmed.as_str()).map_err(|_| {
            PiiVaultError::Storage(format!(
                "external signing key '{}' must be 32 raw bytes or 64 hex chars",
                path.display()
            ))
        })?);
        if decoded.len() != 32 {
            return Err(PiiVaultError::Storage(format!(
                "external signing key '{}' decoded length != 32",
                path.display()
            )));
        }
        seed.copy_from_slice(&decoded);
    }
    Ok(SigningKey::from_bytes(&seed))
}

fn initialize_signing_key(path: &Path) -> Result<(), PiiVaultError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let storage = |e: std::io::Error| {
        PiiVaultError::Storage(format!("initialize signing key '{}': {e}", path.display()))
    };
    fs::create_dir_all(parent).map_err(storage)?;
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut())
        .map_err(|e| PiiVaultError::Crypto(format!("CSPRNG key init failed: {e}")))?;
    let hex_seed = Zeroizing::new(hex::encode(seed.as_slice()));
    // The temp file is private from creation. Concurrent initializers must all read
    // the same published key before issuing signatures against persistent WORM history.
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(storage)?;
    tmp.write_all(hex_seed.as_bytes()).map_err(storage)?;
    tmp.as_file().sync_all().map_err(storage)?;
    match tmp.persist_noclobber(path) {
        Ok(_) => {}
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(storage(e.error)),
    }
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(storage)?;
    Ok(())
}

pub(super) fn persist_mandates_atomic_jcs(
    path: &Path,
    mandates: &[ScheduledRetentionMandate],
) -> Result<(), PiiVaultError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let storage = |err: std::io::Error| {
        PiiVaultError::Storage(format!(
            "persist retention mandates '{}': {err}",
            path.display()
        ))
    };
    fs::create_dir_all(parent).map_err(storage)?;
    let jcs = canonicalize_jcs_bytes(mandates)
        .map_err(|e| PiiVaultError::Storage(format!("retention mandates JCS encode: {e}")))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(storage)?;
    tmp.write_all(&jcs).map_err(storage)?;
    tmp.as_file().sync_all().map_err(storage)?;
    tmp.persist(path).map_err(|e| storage(e.error))?;
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_signing_key_initialization_publishes_one_key()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("signer.key");
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let callers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        load_or_init_external_signing_key(&path, true).map(|sk| sk.verifying_key())
                    })
                })
                .collect();
            for caller in callers {
                let key = caller.join().map_err(|_| "key initializer panicked")??;
                assert_eq!(
                    key,
                    load_or_init_external_signing_key(&path, false)?.verifying_key()
                );
            }
            Ok(())
        })
    }

    #[test]
    fn inaccessible_mandate_path_is_a_storage_error() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("regular-file");
        fs::write(&file, b"")?;
        let runtime = PiiVaultRuntime::new_standalone_sqlite();
        assert!(matches!(
            runtime.configure_and_load_retention_mandates_file(file.join("mandates.json")),
            Err(PiiVaultError::Storage(_))
        ));
        assert!(
            runtime
                .retention_mandates_path
                .lock()
                .expect("mandates path")
                .is_none()
        );
        Ok(())
    }
}
