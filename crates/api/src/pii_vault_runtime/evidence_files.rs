//! Files holding signed destruction history, retention mandates and signing keys.

use super::*;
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

impl WormDestructionHistorySink<aifina_org::pii_vault::Ru152FzProfile>
    for FileWormDestructionHistorySink
{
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
        cfg.update(
            verified_through_utc_ms,
            Some((act.clone(), journal_payload_jcs.to_owned())),
        )
    }
}

impl ExternalWormHistoryConfig {
    pub(super) fn update(
        &self,
        verified_through_utc_ms: i64,
        act: Option<(DestructionActRecord, String)>,
    ) -> Result<(), PiiVaultError> {
        // The snapshot changes inode on replacement. Every writer locks the same stable sibling.
        let storage = |e: std::io::Error| {
            PiiVaultError::Storage(format!("lock WORM history '{}': {e}", self.path.display()))
        };
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(storage)?;
        }
        let mut lock_options = fs::File::options();
        lock_options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            lock_options.mode(0o600);
        }
        let lock = lock_options
            .open(self.path.with_added_extension("lock"))
            .map_err(storage)?;
        lock.lock().map_err(storage)?;

        let existing: Option<SignedWormActHistory> = if evidence_file_exists(&self.path)? {
            Some(
                aifina_org::adapters::evidence_files::load_json_evidence_file(
                    &self.path,
                    "WORM destruction history",
                )?,
            )
        } else {
            None
        };
        let updated = match (existing, act) {
            (None, act) => SignedWormActHistory::build_signed(
                verified_through_utc_ms,
                act.as_slice(),
                &self.signing_key,
            )?,
            (Some(history), Some((act, journal))) => history.append_act_and_sign(
                act,
                journal,
                verified_through_utc_ms,
                &self.signing_key,
            )?,
            (Some(history), None) => {
                history.verify_through_cutoff(
                    history.verified_through_utc_ms,
                    &self.signing_key.verifying_key(),
                )?;
                let acts: Vec<_> = history
                    .entries
                    .into_iter()
                    .map(|entry| (entry.act, entry.journal_payload_jcs))
                    .collect();
                SignedWormActHistory::build_signed(
                    history.verified_through_utc_ms.max(verified_through_utc_ms),
                    &acts,
                    &self.signing_key,
                )?
            }
        };
        aifina_org::adapters::evidence_files::replace_jcs_atomic(
            &self.path,
            &updated,
            "WORM destruction history",
        )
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

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_org::pii_vault::{
        CANONICAL_DESTRUCTION_METHOD, DestructionReasonCode, DestructionSlot, ISPDN_IDENTIFIER,
    };

    fn destruction_act(id: i64) -> DestructionActRecord {
        DestructionActRecord {
            id: format!("pii_{id:026}"),
            org_id: OrgId::from_parts(1, 0, 1).to_string(),
            operation_id: format!("op_{id:026}"),
            act_number: format!("ACT-{id}"),
            subject_id: format!("pii_{:026}", id + 10),
            destroyed_slot: DestructionSlot::AllSubjectKeys,
            destroyed_key_sha256: "ab".repeat(32),
            destruction_reason_code: DestructionReasonCode::RetentionExpired,
            system_identifier: ISPDN_IDENTIFIER.to_owned(),
            destruction_method: CANONICAL_DESTRUCTION_METHOD.to_owned(),
            executed_by_actor_id: ActorId::from_parts(1, 0, 1).to_string(),
            signature_id: None,
            vaulter_pdfa_node_ref: None,
            journal_extract_node_ref: None,
            pdfa_sha256_hex: None,
            signature_sha256_hex: None,
            journal_audit_record_id: format!("aud_{id:026}"),
            retain_act_until: "2030-01-01".to_owned(),
            created_at: id,
        }
    }

    #[test]
    fn concurrent_runtimes_preserve_signed_acts_and_checkpoint()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("history.json");
        let sibling = path.with_extension("worm.tmp");
        fs::write(&sibling, b"unrelated file")?;
        let key = SigningKey::from_bytes(&[11; 32]);
        SignedWormActHistory::build_signed(0, &[(destruction_act(0), "{}".into())], &key)?
            .save_atomic_jcs(&path)?;
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for id in 0..4 {
                let runtime = PiiVaultRuntime::new_standalone_sqlite();
                runtime.configure_worm_history_file(path.clone(), key.clone());
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    if id == 0 {
                        runtime.checkpoint_worm_history(100)
                    } else {
                        runtime.record_committed_act_to_worm_history(
                            destruction_act(id),
                            "{}".into(),
                            id,
                        )
                    }
                    .expect("update signed history")
                });
            }
        });
        let history = SignedWormActHistory::load_from_file(&path)?;
        history.verify_through_cutoff(100, &key.verifying_key())?;
        let mut acts: Vec<_> = history.entries.into_iter().map(|e| e.act).collect();
        acts.sort_unstable_by_key(|act| act.created_at);
        assert_eq!(acts, (0..4).map(destruction_act).collect::<Vec<_>>());
        assert_eq!(fs::read(sibling)?, b"unrelated file");
        Ok(())
    }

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
