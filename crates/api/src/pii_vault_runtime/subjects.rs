use super::*;

impl PiiVaultRuntime {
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
            active_statutory_hold: active_fz402_hold,
            litigation_hold,
            core_pii_json,
            operational_pii_json,
            blind_index_fields,
            kek_version: 1,
            active_index_keys: vec![(1, bik)],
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
            active_statutory_hold: active_fz402_hold,
            litigation_hold,
            core_pii_json,
            operational_pii_json,
            blind_index_fields,
            kek_version: 1,
            active_index_keys: vec![(1, bik)],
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
            operational_unit_id: None,
            scope_attrs: Default::default(),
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
