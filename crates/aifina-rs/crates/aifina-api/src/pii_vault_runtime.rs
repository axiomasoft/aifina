//! Server-side 152-FZ PII Vault runtime hosted on [`crate::router::ApiState`].
//!
//! Backed by real [`aifina_store_pg::PgPiiVaultStore`] (PG 19 `FORCE RLS`, dynamically routed via
//! [`aifina_store_pg::PlacementRouter`]) in PostgreSQL servers, or real
//! [`aifina_store_sqlite::pii_vault_sqlite::SqlitePiiVaultStore`] (SQLite 3.54 `STRICT`) in
//! standalone mode, plus real `Typst 0.15.1` [`aifina_render::TypstDocumentRenderAdapter`],
//! [`aifina_ports::FileCustodyPort`], persistent external [`FileExternalRetentionKeyring`],
//! persistent external Ed25519-signed [`SignedWormActHistory`], and a registered responsible-person
//! RKN Order 179 signer registry (0 hardcoded signing keys, 0 hardcoded operator details, 0
//! fabricated certificate references).

mod store;

mod retention;
mod signers;
mod subjects;

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aifina_core::{ActorId, OrgId, TenantCtx, canonicalize_jcs_bytes};
use aifina_org::pii_vault::{
    BlindIndexFieldKind, CreateSubjectInput, DestructionActRecord,
    InMemoryExternalRetentionKeyring, PiiEnvelopeCrypto, PiiVaultError, PiiVaultService,
    PiiVaultStore, PreparedSubjectBundle, ReplayReport, RetentionBasis, Rkn179EntityDetails,
    Rkn179Signer, Rkn179SignerEvidenceMode, ScheduledRetentionMandate, SignedWormActHistory,
    SubjectCategory, SubjectRecord, WormDestructionHistorySink,
    reapply_post_cutoff_destruction_acts,
};
use aifina_org::{SQLITE_STRICT_HIERARCHY_DDL, SQLITE_STRICT_PII_VAULT_DDL};
use aifina_ports::{DocumentRenderPort, ExternalRetentionKeyringPort, FileCustodyPort};
use aifina_render::TypstDocumentRenderAdapter;
use aifina_store_pg::{PgPiiVaultStore, PlacementRouter};
use aifina_store_sqlite::pii_vault_sqlite::{SqlitePiiVaultStore, mutations as sqlite_mutations};
use aifina_store_sqlite::three_slot_keystore::FileExternalRetentionKeyring;
use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Backend store configuration dispatching between real PG 19 and real SQLite 3 STRICT stores.
pub enum ServerPiiVaultStore {
    /// Real SQLite 3.54 `STRICT` store with legal-hold & WORM triggers.
    Sqlite(Arc<SqlitePiiVaultStore>),
    /// Static PostgreSQL 19 `FORCE RLS` store running via `TenantTx`.
    Pg(Arc<PgPiiVaultStore>),
    /// Production PostgreSQL 19 `FORCE RLS` store dynamically routed through [`PlacementRouter`].
    PgRouted(Arc<PlacementRouter>),
}

/// Concrete resolved per-request store handle (never in-memory SQLite on PG servers).
pub enum ResolvedPiiVaultStore {
    /// Standalone SQLite store.
    Sqlite(Arc<SqlitePiiVaultStore>),
    /// PostgreSQL 19 store bound to caller's `(tenant_id, actor_id, active_role_id)`.
    Pg(Arc<PgPiiVaultStore>),
}

/// Registered responsible person / destruction commission member authorized to sign RKN Order 179
/// destruction acts (`RKN Order 179 §§3–4`, `Blocker 7`).
#[derive(Clone)]
pub struct RegisteredRkn179Signer {
    /// Internal actor ULID (`usr_...`).
    pub actor_id: String,
    /// Full legal name rendered in the access-controlled signed PDF/A original.
    pub full_name: String,
    /// Official title / position (e.g. `Ответственный за организацию обработки ПДн`).
    pub position: String,
    /// Responsible person's own Ed25519 signing key (certificate thumbprint is derived from it).
    pub signing_key: SigningKey,
}

