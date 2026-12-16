use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_core::{PartyId, PrefixedUlid};
use aifina_org::{RefDirection, ports::CatalogRepository};
use aifina_parties::{domain::Party, ports::PartyRepository};
use aifina_studio::{
    domain::metadata_kernel::{CustomRecord, Endpoint, ModuleLink},
    ports::StudioRepository,
};
use rusqlite::OptionalExtension;
impl PartyRepository for Repository<'_> {
    async fn create_party(&mut self, p: &Party) -> Result<(), ProblemDetails> {
        let name = aifina_parties::adapters::catalog_name(p)?;
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_party.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    p.id.as_str(),
                    p.kind.as_str(),
                    &*name,
                    name.to_lowercase(),
                    p.kind == "folder",
                    format!("/{}/{}/", self.ctx.org_id, p.id),
                    p.pii_subject_id.as_ref().map(PrefixedUlid::as_str),
                    self.now,
                    p.parent_id.as_ref().map(PartyId::as_str),
                    p.dedup_fingerprint.as_deref()
                ],
            )
            .map_err(db)?
            != 1
        {
            return Err(invalid("unknown or inactive parent folder"));
        }
        Ok(())
    }
    async fn active_kind(&mut self, id: &PartyId) -> Result<String, ProblemDetails> {
        Ok(self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/active_party.sql"),
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
                |r| Ok((r.get::<_, String>(0)?,)),
            )
            .optional()
            .map_err(db)?
            .ok_or_else(|| invalid("unknown or archived party"))?
            .0)
    }
    async fn archive(&mut self, id: &PartyId) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/archive_party.sql"),
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
            )
            .map_err(db)?
            != 1
        {
            return Err(invalid("unknown or archived party"));
        }
        Ok(())
    }
}
impl StudioRepository for Repository<'_> {
    async fn exists(&mut self, e: &Endpoint) -> Result<bool, ProblemDetails> {
        let row = match e.entity.as_str() {
            "party_party" if !self.sandbox => self
                .conn
                .query_row(
                    include_str!("../../../sql/queries/metadata/link_party_party.sql"),
                    rusqlite::params![self.ctx.org_id.as_str(), e.id.as_str()],
                    |r| Ok((r.get::<_, String>(0)?,)),
                )
                .optional()
                .map_err(db)?,
            "doc_header" if !self.sandbox => self
                .conn
                .query_row(
                    include_str!("../../../sql/queries/metadata/link_doc_header.sql"),
                    rusqlite::params![self.ctx.org_id.as_str(), e.id.as_str()],
                    |r| Ok((r.get::<_, String>(0)?,)),
                )
                .optional()
                .map_err(db)?,
            "ref_direction" if !self.sandbox => self
                .conn
                .query_row(
                    include_str!("../../../sql/queries/metadata/link_ref_direction.sql"),
                    rusqlite::params![self.ctx.org_id.as_str(), e.id.as_str()],
                    |r| Ok((r.get::<_, String>(0)?,)),
                )
                .optional()
                .map_err(db)?,
            _ => self
                .conn
                .query_row(
                    include_str!("../../../sql/queries/metadata/link_custom.sql"),
                    rusqlite::params![
                        self.ctx.org_id.as_str(),
                        e.id.as_str(),
                        e.entity.as_str(),
                        self.sandbox
                    ],
                    |r| Ok((r.get::<_, String>(0)?,)),
                )
                .optional()
                .map_err(db)?,
        };
        Ok(row.is_some())
    }
    async fn create_record(&mut self, r: &CustomRecord) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_custom_record.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    r.id.as_str(),
                    r.entity_key.as_str(),
                    aifina_core::canonicalize_jcs_string(&r.data).map_err(invalid)?,
                    self.now,
                    self.sandbox
                ],
            )
            .map_err(db)?;
        Ok(())
    }
    async fn create_link(&mut self, l: &ModuleLink) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_module_link.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    l.id.as_str(),
                    l.source.entity.as_str(),
                    l.source.id.as_str(),
                    l.link_name.as_str(),
                    l.target.entity.as_str(),
                    l.target.id.as_str(),
                    self.now,
                    self.sandbox
                ],
            )
            .map_err(db)?;
        Ok(())
    }
}
impl CatalogRepository for Repository<'_> {
    async fn insert_article(
        &mut self,
        a: &aifina_org::domain::Article,
    ) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_article.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    a.id.as_str(),
                    &a.name,
                    a.name.to_lowercase(),
                    a.is_sensitive,
                    &a.article_kind,
                    &a.nu_deductible_mode,
                    self.now
                ],
            )
            .map_err(db)?;
        Ok(())
    }
    async fn direction(&mut self, id: &PrefixedUlid) -> Result<RefDirection, ProblemDetails> {
        let (name, name_sort_key, hierarchy_path, parent, kpp, oktmo, is_active, created_at_utc_ms) =
            self.conn
                .query_row(
                    include_str!("../../../sql/queries/metadata/parent_direction.sql"),
                    rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, Option<String>>(4)?,
                            r.get::<_, Option<String>>(5)?,
                            r.get::<_, bool>(6)?,
                            r.get::<_, i64>(7)?,
                        ))
                    },
                )
                .optional()
                .map_err(db)?
                .ok_or_else(|| invalid("unknown parent"))?;
        Ok(RefDirection {
            id: id.clone(),
            org_id: self.ctx.org_id.clone(),
            name,
            name_sort_key,
            hierarchy_path,
            parent_id: parent
                .as_deref()
                .map(PrefixedUlid::parse)
                .transpose()
                .map_err(invalid)?,
            tax_sub_code: kpp,
            territory_code: oktmo,
            is_active,
            created_at_utc_ms,
        })
    }
    async fn insert_direction(&mut self, d: &RefDirection) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_direction.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    d.id.as_str(),
                    d.name.as_str(),
                    d.name_sort_key.as_str(),
                    d.hierarchy_path.as_str(),
                    d.parent_id.as_ref().map(PrefixedUlid::as_str),
                    d.tax_sub_code.as_deref(),
                    d.territory_code.as_deref(),
                    self.now
                ],
            )
            .map_err(db)?;
        Ok(())
    }
    async fn archive_direction(&mut self, id: &PrefixedUlid) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/archive_direction.sql"),
                rusqlite::params![self.ctx.org_id.as_str(), id.as_str()],
            )
            .map_err(db)?
            != 1
        {
            return Err(invalid("unknown or inactive direction"));
        }
        Ok(())
    }
}

