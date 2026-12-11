use super::{
    Arc, AtomicBool, BlindIndexRecord, Ordering, PgPool, PgStoreError, PiiVaultError,
    PlacementRouter, SubjectRecord, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    VaultCipherRecord, VaultKeyRecord, insert_bundle_in_pg, map_sqlx_pii_err,
};

/// Inserts `public.party_party` and the complete encrypted PII Vault subject bundle
/// (`pii_vault_subject`, `pii_vault_key`, `pii_vault_cipher`, `pii_vault_blind_index`) inside an
/// ALREADY-OPEN [`TenantTx`] so `POST /api/v1/org/parties` atomically co-commits party, vault
/// subject, sanitized `sys_outbox`, and `cmd_receipt` (`201 Created`) in ONE PostgreSQL TX2
/// (`Blocker 2` regression fix: failed creation NEVER caches `201 Created`!).
#[allow(clippy::too_many_arguments)]
pub async fn insert_person_party_and_subject_bundle_in_tx(
    tx: &mut TenantTx<'_>,
    party_id: &str,
    party_kind: &str,
    party_name: &str,
    subject: &SubjectRecord,
    keys: &[VaultKeyRecord],
    ciphers: &[VaultCipherRecord],
    blind_indexes: &[BlindIndexRecord],
    created_at_ms: i64,
) -> Result<(), PgStoreError> {
    sqlx::query(
        "INSERT INTO public.party_party
         (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path, pii_subject_id)
         VALUES ($1, $2, $3, $4, $5, lower($5 COLLATE \"C\"), '{}', TRUE, FALSE, '/', $6)",
    )
    .bind(party_id)
    .bind(&subject.org_id)
    .bind(created_at_ms)
    .bind(party_kind)
    .bind(party_name)
    .bind(&subject.id)
    .execute(tx.conn())
    .await
    .map_err(|e| PgStoreError::Backend(format!("party_party insert failed: {e}")))?;

    insert_bundle_in_pg(tx.conn(), subject, keys, ciphers, blind_indexes)
        .await
        .map_err(|e| PgStoreError::Backend(format!("pii_vault subject bundle insert failed: {e}")))
}

enum PgPoolSource {
    Static { pool: PgPool, placement_epoch: i64 },
    Routed(Arc<PlacementRouter>),
}

/// PostgreSQL 19.0 `FORCE RLS` adapter for [`PiiVaultStore`] running as the application role
/// (`aifina_runtime` / `axioma_app`) via [`TenantTx`].
///
/// Supports both a static [`PgPool`] (direct tests / single-pod tools) and dynamic
/// [`PlacementRouter`] resolution (production multi-pod PG server, `Blocker 1`).
pub struct PgPiiVaultStore {
    source: PgPoolSource,
    tenant_id: String,
    actor_id: String,
    active_persona: String,
    pub(super) inject_audit_failure: AtomicBool,
}

impl PgPiiVaultStore {
    /// Creates a [`PgPiiVaultStore`] bound to an application-role (`aifina_runtime`) [`PgPool`].
    #[must_use]
    pub fn new(
        pool: PgPool,
        tenant_id: impl Into<String>,
        actor_id: impl Into<String>,
        active_persona: impl Into<String>,
        placement_epoch: i64,
    ) -> Self {
        Self {
            source: PgPoolSource::Static {
                pool,
                placement_epoch,
            },
            tenant_id: tenant_id.into(),
            actor_id: actor_id.into(),
            active_persona: active_persona.into(),
            inject_audit_failure: AtomicBool::new(false),
        }
    }

    /// Creates a [`PgPiiVaultStore`] dynamically resolving each org's Data Plane `rw_pool` and
    /// `placement_epoch` through [`PlacementRouter`] (`Blocker 1` production PG persistence).
    #[must_use]
    pub fn from_router(
        router: Arc<PlacementRouter>,
        tenant_id: impl Into<String>,
        actor_id: impl Into<String>,
        active_persona: impl Into<String>,
    ) -> Self {
        Self {
            source: PgPoolSource::Routed(router),
            tenant_id: tenant_id.into(),
            actor_id: actor_id.into(),
            active_persona: active_persona.into(),
            inject_audit_failure: AtomicBool::new(false),
        }
    }

    /// Binds the schema probe and every WORM replay transaction to the admitted placement.
    pub async fn for_boot_placement(
        &self,
        org_id: &str,
        pod_id: &str,
        epoch: i64,
    ) -> Result<Self, PiiVaultError> {
        let pool = match &self.source {
            PgPoolSource::Static {
                pool,
                placement_epoch,
            } if *placement_epoch == epoch => pool.clone(),
            PgPoolSource::Routed(router) => {
                let route = router
                    .resolve(org_id)
                    .await
                    .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
                if route.pod_id != pod_id || route.placement_epoch != epoch {
                    return Err(PiiVaultError::Storage(
                        "PII vault placement changed during boot admission".into(),
                    ));
                }
                route.rw_pool
            }
            PgPoolSource::Static { .. } => {
                return Err(PiiVaultError::Storage(
                    "PII vault epoch differs from boot placement".into(),
                ));
            }
        };
        Ok(Self::new(
            pool,
            &self.tenant_id,
            &self.actor_id,
            &self.active_persona,
            epoch,
        ))
    }

    /// Toggles fault injection for durable `authz_read_audit` writes (proves fail-closed disclosure!).
    pub fn set_inject_audit_failure(&self, fail: bool) {
        self.inject_audit_failure.store(fail, Ordering::SeqCst);
    }

    pub(super) async fn resolve_pool_and_prologue(
        &self,
        org_id: &str,
        is_write: bool,
    ) -> Result<(PgPool, TenantTxPrologue), PiiVaultError> {
        let (pool, placement_epoch) = match &self.source {
            PgPoolSource::Static {
                pool,
                placement_epoch,
            } => (pool.clone(), *placement_epoch),
            PgPoolSource::Routed(router) => {
                let route = router
                    .resolve(org_id)
                    .await
                    .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
                (route.rw_pool, route.placement_epoch)
            }
        };
        let ctx = TenantPrologueCtx {
            tenant_id: self.tenant_id.clone(),
            org_id: org_id.to_owned(),
            actor_id: self.actor_id.clone(),
            active_persona: self.active_persona.clone(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch,
        };
        let prologue = if is_write {
            TenantTxPrologue::write(ctx)
        } else {
            TenantTxPrologue::read(ctx)
        };
        Ok((pool, prologue))
    }

    /// Returns `true` iff `public.pii_vault_subject` exists in the resolved PG database for `org_id`.
    pub async fn has_pii_vault_schema(&self, org_id: &str) -> Result<bool, PiiVaultError> {
        let (pool, prologue) = self.resolve_pool_and_prologue(org_id, false).await?;
        let mut tx = TenantTx::begin(&pool, prologue)
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let exists: bool =
            sqlx::query_scalar("SELECT to_regclass('public.pii_vault_subject') IS NOT NULL")
                .fetch_one(tx.conn())
                .await
                .map_err(map_sqlx_pii_err)?;
        tx.commit()
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        Ok(exists)
    }

    /// Persists a `party_party` row in PostgreSQL under `TenantTx` + `FORCE RLS`
    /// (strictly using surrogate name `Физлицо #<party_id>` for `kind = 'person'`).
    pub async fn insert_party_row(
        &self,
        org_id: &str,
        party_id: &str,
        kind: &str,
        name: &str,
        pii_subject_id: Option<&str>,
        created_at_ms: i64,
    ) -> Result<(), PiiVaultError> {
        let (pool, prologue) = self.resolve_pool_and_prologue(org_id, true).await?;
        let mut tx = TenantTx::begin(&pool, prologue)
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        sqlx::query(
            "INSERT INTO public.party_party
             (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path, pii_subject_id)
             VALUES ($1, $2, $3, $4, $5, lower($5 COLLATE \"C\"), '{}', TRUE, FALSE, '/', $6)
             ON CONFLICT (org_id, id) DO NOTHING",
        )
        .bind(party_id)
        .bind(org_id)
        .bind(created_at_ms)
        .bind(kind)
        .bind(name)
        .bind(pii_subject_id)
        .execute(tx.conn())
        .await
        .map_err(map_sqlx_pii_err)?;
        tx.commit()
            .await
            .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        Ok(())
    }
}
