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
    if path.exists() {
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
        return Ok(SigningKey::from_bytes(&seed));
    }

    if !create_if_missing {
        return Err(PiiVaultError::Storage(format!(
            "external signing key '{}' is missing",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    }
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(seed.as_mut())
        .map_err(|e| PiiVaultError::Crypto(format!("CSPRNG key init failed: {e}")))?;
    let hex_seed = Zeroizing::new(hex::encode(seed.as_slice()));
    let tmp = path.with_extension("key.tmp");
    {
        let mut f = fs::File::create(&tmp).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        }
        f.write_all(hex_seed.as_bytes())
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        f.sync_all()
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    }
    fs::rename(&tmp, path).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    Ok(SigningKey::from_bytes(&seed))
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
        if let Ok(mut g) = self.store.lock() {
            *g = ServerPiiVaultStore::Pg(pg);
        }
    }

    /// Switches the runtime store to a dynamically routed PostgreSQL 19 `FORCE RLS` store backed
    /// by [`PlacementRouter`] (`Blocker 1` production PG persistence across restarts).
    pub fn configure_pg_routed(&self, router: Arc<PlacementRouter>) {
        if let Ok(mut g) = self.store.lock() {
            *g = ServerPiiVaultStore::PgRouted(router);
        }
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
        if let Ok(mut g) = self.keyring.lock() {
            *g = keyring;
        }
    }

    /// Returns the active external retention keyring port.
    #[must_use]
    pub fn keyring(&self) -> Arc<dyn ExternalRetentionKeyringPort> {
        self.keyring
            .lock()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|_| Arc::new(InMemoryExternalRetentionKeyring::new()))
    }

    /// Configures the deployment's RKN Order 179 operator (and optional processor) legal details.
    pub fn configure_operator(
        &self,
        operator: Rkn179EntityDetails,
        processor: Option<Rkn179EntityDetails>,
    ) -> Result<(), PiiVaultError> {
        if operator.legal_name.trim().is_empty()
            || operator.inn.trim().is_empty()
            || operator.address.trim().is_empty()
        {
            return Err(PiiVaultError::EvidenceVerification(
                "RKN-179 operator legal_name, inn, and address must be non-empty".to_owned(),
            ));
        }
        if let Ok(mut g) = self.operator.lock() {
            *g = Some(operator);
        }
        if let Ok(mut g) = self.processor.lock() {
            *g = processor;
        }
        Ok(())
    }

    /// Sets the RKN-179 PDF signer rendering mode (default: `ControlledSignedOriginalWithCommissionNames`).
    pub fn set_signer_mode(&self, mode: Rkn179SignerEvidenceMode) {
        if let Ok(mut g) = self.signer_mode.lock() {
            *g = mode;
        }
    }

    /// Registers a responsible person / commission member authorized to sign RKN-179 destruction
    /// acts with their own real name, position, and cryptographic signing key (`Blocker 7`).
    pub fn register_responsible_signer(
        &self,
        signer: RegisteredRkn179Signer,
    ) -> Result<(), PiiVaultError> {
        let mut g = self
            .registered_signers
            .lock()
            .map_err(|_| PiiVaultError::Storage("signer registry lock poisoned".to_owned()))?;
        g.insert(signer.actor_id.clone(), signer);
        Ok(())
    }

    /// Loads and validates production responsible RKN-179 signers from a JSON config file
    /// (`Blocker 7`). Fails closed on missing file, empty list, malformed JSON, invalid `ActorId`,
    /// duplicate `actorId`, empty name/position, or missing/invalid signing key file.
    pub fn load_responsible_signers_from_file(
        &self,
        config_path: &Path,
    ) -> Result<usize, PiiVaultError> {
        let raw = fs::read(config_path).map_err(|e| {
            PiiVaultError::EvidenceVerification(format!(
                "failed to read RKN-179 signers config '{}': {e}",
                config_path.display()
            ))
        })?;
        let entries: Vec<Rkn179SignerConfigEntry> = serde_json::from_slice(&raw).map_err(|e| {
            PiiVaultError::EvidenceVerification(format!(
                "invalid RKN-179 signers config '{}': {e}",
                config_path.display()
            ))
        })?;
        if entries.is_empty() {
            return Err(PiiVaultError::EvidenceVerification(format!(
                "RKN-179 signers config '{}' must contain at least one responsible signer",
                config_path.display()
            )));
        }
        let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
        let mut validated = HashMap::with_capacity(entries.len());
        for entry in entries {
            ActorId::parse(&entry.actor_id).map_err(|e| {
                PiiVaultError::EvidenceVerification(format!(
                    "invalid actorId '{}' in RKN-179 signers config: {e}",
                    entry.actor_id
                ))
            })?;
            if validated.contains_key(&entry.actor_id) {
                return Err(PiiVaultError::EvidenceVerification(format!(
                    "duplicate actorId '{}' in RKN-179 signers config",
                    entry.actor_id
                )));
            }
            let key_path = if entry.signing_key_path.is_relative() {
                base_dir.join(&entry.signing_key_path)
            } else {
                entry.signing_key_path.clone()
            };
            let sk = load_or_init_external_signing_key(&key_path, false)?;
            let signer = RegisteredRkn179Signer::new(
                entry.actor_id.clone(),
                entry.full_name,
                entry.position,
                sk,
            )?;
            validated.insert(entry.actor_id, signer);
        }
        let count = validated.len();
        let mut g = self
            .registered_signers
            .lock()
            .map_err(|_| PiiVaultError::Storage("signer registry lock poisoned".to_owned()))?;
        for (aid, signer) in validated {
            g.insert(aid, signer);
        }
        Ok(count)
    }

    /// Returns the number of registered responsible RKN-179 signers.
    #[must_use]
    pub fn registered_signer_count(&self) -> usize {
        self.registered_signers.lock().map(|g| g.len()).unwrap_or(0)
    }

    /// Resolves a registered responsible signer by authenticated `actor_id` (fails closed if
    /// unregistered so RKN-179 evidence can never fabricate signer identities or certificates).
    pub fn resolve_responsible_signer(
        &self,
        actor_id: &str,
    ) -> Result<RegisteredRkn179Signer, PiiVaultError> {
        let g = self
            .registered_signers
            .lock()
            .map_err(|_| PiiVaultError::Storage("signer registry lock poisoned".to_owned()))?;
        g.get(actor_id).cloned().ok_or_else(|| {
            PiiVaultError::Forbidden(format!(
                "actor '{actor_id}' is not registered as a responsible RKN-179 signer with verified credentials"
            ))
        })
    }

    /// Configures the external Ed25519-signed WORM destruction history file (outside DB & backups).
    pub fn configure_worm_history_file(&self, path: PathBuf, signing_key: SigningKey) {
        if let Ok(mut g) = self.worm_history.lock() {
            *g = Some(ExternalWormHistoryConfig { path, signing_key });
        }
    }

    /// Returns the verifying key of the configured external WORM history file, if any.
    #[must_use]
    pub fn worm_history_verifying_key(&self) -> Option<VerifyingKey> {
        self.worm_history
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.signing_key.verifying_key()))
    }

    /// Initializes or checkpoints the configured external WORM history file through `cutoff_utc_ms`.
    pub fn checkpoint_worm_history(&self, cutoff_utc_ms: i64) -> Result<(), PiiVaultError> {
        let g = self
            .worm_history
            .lock()
            .map_err(|_| PiiVaultError::Storage("worm history lock poisoned".to_owned()))?;
        let Some(cfg) = g.as_ref() else {
            return Err(PiiVaultError::WormHistoryUnverifiable(
                "external WORM history file not configured".to_owned(),
            ));
        };
        let next = if cfg.path.exists() {
            let existing = SignedWormActHistory::load_from_file(&cfg.path)?;
            existing.verify_through_cutoff(
                existing.verified_through_utc_ms,
                &cfg.signing_key.verifying_key(),
            )?;
            let acts: Vec<(DestructionActRecord, String)> = existing
                .entries
                .iter()
                .map(|e| (e.act.clone(), e.journal_payload_jcs.clone()))
                .collect();
            let cutoff = existing.verified_through_utc_ms.max(cutoff_utc_ms);
            SignedWormActHistory::build_signed(cutoff, &acts, &cfg.signing_key)?
        } else {
            SignedWormActHistory::build_signed(cutoff_utc_ms, &[], &cfg.signing_key)?
        };
        next.save_atomic_jcs(&cfg.path)
    }

    /// Appends a newly committed destruction act to the external signed WORM history file (if configured).
    pub fn record_committed_act_to_worm_history(
        &self,
        act: DestructionActRecord,
        journal_payload_jcs: String,
        verified_through_utc_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let g = self
            .worm_history
            .lock()
            .map_err(|_| PiiVaultError::Storage("worm history lock poisoned".to_owned()))?;
        let Some(cfg) = g.as_ref() else {
            return Ok(());
        };
        let updated = if cfg.path.exists() {
            let existing = SignedWormActHistory::load_from_file(&cfg.path)?;
            existing.append_act_and_sign(
                act,
                journal_payload_jcs,
                verified_through_utc_ms,
                &cfg.signing_key,
            )?
        } else {
            SignedWormActHistory::build_signed(
                verified_through_utc_ms,
                &[(act, journal_payload_jcs)],
                &cfg.signing_key,
            )?
        };
        updated.save_atomic_jcs(&cfg.path)
    }

    /// Verifies the surviving external WORM destruction history through `required_cutoff_utc_ms`
    /// and replays all post-cutoff acts for `ctx.org_id` strictly BEFORE serving traffic (`Blocker 6`).
    pub async fn verify_and_replay_worm_history_for_org(
        &self,
        ctx: &TenantCtx,
        required_cutoff_utc_ms: i64,
    ) -> Result<ReplayReport, PiiVaultError> {
        let (path, vk) = {
            let g = self
                .worm_history
                .lock()
                .map_err(|_| PiiVaultError::Storage("worm history lock poisoned".to_owned()))?;
            let Some(cfg) = g.as_ref() else {
                return Err(PiiVaultError::WormHistoryUnverifiable(
                    "external WORM destruction history path is not configured; refusing to open traffic"
                        .to_owned(),
                ));
            };
            (cfg.path.clone(), cfg.signing_key.verifying_key())
        };

        let history = SignedWormActHistory::load_from_file(&path)?;
        let keyring = self.keyring();
        match self.store_for_ctx(ctx)? {
            ResolvedPiiVaultStore::Sqlite(s) => {
                reapply_post_cutoff_destruction_acts(
                    s.as_ref(),
                    keyring.as_ref(),
                    ctx.org_id.as_str(),
                    required_cutoff_utc_ms,
                    Some(&history),
                    &vk,
                )
                .await
            }
            ResolvedPiiVaultStore::Pg(p) => {
                reapply_post_cutoff_destruction_acts(
                    p.as_ref(),
                    keyring.as_ref(),
                    ctx.org_id.as_str(),
                    required_cutoff_utc_ms,
                    Some(&history),
                    &vk,
                )
                .await
            }
        }
    }

    /// Configures a persistent JSON file for Ed25519-signed [`ScheduledRetentionMandate`] records
    /// and fail-closed loads & verifies all existing persisted mandates on boot (`Major 6`).
    pub fn configure_and_load_retention_mandates_file(
        &self,
        path: PathBuf,
    ) -> Result<usize, PiiVaultError> {
        let loaded = if path.exists() {
            let raw = fs::read(&path).map_err(|e| {
                PiiVaultError::Storage(format!(
                    "failed to read persisted retention mandates '{}': {e}",
                    path.display()
                ))
            })?;
            let entries: Vec<ScheduledRetentionMandate> =
                serde_json::from_slice(&raw).map_err(|e| {
                    PiiVaultError::EvidenceVerification(format!(
                        "corrupted retention mandates file '{}': {e}",
                        path.display()
                    ))
                })?;
            let mut validated = HashMap::with_capacity(entries.len());
            for mandate in entries {
                let signer =
                    self.resolve_responsible_signer(mandate.authorized_by_officer_id.as_str())?;
                mandate.verify_signature(&mandate.org_id, &signer.verifying_key())?;
                if validated.contains_key(mandate.org_id.as_str()) {
                    return Err(PiiVaultError::EvidenceVerification(format!(
                        "duplicate retention mandate for org '{}' in '{}'",
                        mandate.org_id,
                        path.display()
                    )));
                }
                validated.insert(mandate.org_id.as_str().to_owned(), mandate);
            }
            validated
        } else {
            HashMap::new()
        };

        let count = loaded.len();
        {
            let mut p = self.retention_mandates_path.lock().map_err(|_| {
                PiiVaultError::Storage("retention mandates path lock poisoned".to_owned())
            })?;
            *p = Some(path);
        }
        {
            let mut g = self.retention_mandates.lock().map_err(|_| {
                PiiVaultError::Storage("retention mandates lock poisoned".to_owned())
            })?;
            for (org_id, mandate) in loaded {
                g.insert(org_id, mandate);
            }
        }
        Ok(count)
    }

    /// Registers a verified officer-signed [`ScheduledRetentionMandate`] for automated expiry sweeps
    /// (`Major 6`). Verifies the officer is registered and the Ed25519 signature + validity window
    /// are valid, and atomically persists to `retention_mandates_path` when configured so the
    /// scheduler survives restarts!
    pub fn register_retention_mandate(
        &self,
        mandate: ScheduledRetentionMandate,
        now_epoch_secs: i64,
    ) -> Result<(), PiiVaultError> {
        let signer = self.resolve_responsible_signer(mandate.authorized_by_officer_id.as_str())?;
        mandate.verify(&mandate.org_id, &signer.verifying_key(), now_epoch_secs)?;
        let persist_path = self
            .retention_mandates_path
            .lock()
            .map_err(|_| {
                PiiVaultError::Storage("retention mandates path lock poisoned".to_owned())
            })?
            .clone();
        let mut g = self
            .retention_mandates
            .lock()
            .map_err(|_| PiiVaultError::Storage("retention mandates lock poisoned".to_owned()))?;
        let mut next = g.clone();
        next.insert(mandate.org_id.as_str().to_owned(), mandate);
        if let Some(ref path) = persist_path {
            let mut ordered: Vec<ScheduledRetentionMandate> = next.values().cloned().collect();
            ordered.sort_by(|a, b| a.org_id.as_str().cmp(b.org_id.as_str()));
            persist_mandates_atomic_jcs(path, &ordered)?;
        }
        *g = next;
        Ok(())
    }

    /// Returns all registered scheduled retention mandates for the production expiry worker.
    #[must_use]
    pub fn registered_mandates(&self) -> Vec<ScheduledRetentionMandate> {
        self.retention_mandates
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns a cloned handle to the raw backend store configuration.
    pub fn current_store(&self) -> Result<ServerPiiVaultStore, PiiVaultError> {
        let g = self
            .store
            .lock()
            .map_err(|_| PiiVaultError::Storage("pii vault store lock poisoned".to_owned()))?;
        Ok(match &*g {
            ServerPiiVaultStore::Sqlite(s) => ServerPiiVaultStore::Sqlite(Arc::clone(s)),
            ServerPiiVaultStore::Pg(p) => ServerPiiVaultStore::Pg(Arc::clone(p)),
            ServerPiiVaultStore::PgRouted(r) => ServerPiiVaultStore::PgRouted(Arc::clone(r)),
        })
    }

    /// Resolves a concrete per-request store bound to `ctx` (using `PlacementRouter` on PG servers).
    pub fn store_for_ctx(&self, ctx: &TenantCtx) -> Result<ResolvedPiiVaultStore, PiiVaultError> {
        match self.current_store()? {
            ServerPiiVaultStore::Sqlite(s) => Ok(ResolvedPiiVaultStore::Sqlite(s)),
            ServerPiiVaultStore::Pg(p) => Ok(ResolvedPiiVaultStore::Pg(p)),
            ServerPiiVaultStore::PgRouted(router) => Ok(ResolvedPiiVaultStore::Pg(Arc::new(
                PgPiiVaultStore::from_router(
                    router,
                    ctx.tenant_id.as_str(),
                    ctx.actor_id.as_str(),
                    &ctx.active_role_id,
                ),
            ))),
        }
    }

    /// Ensures `org_id` exists in standalone SQLite `core_organization` for FK satisfaction.
    pub fn ensure_sqlite_org_seeded(&self, org_id: &str) -> Result<(), PiiVaultError> {
        let ServerPiiVaultStore::Sqlite(sqlite) = self.current_store()? else {
            return Ok(());
        };
        sqlite_mutations::ensure_org_seeded(sqlite.as_ref(), org_id)
    }

    /// Persists a `party_party` row in the active store (SQLite OR PostgreSQL `TenantTx`) using
    /// surrogate naming for `kind = 'person'`.
    pub async fn insert_party_for_ctx(
        &self,
        ctx: &TenantCtx,
        party_id: &str,
        kind: &str,
        name: &str,
        pii_subject_id: Option<&str>,
        created_at_ms: i64,
    ) -> Result<(), PiiVaultError> {
        match self.store_for_ctx(ctx)? {
            ResolvedPiiVaultStore::Sqlite(sqlite) => sqlite_mutations::insert_party_row(
                sqlite.as_ref(),
                ctx.org_id.as_str(),
                party_id,
                kind,
                name,
                pii_subject_id,
                created_at_ms,
            ),
            ResolvedPiiVaultStore::Pg(pg) => {
                pg.insert_party_row(
                    ctx.org_id.as_str(),
                    party_id,
                    kind,
                    name,
                    pii_subject_id,
                    created_at_ms,
                )
                .await
            }
        }
    }

    /// Builds a typed [`PiiVaultService`] bound to a specific responsible signer's [`SigningKey`],
    /// the configured operator details, and the write-ahead external WORM history sink (`Blocker 6`).
    /// Fails closed if operator details are missing or if PG-backed without configured WORM history!
    pub fn service_for_signer<S: PiiVaultStore>(
        &self,
        store: Arc<S>,
        custody: Arc<dyn FileCustodyPort>,
        signer_key: SigningKey,
    ) -> Result<PiiVaultService<S>, PiiVaultError> {
        let operator = self
            .operator
            .lock()
            .map_err(|_| PiiVaultError::Storage("operator lock poisoned".to_owned()))?
            .clone()
            .ok_or_else(|| {
                PiiVaultError::EvidenceVerification(
                    "RKN-179 operator legal details are not configured on PiiVaultRuntime"
                        .to_owned(),
                )
            })?;
        let processor = self
            .processor
            .lock()
            .map_err(|_| PiiVaultError::Storage("processor lock poisoned".to_owned()))?
            .clone();
        let signer_mode = self
            .signer_mode
            .lock()
            .map(|g| *g)
            .unwrap_or(Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames);
        let has_worm = self
            .worm_history
            .lock()
            .map_err(|_| PiiVaultError::Storage("worm history lock poisoned".to_owned()))?
            .is_some();
        if self.is_pg_backed() && !has_worm {
            return Err(PiiVaultError::WormHistoryUnverifiable(
                "production PostgreSQL destruction requires configured external WORM history file"
                    .to_owned(),
            ));
        }
        let svc = PiiVaultService::new(
            store,
            self.keyring(),
            Arc::clone(&self.renderer),
            custody,
            signer_key,
            operator,
            processor,
            signer_mode,
        );
        Ok(if has_worm {
            svc.with_worm_sink(Arc::new(FileWormDestructionHistorySink {
                config: Arc::clone(&self.worm_history),
            }))
        } else {
            svc
        })
    }

    /// Builds a read/create [`PiiVaultService`] (does not require a destruction signer key; uses
    /// an ephemeral key solely to satisfy non-signing reads/creates).
    pub fn service_for_read_or_create<S: PiiVaultStore>(
        &self,
        store: Arc<S>,
        custody: Arc<dyn FileCustodyPort>,
    ) -> PiiVaultService<S> {
        let operator =
            self.operator
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or(Rkn179EntityDetails {
                    legal_name: String::new(),
                    inn: String::new(),
                    address: String::new(),
                });
        let processor = self.processor.lock().ok().and_then(|g| g.clone());
        let signer_mode = self
            .signer_mode
            .lock()
            .map(|g| *g)
            .unwrap_or(Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames);
        PiiVaultService::new(
            store,
            self.keyring(),
            Arc::clone(&self.renderer),
            custody,
            generate_ephemeral_signing_key(),
            operator,
            processor,
            signer_mode,
        )
    }

    /// Prepares an encrypted [`PreparedSubjectBundle`] (deriving org BIK v1, wrapping DEKs via the
    /// external keyring, encrypting `CORE_PII` & `OPERATIONAL_PII`, computing blind indexes) WITHOUT
    /// yet committing to the database — enabling single-TX atomic co-commit with `party_party`,
    /// `sys_outbox`, and `cmd_receipt` (`Blocker 2` regression fix).
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_person_subject_bundle_for_ctx(
        &self,
        ctx: &TenantCtx,
        custody: Arc<dyn FileCustodyPort>,
        subject_id: String,
        party_id: Option<String>,
        category: SubjectCategory,
        basis: RetentionBasis,
        effective_retain_until: Option<String>,
        active_fz402_hold: bool,
        litigation_hold: bool,
        core_pii_json: Zeroizing<Vec<u8>>,
        operational_pii_json: Zeroizing<Vec<u8>>,
        blind_index_fields: Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
        now_ms: i64,
        today_utc: String,
    ) -> Result<PreparedSubjectBundle, PiiVaultError> {
        let org_id = ctx.org_id.clone();
        let kek = self
            .keyring()
            .get_or_create_bucket_key(&format!("ORG_BIK_ROOT:{}", org_id.as_str()))?;
        let bik =
            PiiEnvelopeCrypto::derive_bik_org(org_id.as_str(), &kek, 1, b"aifina-org-bik-salt-v1")?;
        let input = CreateSubjectInput {
            org_id,
            subject_id,
            party_id,
            subject_category: category,
            max_retention_basis: basis,
            effective_retain_until,
            active_fz402_hold,
            litigation_hold,
            core_pii_json,
            operational_pii_json,
            blind_index_fields,
            kek_version: 1,
            active_biks: vec![(1, bik)],
            created_at_ms: now_ms,
            creation_date_utc: today_utc,
        };
        match self.store_for_ctx(ctx)? {
            ResolvedPiiVaultStore::Sqlite(s) => self
                .service_for_read_or_create(s, custody)
                .prepare_subject_bundle(input),
            ResolvedPiiVaultStore::Pg(p) => self
                .service_for_read_or_create(p, custody)
                .prepare_subject_bundle(input),
        }
    }

    /// Atomically persists `party_party` and `PreparedSubjectBundle` inside ONE standalone SQLite
    /// `BEGIN IMMEDIATE` transaction.
    pub fn insert_sqlite_person_party_and_subject_bundle(
        &self,
        ctx: &TenantCtx,
        party_id: &str,
        party_kind: &str,
        party_name: &str,
        bundle: &PreparedSubjectBundle,
        created_at_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let ResolvedPiiVaultStore::Sqlite(sqlite) = self.store_for_ctx(ctx)? else {
            return Err(PiiVaultError::Storage(
                "insert_sqlite_person_party_and_subject_bundle called on PostgreSQL runtime"
                    .to_owned(),
            ));
        };
        sqlite.insert_person_party_and_subject_bundle(
            ctx.org_id.as_str(),
            party_id,
            party_kind,
            party_name,
            &bundle.subject,
            &bundle.keys,
            &bundle.ciphers,
            &bundle.blind_indexes,
            created_at_ms,
        )
    }

    /// Helper to derive an org BIK v1 key (zeroizing) and create a person subject on SQLite or PG.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_person_subject_for_ctx(
        &self,
        ctx: &TenantCtx,
        custody: Arc<dyn FileCustodyPort>,
        subject_id: String,
        party_id: Option<String>,
        category: SubjectCategory,
        basis: RetentionBasis,
        effective_retain_until: Option<String>,
        active_fz402_hold: bool,
        litigation_hold: bool,
        core_pii_json: Zeroizing<Vec<u8>>,
        operational_pii_json: Zeroizing<Vec<u8>>,
        blind_index_fields: Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
        now_ms: i64,
        today_utc: String,
    ) -> Result<SubjectRecord, PiiVaultError> {
        let org_id = ctx.org_id.clone();
        self.ensure_sqlite_org_seeded(org_id.as_str())?;
        let kek = self
            .keyring()
            .get_or_create_bucket_key(&format!("ORG_BIK_ROOT:{}", org_id.as_str()))?;
        let bik =
            PiiEnvelopeCrypto::derive_bik_org(org_id.as_str(), &kek, 1, b"aifina-org-bik-salt-v1")?;
        let input = CreateSubjectInput {
            org_id,
            subject_id,
            party_id,
            subject_category: category,
            max_retention_basis: basis,
            effective_retain_until,
            active_fz402_hold,
            litigation_hold,
            core_pii_json,
            operational_pii_json,
            blind_index_fields,
            kek_version: 1,
            active_biks: vec![(1, bik)],
            created_at_ms: now_ms,
            creation_date_utc: today_utc,
        };
        match self.store_for_ctx(ctx)? {
            ResolvedPiiVaultStore::Sqlite(s) => {
                self.service_for_read_or_create(s, custody)
                    .create_subject(input)
                    .await
            }
            ResolvedPiiVaultStore::Pg(p) => {
                self.service_for_read_or_create(p, custody)
                    .create_subject(input)
                    .await
            }
        }
    }

    /// Convenience helper for standalone/test seeding without a full [`TenantCtx`].
    #[allow(clippy::too_many_arguments)]
    pub async fn create_person_subject(
        &self,
        custody: Arc<dyn FileCustodyPort>,
        org_id: OrgId,
        subject_id: String,
        party_id: Option<String>,
        category: SubjectCategory,
        basis: RetentionBasis,
        effective_retain_until: Option<String>,
        active_fz402_hold: bool,
        litigation_hold: bool,
        core_pii_json: Zeroizing<Vec<u8>>,
        operational_pii_json: Zeroizing<Vec<u8>>,
        blind_index_fields: Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
        now_ms: i64,
        today_utc: String,
    ) -> Result<SubjectRecord, PiiVaultError> {
        let synthetic_ctx = TenantCtx {
            tenant_id: aifina_core::TenantId::from_parts(1_700_000_000_000, 0, 1),
            org_id,
            actor_id: aifina_core::ActorId::from_parts(1_700_000_000_000, 0, 1),
            actor_kind: aifina_core::ActorKind::Service,
            session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 1),
            active_role_id: "sys.worker".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: aifina_core::CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        };
        self.create_person_subject_for_ctx(
            &synthetic_ctx,
            custody,
            subject_id,
            party_id,
            category,
            basis,
            effective_retain_until,
            active_fz402_hold,
            litigation_hold,
            core_pii_json,
            operational_pii_json,
            blind_index_fields,
            now_ms,
            today_utc,
        )
        .await
    }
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
