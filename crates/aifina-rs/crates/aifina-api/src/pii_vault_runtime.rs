//! Server-side 152-FZ PII Vault runtime hosted on [`crate::router::ApiState`].
//!
//! Backed by real [`aifina_store_pg::PgPiiVaultStore`] (PG 19 `FORCE RLS`) when a PG pool is
//! configured, or real [`aifina_store_sqlite::pii_vault_sqlite::SqlitePiiVaultStore`] (SQLite 3.54
//! `STRICT` with full legal-hold/WORM triggers) in standalone mode, plus real `Typst 0.15.1`
//! [`aifina_render::TypstDocumentRenderAdapter`] and [`aifina_ports::FileCustodyPort`].

use std::sync::{Arc, Mutex};

use aifina_org::pii_vault::{
    BlindIndexFieldKind, CreateSubjectInput, InMemoryExternalRetentionKeyring, PiiEnvelopeCrypto,
    PiiVaultError, PiiVaultService, PiiVaultStore, RetentionBasis, Rkn179EntityDetails,
    Rkn179Signer, Rkn179SignerEvidenceMode, SubjectCategory,
};
use aifina_org::{SQLITE_STRICT_HIERARCHY_DDL, SQLITE_STRICT_PII_VAULT_DDL};
use aifina_ports::{DocumentRenderPort, ExternalRetentionKeyringPort, FileCustodyPort};
use aifina_render::TypstDocumentRenderAdapter;
use aifina_store_pg::PgPiiVaultStore;
use aifina_store_sqlite::pii_vault_sqlite::{SqlitePiiVaultStore, mutations as sqlite_mutations};
use ed25519_dalek::{SigningKey, VerifyingKey};

/// Backend store enum dispatching between real PG 19 and real SQLite 3 STRICT stores.
pub enum ServerPiiVaultStore {
    /// Real SQLite 3.54 `STRICT` store with legal-hold & WORM triggers.
    Sqlite(Arc<SqlitePiiVaultStore>),
    /// Real PostgreSQL 19 `FORCE RLS` store running via `TenantTx`.
    Pg(Arc<PgPiiVaultStore>),
}

/// Live PII Vault runtime attached to [`crate::router::ApiState`].
pub struct PiiVaultRuntime {
    store: Mutex<ServerPiiVaultStore>,
    keyring: Mutex<Arc<dyn ExternalRetentionKeyringPort>>,
    renderer: Arc<dyn DocumentRenderPort>,
    signing_key: SigningKey,
    operator: Rkn179EntityDetails,
    processor: Option<Rkn179EntityDetails>,
    signer_mode: Rkn179SignerEvidenceMode,
}

impl PiiVaultRuntime {
    /// Initializes a standalone [`PiiVaultRuntime`] backed by real SQLite 3.54 `STRICT` DDL
    /// and real `Typst 0.15.1` PDF/A-2u rendering.
    #[must_use]
    pub fn new_standalone_sqlite() -> Self {
        let store = sqlite_mutations::open_in_memory_bootstrapped(
            SQLITE_STRICT_HIERARCHY_DDL,
            SQLITE_STRICT_PII_VAULT_DDL,
        )
        .unwrap_or_else(|_| std::process::abort());
        let signing_key = SigningKey::from_bytes(&[0x42u8; 32]);
        Self {
            store: Mutex::new(ServerPiiVaultStore::Sqlite(Arc::new(store))),
            keyring: Mutex::new(Arc::new(InMemoryExternalRetentionKeyring::new())),
            renderer: Arc::new(TypstDocumentRenderAdapter::new()),
            signing_key,
            operator: Rkn179EntityDetails {
                legal_name: "ООО \"АйФина Оператор\"".to_owned(),
                inn: "7707083893".to_owned(),
                address: "123112, г. Москва, Пресненская наб., д. 12".to_owned(),
            },
            processor: None,
            signer_mode: Rkn179SignerEvidenceMode::PseudonymousOfficialRoleId,
        }
    }

    /// Switches the runtime store to a real PostgreSQL 19 `FORCE RLS` store (`aifina_runtime`).
    pub fn configure_pg_store(&self, pg: Arc<PgPiiVaultStore>) {
        if let Ok(mut g) = self.store.lock() {
            *g = ServerPiiVaultStore::Pg(pg);
        }
    }

