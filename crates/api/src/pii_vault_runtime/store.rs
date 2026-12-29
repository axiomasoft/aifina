use super::*;

impl PiiVaultRuntime {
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

    /// Locates the PostgreSQL vault whose destruction history must be checked before admission.
    pub(crate) async fn pg_store_with_vault_schema(
        &self,
        ctx: &TenantCtx,
        pod_id: &str,
        epoch: i64,
    ) -> Result<Option<PgPiiVaultStore>, PiiVaultError> {
        let ResolvedPiiVaultStore::Pg(store) = self.store_for_ctx(ctx)? else {
            return Err(PiiVaultError::Storage(
                "PostgreSQL authority placement has no PostgreSQL PII store".to_owned(),
            ));
        };
        let org_id = ctx.org_id.as_str();
        let store = store.for_boot_placement(org_id, pod_id, epoch).await?;
        let present = store.has_pii_vault_schema(org_id).await?;
        Ok(present.then_some(store))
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
    pub fn service_for_signer<S: PiiVaultStore<aifina_org::pii_vault::Ru152FzProfile>>(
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
        if !has_worm && !matches!(self.current_store()?, ServerPiiVaultStore::Sqlite(_)) {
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
    pub fn service_for_read_or_create<S: PiiVaultStore<aifina_org::pii_vault::Ru152FzProfile>>(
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
}
