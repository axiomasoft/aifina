//! On-Prem external authority anchor combining [`OsSecretStorePort`] with an atomic
//! Ed25519-signed `/var/lib/aifina-authority/seal.jcs` (`tmp` -> `fsync(file)` -> `rename` -> `fsync(dir)`).
//!
//! Torn or contradictory state between `OsSecretStorePort` and `seal.jcs` fences writes fail-closed.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aifina_core::canonicalize_jcs_bytes;
use aifina_ports::OsSecretStorePort;
use aifina_store_sqlite::local_authority_anchor::{
    AuthoritySealPayload, InstanceWriteMode, SignedAuthoritySeal,
};
use ed25519_dalek::{SigningKey, VerifyingKey};
use zeroize::Zeroizing;

static SERVER_SEAL_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Errors emitted by [`ServerSealFileAnchor`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServerSealAnchorError {
    /// Seal path is inside PostgreSQL data directory (split-brain risk on PITR/snapshot restore).
    #[error("server authority seal.jcs must reside outside PostgreSQL data directory")]
    SealInsidePgDataDir,
    /// Torn or contradictory state between OS vault and `seal.jcs`.
    #[error("torn or contradictory external anchor state: {0}")]
    ContradictoryAnchor(String),
    /// Ed25519 signature or serialization failure.
    #[error("seal verification failed: {0}")]
    Verification(String),
    /// Filesystem or OS vault I/O failure.
    #[error("anchor I/O failed: {0}")]
    Io(String),
}

/// On-Prem external authority anchor pairing `OsSecretStorePort` with signed `seal.jcs`.
pub struct ServerSealFileAnchor {
    org_id: String,
    seal_path: PathBuf,
    os_vault: Arc<dyn OsSecretStorePort>,
    verifying_key: VerifyingKey,
    mode: InstanceWriteMode,
    seal: SignedAuthoritySeal,
    fence_reason: Option<String>,
}

impl ServerSealFileAnchor {
    /// Computes the deterministic 32-byte vault binding digest for `payload`.
    pub fn vault_binding_digest(payload: &AuthoritySealPayload) -> Result<[u8; 32], String> {
        let jcs = canonicalize_jcs_bytes(payload).map_err(|e| e.to_string())?;
        let mut h = blake3::Hasher::new();
        h.update(b"aifina:onprem-vault-anchor-v1:");
        h.update(&jcs);
        Ok(*h.finalize().as_bytes())
    }

    /// Canonical vault key name for `org_id`.
    #[must_use]
    pub fn vault_key(org_id: &str) -> String {
        format!("aifina.onprem.authority.{org_id}")
    }

    /// Initializes a brand-new On-Prem anchor in both `os_vault` and `seal_path` (outside `pg_data_dir`).
    pub fn initialize_new(
        org_id: impl Into<String>,
        seal_path: PathBuf,
        pg_data_dir: &Path,
        os_vault: Arc<dyn OsSecretStorePort>,
        payload: AuthoritySealPayload,
        signing_key: &SigningKey,
    ) -> Result<Self, ServerSealAnchorError> {
        assert_outside_pg_dir(&seal_path, pg_data_dir)?;
        let org = org_id.into();
        let signed = SignedAuthoritySeal::sign(payload.clone(), signing_key)
            .map_err(|e| ServerSealAnchorError::Verification(e.to_string()))?;
        let tag =
            Self::vault_binding_digest(&payload).map_err(ServerSealAnchorError::Verification)?;

        os_vault
            .put_kek(&Self::vault_key(&org), &Zeroizing::new(tag))
            .map_err(|e| ServerSealAnchorError::Io(e.to_string()))?;
        write_seal_atomic_fsync(&seal_path, &signed)?;

        Ok(Self {
            org_id: org,
            seal_path,
            os_vault,
            verifying_key: signing_key.verifying_key(),
            mode: InstanceWriteMode::ActiveWriter,
            seal: signed,
            fence_reason: None,
        })
    }

    /// Loads `seal.jcs` and verifies BOTH its Ed25519 signature AND parity with `os_vault`.
    /// Any missing/invalid file, invalid signature, or torn/contradictory vault tag fences writes.
    #[allow(clippy::too_many_arguments)]
    pub fn load_and_verify(
        org_id: impl Into<String>,
        seal_path: PathBuf,
        pg_data_dir: &Path,
        os_vault: Arc<dyn OsSecretStorePort>,
        verifying_key: VerifyingKey,
        db_lineage_id: &str,
        db_writer_epoch: i64,
        db_effect_seq: i64,
    ) -> Result<Self, ServerSealAnchorError> {
        assert_outside_pg_dir(&seal_path, pg_data_dir)?;
        let org = org_id.into();
        let bytes = fs::read(&seal_path).map_err(|e| {
            ServerSealAnchorError::ContradictoryAnchor(format!("seal read failed: {e}"))
        })?;
        let seal: SignedAuthoritySeal = serde_json::from_slice(&bytes).map_err(|e| {
            ServerSealAnchorError::ContradictoryAnchor(format!("seal parse failed: {e}"))
        })?;
        seal.verify(&verifying_key)
            .map_err(|e| ServerSealAnchorError::Verification(e.to_string()))?;

        let expected_tag = Self::vault_binding_digest(&seal.payload())
            .map_err(ServerSealAnchorError::Verification)?;
        let vault_tag = os_vault.get_kek(&Self::vault_key(&org)).map_err(|e| {
            ServerSealAnchorError::ContradictoryAnchor(format!("OS vault lookup failed: {e}"))
        })?;

        let mut fence_reason: Option<String> = None;
        if vault_tag.as_slice() != expected_tag.as_slice() {
            fence_reason = Some("torn or contradictory OS vault vs seal.jcs digest".to_owned());
        } else if db_lineage_id != seal.active_lineage_id {
            fence_reason = Some(format!(
                "DB lineage `{db_lineage_id}` != seal `{}`",
                seal.active_lineage_id
            ));
        } else if u64::try_from(db_writer_epoch)
            // A negative DB counter is corrupt; `as u64` would wrap it to a huge value and pass.
            .ok()
            .is_none_or(|epoch| epoch < seal.expected_writer_epoch)
        {
            fence_reason = Some(format!(
                "DB writer_epoch {db_writer_epoch} < seal {}",
                seal.expected_writer_epoch
            ));
        } else if u64::try_from(db_effect_seq)
            .ok()
            .is_none_or(|seq| seq < seal.high_water_effect_seq)
        {
            fence_reason = Some(format!(
                "DB effect_seq {db_effect_seq} < seal {}",
                seal.high_water_effect_seq
            ));
        }

        let mode = if fence_reason.is_some() {
            InstanceWriteMode::FencedReconciliationMode
        } else {
            InstanceWriteMode::ActiveWriter
        };

        Ok(Self {
            org_id: org,
            seal_path,
            os_vault,
            verifying_key,
            mode,
            seal,
            fence_reason,
        })
    }

    /// Current write admission mode.
    #[must_use]
    pub const fn mode(&self) -> InstanceWriteMode {
        self.mode
    }

    /// Optional fence reason when torn/contradictory/stale state was observed.
    #[must_use]
    pub fn fence_reason(&self) -> Option<&str> {
        self.fence_reason.as_deref()
    }

    /// Latest verified signed seal.
    #[must_use]
    pub const fn seal(&self) -> &SignedAuthoritySeal {
        &self.seal
    }

    /// Re-verifies OS vault parity against `seal.jcs` and returns error if torn/fenced.
    pub fn assert_active_and_consistent(&mut self) -> Result<(), ServerSealAnchorError> {
        if self.mode != InstanceWriteMode::ActiveWriter {
            return Err(ServerSealAnchorError::ContradictoryAnchor(
                self.fence_reason
                    .clone()
                    .unwrap_or_else(|| "instance fenced".to_owned()),
            ));
        }
        let expected = Self::vault_binding_digest(&self.seal.payload())
            .map_err(ServerSealAnchorError::Verification)?;
        let actual = self
            .os_vault
            .get_kek(&Self::vault_key(&self.org_id))
            .map_err(|e| ServerSealAnchorError::ContradictoryAnchor(e.to_string()))?;
        if actual.as_slice() != expected.as_slice() {
            self.mode = InstanceWriteMode::FencedReconciliationMode;
            self.fence_reason = Some("OS vault state diverged from seal.jcs".to_owned());
            return Err(ServerSealAnchorError::ContradictoryAnchor(
                "OS vault state diverged from seal.jcs".to_owned(),
            ));
        }
        Ok(())
    }

    /// Atomically advances `high_water_effect_seq` in BOTH `os_vault` and `seal.jcs`.
    pub fn advance_high_water_effect_seq(
        &mut self,
        new_effect_seq: u64,
        signing_key: &SigningKey,
    ) -> Result<(), ServerSealAnchorError> {
        self.assert_active_and_consistent()?;
        if new_effect_seq < self.seal.high_water_effect_seq {
            return Err(ServerSealAnchorError::ContradictoryAnchor(format!(
                "effect_seq regression {new_effect_seq} < {}",
                self.seal.high_water_effect_seq
            )));
        }
        let mut payload = self.seal.payload();
        payload.high_water_effect_seq = new_effect_seq;
        self.commit_payload(payload, signing_key)
    }

    /// Promotes a new active lineage and bumps `expected_writer_epoch` in both `os_vault` and `seal.jcs`.
    pub fn promote_writer(
        &mut self,
        new_active_lineage_id: String,
        promoted_effect_seq: u64,
        signing_key: &SigningKey,
    ) -> Result<(u64, String), ServerSealAnchorError> {
        let mut payload = self.seal.payload();
        payload.active_lineage_id = new_active_lineage_id;
        payload.expected_writer_epoch = payload.expected_writer_epoch.saturating_add(1);
        payload.high_water_effect_seq = payload.high_water_effect_seq.max(promoted_effect_seq);
        let next_epoch = payload.expected_writer_epoch;
        let origin = payload.origin_lineage_id.clone();
        self.commit_payload(payload, signing_key)?;
        self.mode = InstanceWriteMode::ActiveWriter;
        self.fence_reason = None;
        Ok((next_epoch, origin))
    }

    fn commit_payload(
        &mut self,
        payload: AuthoritySealPayload,
        signing_key: &SigningKey,
    ) -> Result<(), ServerSealAnchorError> {
        let signed = SignedAuthoritySeal::sign(payload.clone(), signing_key)
            .map_err(|e| ServerSealAnchorError::Verification(e.to_string()))?;
        signed
            .verify(&self.verifying_key)
            .map_err(|e| ServerSealAnchorError::Verification(e.to_string()))?;
        let tag =
            Self::vault_binding_digest(&payload).map_err(ServerSealAnchorError::Verification)?;

        self.os_vault
            .put_kek(&Self::vault_key(&self.org_id), &Zeroizing::new(tag))
            .map_err(|e| ServerSealAnchorError::Io(e.to_string()))?;
        write_seal_atomic_fsync(&self.seal_path, &signed)?;
        self.seal = signed;
        Ok(())
    }
}

fn resolve_lexically(path: &Path) -> Result<PathBuf, ServerSealAnchorError> {
    if let Ok(canon) = fs::canonicalize(path) {
        return Ok(canon);
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| ServerSealAnchorError::Io(e.to_string()))?
            .join(path)
    };
    let mut existing = abs.as_path();
    let mut suffix = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut resolved = fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for seg in suffix.into_iter().rev() {
        match Path::new(&seg).components().next() {
            Some(Component::ParentDir) => {
                resolved.pop();
            }
            Some(Component::CurDir) => {}
            _ => resolved.push(seg),
        }
    }
    Ok(resolved)
}