    /// Replaces the external retention keyring adapter (e.g., `FileExternalRetentionKeyring`).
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

    /// Returns the RKN-179 evidence Ed25519 verifying key.
    #[must_use]
    pub fn verifying_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    /// Returns a cloned handle to the active backend store.
    pub fn current_store(&self) -> Result<ServerPiiVaultStore, PiiVaultError> {
        let g = self
            .store
            .lock()
            .map_err(|_| PiiVaultError::Storage("pii vault store lock poisoned".to_owned()))?;
        Ok(match &*g {
            ServerPiiVaultStore::Sqlite(s) => ServerPiiVaultStore::Sqlite(Arc::clone(s)),
            ServerPiiVaultStore::Pg(p) => ServerPiiVaultStore::Pg(Arc::clone(p)),
        })
    }

    /// Ensures `org_id` exists in standalone SQLite `core_organization` for FK satisfaction.
    pub fn ensure_sqlite_org_seeded(&self, org_id: &str) -> Result<(), PiiVaultError> {
        let ServerPiiVaultStore::Sqlite(sqlite) = self.current_store()? else {
            return Ok(());
        };
        sqlite_mutations::ensure_org_seeded(sqlite.as_ref(), org_id)
    }

    /// Persists a `party_party` row in standalone SQLite (strictly with surrogate name for persons).
    pub fn insert_sqlite_party(
        &self,
        org_id: &str,
        party_id: &str,
        kind: &str,
        name: &str,
        pii_subject_id: Option<&str>,
        created_at_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let ServerPiiVaultStore::Sqlite(sqlite) = self.current_store()? else {
            return Ok(());
        };
        sqlite_mutations::insert_party_row(
            sqlite.as_ref(),
            org_id,
            party_id,
            kind,
            name,
            pii_subject_id,
            created_at_ms,
        )
    }

    /// Builds a typed [`PiiVaultService`] over `store` and `custody`.
    #[must_use]
    pub fn service_for<S: PiiVaultStore>(
        &self,
        store: Arc<S>,
        custody: Arc<dyn FileCustodyPort>,
    ) -> PiiVaultService<S> {
        PiiVaultService::new(
            store,
            self.keyring(),
            Arc::clone(&self.renderer),
            custody,
            self.signing_key.clone(),
            self.operator.clone(),
            self.processor.clone(),
            self.signer_mode,
        )
    }

    /// Builds default signer descriptor for a human actor executing RKN-179 destruction.
    #[must_use]
    pub fn default_signer_for(&self, actor_id: &str) -> Vec<Rkn179Signer> {
        vec![Rkn179Signer {
            actor_id: actor_id.to_owned(),
            position: "Ответственный за организацию обработки ПДн".to_owned(),
            controlled_pdf_display_name: None,
            certificate_thumbprint: format!("CERT-UKEP-{actor_id}"),
        }]
    }

    /// Helper to derive an org BIK v1 key and create a person subject for `POST /api/v1/org/parties`.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_person_subject(
        &self,
        custody: Arc<dyn FileCustodyPort>,
        org_id: aifina_core::OrgId,
        subject_id: String,
        party_id: Option<String>,
        category: SubjectCategory,
        basis: RetentionBasis,
        effective_retain_until: Option<String>,
        active_fz402_hold: bool,
        litigation_hold: bool,
        core_pii_json: Vec<u8>,
        operational_pii_json: Vec<u8>,
        blind_index_fields: Vec<(BlindIndexFieldKind, String)>,
        now_ms: i64,
        today_utc: String,
    ) -> Result<aifina_org::pii_vault::SubjectRecord, PiiVaultError> {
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
            active_biks: vec![(1, *bik)],
            created_at_ms: now_ms,
            creation_date_utc: today_utc,
        };
        match self.current_store()? {
            ServerPiiVaultStore::Sqlite(s) => {
                self.service_for(s, custody).create_subject(input).await
            }
            ServerPiiVaultStore::Pg(p) => self.service_for(p, custody).create_subject(input).await,
        }
    }
}