#[test]
fn person_surrogate_obeys_installed_catalog_trigger() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_core::*;
    use futures_util::FutureExt;
    use serde_json::json;

    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        active_role_id: "owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let mut repo = Repository {
        conn: &conn,
        ctx: &ctx,
        now: 1,
        sandbox: false,
    };
    let party = PartyId::generate();
    let subject = PrefixedUlid::generate("sub")?;
    let mut input = json!({"id":party,"kind":"person","name":format!("Person #{party}")});
    let mut create = |payload: &str| {
        aifina_parties::adapters::dispatch(
            &mut repo,
            &ctx,
            &super::PARTY_IDENTIFIER_SCHEMES,
            "party.create",
            payload,
            1,
        )
        .now_or_never()
        .ok_or("pending party write")
    };
    assert!(create(&canonicalize_jcs_string(&input)?)?.is_err());
    input["piiSubjectId"] = json!(subject);
    assert!(create(&canonicalize_jcs_string(&input)?)??);
    let persisted = conn.query_row(
        "SELECT name,name_sort_key,pii_subject_id FROM party_party WHERE org_id=?1 AND id=?2",
        [ctx.org_id.as_str(), party.as_str()],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?;
    let label = format!("Физлицо #{party}");
    assert_eq!(
        persisted,
        (label.clone(), label.to_lowercase(), subject.to_string())
    );
    Ok(())
}