fn assert_outside_pg_dir(
    seal_path: &Path,
    pg_data_dir: &Path,
) -> Result<(), ServerSealAnchorError> {
    let canon_pg = resolve_lexically(pg_data_dir)?;
    let parent = seal_path
        .parent()
        .ok_or_else(|| ServerSealAnchorError::Io("seal path has no parent".to_owned()))?;
    let canon_parent = resolve_lexically(parent)?;
    if canon_parent.starts_with(&canon_pg) {
        return Err(ServerSealAnchorError::SealInsidePgDataDir);
    }
    Ok(())
}

fn write_seal_atomic_fsync(
    path: &Path,
    seal: &SignedAuthoritySeal,
) -> Result<(), ServerSealAnchorError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| ServerSealAnchorError::Io(e.to_string()))?;
    }
    let bytes = canonicalize_jcs_bytes(seal)
        .map_err(|e| ServerSealAnchorError::Verification(e.to_string()))?;
    let seq = SERVER_SEAL_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("seal.jcs");
    let tmp = path.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));

    let write_res = (|| -> Result<(), ServerSealAnchorError> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| ServerSealAnchorError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| ServerSealAnchorError::Io(e.to_string()))?;
        }
        f.write_all(&bytes)
            .map_err(|e| ServerSealAnchorError::Io(e.to_string()))?;
        f.sync_all()
            .map_err(|e| ServerSealAnchorError::Io(e.to_string()))?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        ServerSealAnchorError::Io(e.to_string())
    })?;
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use aifina_store_sqlite::os_secret_store::InMemoryOsSecretStore;

    use super::*;

    fn load(db_epoch: i64, db_seq: i64, dir: &Path) -> Result<ServerSealFileAnchor, String> {
        let key = SigningKey::from_bytes(&[0x42; 32]);
        let vault = Arc::new(InMemoryOsSecretStore::new());
        let payload = AuthoritySealPayload {
            origin_lineage_id: "lin".to_owned(),
            active_lineage_id: "lin".to_owned(),
            expected_writer_epoch: 3,
            high_water_effect_seq: 5,
            high_water_doc_numbers: BTreeMap::new(),
        };
        let pg = dir.join("pgdata");
        let seal = dir.join("vault").join("seal.jcs");
        ServerSealFileAnchor::initialize_new(
            "org",
            seal.clone(),
            &pg,
            Arc::clone(&vault) as Arc<dyn OsSecretStorePort>,
            payload,
            &key,
        )
        .map_err(|e| e.to_string())?;
        ServerSealFileAnchor::load_and_verify(
            "org",
            seal,
            &pg,
            vault as Arc<dyn OsSecretStorePort>,
            key.verifying_key(),
            "lin",
            db_epoch,
            db_seq,
        )
        .map_err(|e| e.to_string())
    }

    #[test]
    fn negative_db_counters_fence_instead_of_wrapping_to_huge_values() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("aifina-seal-neg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

        let ok = load(3, 5, &dir)?;
        assert_eq!(ok.mode(), InstanceWriteMode::ActiveWriter);
        let neg_epoch = load(-1, 5, &dir)?;
        assert_eq!(
            neg_epoch.mode(),
            InstanceWriteMode::FencedReconciliationMode
        );
        let neg_seq = load(3, -1, &dir)?;
        assert_eq!(neg_seq.mode(), InstanceWriteMode::FencedReconciliationMode);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