impl RegisteredRkn179Signer {
    /// Builds a validated [`RegisteredRkn179Signer`].
    pub fn new(
        actor_id: impl Into<String>,
        full_name: impl Into<String>,
        position: impl Into<String>,
        signing_key: SigningKey,
    ) -> Result<Self, PiiVaultError> {
        let actor_id = actor_id.into();
        let full_name = full_name.into();
        let position = position.into();
        if actor_id.trim().is_empty() || full_name.trim().is_empty() || position.trim().is_empty() {
            return Err(PiiVaultError::EvidenceVerification(
                "registered RKN-179 signer requires non-empty actor_id, full_name, and position"
                    .to_owned(),
            ));
        }
        Ok(Self {
            actor_id,
            full_name,
            position,
            signing_key,
        })
    }

    /// Returns the cryptographically bound [`Rkn179Signer`] descriptor.
    #[must_use]
    pub fn to_rkn179_signer(&self) -> Rkn179Signer {
        Rkn179Signer::from_verifying_key(
            self.actor_id.clone(),
            Some(self.full_name.clone()),
            self.position.clone(),
            &self.signing_key.verifying_key(),
        )
    }

    /// Returns the responsible person's Ed25519 verifying key.
    #[must_use]
    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }
}

/// Production JSON config entry for a registered RKN Order 179 responsible signer (`Blocker 7`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rkn179SignerConfigEntry {
    /// Internal actor ULID (`usr_...`).
    pub actor_id: String,
    /// Full legal name rendered in the access-controlled signed PDF/A original.
    pub full_name: String,
    /// Official title / position (e.g. `Ответственный за организацию обработки ПДн`).
    pub position: String,
    /// Path to persistent `0o600` Ed25519 signing key file (32 raw bytes or 64 hex chars).
    /// Relative paths are resolved against the config file's parent directory.
    pub signing_key_path: PathBuf,
}

/// Persistent external WORM destruction history file configuration (stored outside DB & backups).
struct ExternalWormHistoryConfig {
    path: PathBuf,
    signing_key: SigningKey,
}

/// Write-ahead external WORM destruction history sink invoked strictly BEFORE Phase 4 DB commit
/// inside [`aifina_org::pii_vault::PiiDestructionOrchestrator`] (`Blocker 6`).
struct FileWormDestructionHistorySink {
    config: Arc<Mutex<Option<ExternalWormHistoryConfig>>>,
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
        let updated = if cfg.path.exists() {
            let existing = SignedWormActHistory::load_from_file(&cfg.path)?;
            existing.append_act_and_sign(
                act.clone(),
                journal_payload_jcs.to_owned(),
                verified_through_utc_ms,
                &cfg.signing_key,
            )?
        } else {
            SignedWormActHistory::build_signed(
                verified_through_utc_ms,
                &[(act.clone(), journal_payload_jcs.to_owned())],
                &cfg.signing_key,
            )?
        };
        updated.save_atomic_jcs(&cfg.path)
    }
}

/// Live PII Vault runtime attached to [`crate::router::ApiState`].
pub struct PiiVaultRuntime {
    store: Mutex<ServerPiiVaultStore>,
    keyring: Mutex<Arc<dyn ExternalRetentionKeyringPort>>,
    renderer: Arc<dyn DocumentRenderPort>,
    operator: Mutex<Option<Rkn179EntityDetails>>,
    processor: Mutex<Option<Rkn179EntityDetails>>,
    signer_mode: Mutex<Rkn179SignerEvidenceMode>,
    registered_signers: Mutex<HashMap<String, RegisteredRkn179Signer>>,
    worm_history: Arc<Mutex<Option<ExternalWormHistoryConfig>>>,
    retention_mandates: Mutex<HashMap<String, ScheduledRetentionMandate>>,
    retention_mandates_path: Mutex<Option<PathBuf>>,
}

fn generate_ephemeral_signing_key() -> SigningKey {
    let mut seed = Zeroizing::new([0u8; 32]);
    if getrandom::fill(seed.as_mut()).is_err() {
        std::process::abort();
    }
    SigningKey::from_bytes(&seed)
}

/// Loads a persistent 32-byte Ed25519 signing key seed from `path` (64-char hex or raw 32 bytes),
/// or creates one atomically with `0o600` permissions if `create_if_missing` is `true`.
pub fn load_or_init_external_signing_key(
    path: &Path,
    create_if_missing: bool,
) -> Result<SigningKey, PiiVaultError> {
    if create_if_missing
        && !path
            .try_exists()
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?
    {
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

impl PiiVaultRuntime {
    /// Initializes a standalone [`PiiVaultRuntime`] backed by real SQLite 3.54 `STRICT` DDL
    /// and real `Typst 0.15.1` PDF/A-2u rendering (for standalone/test servers).
    ///
    /// Operator legal details and responsible signers MUST be explicitly configured/registered
    /// before RKN-179 destruction evidence can be issued (zero hardcoded keys or operator names).
    #[must_use]
    pub fn new_standalone_sqlite() -> Self {
        let store = sqlite_mutations::open_in_memory_bootstrapped(
            SQLITE_STRICT_HIERARCHY_DDL,
            SQLITE_STRICT_PII_VAULT_DDL,
        )
        .unwrap_or_else(|_| std::process::abort());
        Self {
            store: Mutex::new(ServerPiiVaultStore::Sqlite(Arc::new(store))),
            keyring: Mutex::new(Arc::new(InMemoryExternalRetentionKeyring::new())),
            renderer: Arc::new(TypstDocumentRenderAdapter::new()),
            operator: Mutex::new(None),
            processor: Mutex::new(None),
            signer_mode: Mutex::new(
                Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames,
            ),
            registered_signers: Mutex::new(HashMap::new()),
            worm_history: Arc::new(Mutex::new(None)),
            retention_mandates: Mutex::new(HashMap::new()),
            retention_mandates_path: Mutex::new(None),
        }
    }

    /// Initializes a PostgreSQL-routed [`PiiVaultRuntime`] with an explicit external retention
    /// keyring adapter (ZERO in-memory SQLite DB and ZERO in-memory keyring constructed).
    #[must_use]
    pub fn new_pg_routed_with_keyring(
        router: Arc<PlacementRouter>,
        keyring: Arc<dyn ExternalRetentionKeyringPort>,
    ) -> Self {
        Self {
            store: Mutex::new(ServerPiiVaultStore::PgRouted(router)),
            keyring: Mutex::new(keyring),
            renderer: Arc::new(TypstDocumentRenderAdapter::new()),
            operator: Mutex::new(None),
            processor: Mutex::new(None),
            signer_mode: Mutex::new(
                Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames,
            ),
            registered_signers: Mutex::new(HashMap::new()),
            worm_history: Arc::new(Mutex::new(None)),
            retention_mandates: Mutex::new(HashMap::new()),
            retention_mandates_path: Mutex::new(None),
        }
    }

    /// Initializes a PostgreSQL-routed [`PiiVaultRuntime`] without creating an in-memory SQLite DB.
    #[must_use]
    pub fn new_pg_routed(router: Arc<PlacementRouter>) -> Self {
        Self::new_pg_routed_with_keyring(router, Arc::new(InMemoryExternalRetentionKeyring::new()))
    }

    /// Switches the runtime store to a static PostgreSQL 19 `FORCE RLS` store (`aifina_runtime`).
    pub fn configure_pg_store(&self, pg: Arc<PgPiiVaultStore>) {
        *lock_ignoring_poison(&self.store) = ServerPiiVaultStore::Pg(pg);
    }

    /// Switches the runtime store to a dynamically routed PostgreSQL 19 `FORCE RLS` store backed
    /// by [`PlacementRouter`] (`Blocker 1` production PG persistence across restarts).
    pub fn configure_pg_routed(&self, router: Arc<PlacementRouter>) {
        *lock_ignoring_poison(&self.store) = ServerPiiVaultStore::PgRouted(router);
    }

    /// Returns `true` iff this runtime is backed by PostgreSQL (static or routed).
    #[must_use]
    pub fn is_pg_backed(&self) -> bool {
        self.store.lock().ok().is_some_and(|g| {
            matches!(
                *g,
                ServerPiiVaultStore::Pg(_) | ServerPiiVaultStore::PgRouted(_)
            )
        })
    }

    /// Opens and configures a persistent external [`FileExternalRetentionKeyring`] residing
    /// strictly outside `db_dir` (`Blocker 1`).
    pub fn configure_persistent_keyring(
        &self,
        keyring_path: PathBuf,
        db_dir: &Path,
    ) -> Result<(), PiiVaultError> {
        let kr = FileExternalRetentionKeyring::open_outside_db_dir(keyring_path, db_dir)
            .map_err(|e| PiiVaultError::Storage(format!("external keyring error: {e}")))?;
        self.set_keyring(Arc::new(kr));
        Ok(())
    }

    /// Replaces the external retention keyring adapter (e.g., `FileExternalRetentionKeyring` or KMS).
    pub fn set_keyring(&self, keyring: Arc<dyn ExternalRetentionKeyringPort>) {
        *lock_ignoring_poison(&self.keyring) = keyring;
    }

    /// Returns the active external retention keyring port.
    #[must_use]
    pub fn keyring(&self) -> Arc<dyn ExternalRetentionKeyringPort> {
        Arc::clone(&lock_ignoring_poison(&self.keyring))
    }
}

/// Locks `mutex` even when a panicking thread poisoned it.
///
/// The guarded values here are whole `Arc`/enum handles that are only ever replaced, never
/// updated in place, so a poisoned lock cannot hide a half-written state. Skipping the update
/// or substituting a fresh in-memory keyring instead would silently put new PII data keys into
/// a keyring that is lost on restart.
fn lock_ignoring_poison<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn persist_mandates_atomic_jcs(
    path: &Path,
    mandates: &[ScheduledRetentionMandate],
) -> Result<(), PiiVaultError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            PiiVaultError::Storage(format!("create retention mandates parent dir: {e}"))
        })?;
    }
    let jcs = canonicalize_jcs_bytes(mandates)
        .map_err(|e| PiiVaultError::Storage(format!("retention mandates JCS encode: {e}")))?;
    let tmp = path.with_extension("mandates.tmp");
    {
        let mut f = fs::File::create(&tmp)
            .map_err(|e| PiiVaultError::Storage(format!("create retention mandates tmp: {e}")))?;
        f.write_all(&jcs)
            .map_err(|e| PiiVaultError::Storage(format!("write retention mandates tmp: {e}")))?;
        f.sync_all()
            .map_err(|e| PiiVaultError::Storage(format!("fsync retention mandates tmp: {e}")))?;
    }
    fs::rename(&tmp, path)
        .map_err(|e| PiiVaultError::Storage(format!("rename retention mandates tmp: {e}")))?;
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Ok(dir) = fs::File::open(parent)
    {
        dir.sync_all().map_err(|e| {
            PiiVaultError::Storage(format!("fsync retention mandates parent dir: {e}"))
        })?;
    }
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

    fn poison<T: Send>(mutex: &Mutex<T>) {
        std::thread::scope(|scope| {
            let joined = scope
                .spawn(|| {
                    let _guard = mutex.lock();
                    std::panic::resume_unwind(Box::new("poison the lock"));
                })
                .join();
            assert!(joined.is_err());
        });
        assert!(mutex.is_poisoned());
    }

    #[test]
    fn keyring_survives_a_poisoned_lock_without_falling_back_to_memory() {
        let runtime = PiiVaultRuntime::new_standalone_sqlite();
        poison(&runtime.keyring);
        let replacement: Arc<dyn ExternalRetentionKeyringPort> =
            Arc::new(InMemoryExternalRetentionKeyring::new());
        runtime.set_keyring(Arc::clone(&replacement));
        assert!(
            Arc::ptr_eq(&runtime.keyring(), &replacement),
            "set_keyring must take effect and keyring() must return it after a poisoned lock"
        );
    }
}
