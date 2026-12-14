use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_core::{PartyId, PrefixedUlid};
use aifina_org::{RefDirection, ports::CatalogRepository};
use aifina_parties::{domain::Party, ports::PartyRepository};
use aifina_studio::{
    domain::metadata_kernel::{CustomRecord, Endpoint, ModuleLink},
    ports::StudioRepository,
};
impl PartyRepository for Repository<'_> {
    async fn create_party(&mut self, p: &Party) -> Result<(), ProblemDetails> {
        let name = aifina_parties::adapters::catalog_name(p)?;
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_party.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(p.id.as_str())
        .bind(p.kind.as_str())
        .bind(name.as_ref())
        .bind(if p.kind == "person" {
            // chk_party_person_privacy uses lower(name) with the C collation.
            name.to_ascii_lowercase()
        } else {
            name.to_lowercase()
        })
        .bind(p.kind == "folder")
        .bind(format!("/{}/{}/", self.ctx.org_id, p.id))
        .bind(p.pii_subject_id.as_ref().map(PrefixedUlid::as_str))
        .bind(self.now)
        .bind(p.parent_id.as_ref().map(PartyId::as_str))
        .bind(p.dedup_fingerprint.as_deref())
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
            != 1
        {
            return Err(invalid("unknown or inactive parent folder"));
        }
        Ok(())
    }
    async fn active_kind(&mut self, id: &PartyId) -> Result<String, ProblemDetails> {
        Ok(sqlx::query_as::<_, (String,)>(include_str!(
            "../../../sql/queries/metadata/active_party.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db)?
        .ok_or_else(|| invalid("unknown or archived party"))?
        .0)
    }
    async fn archive(&mut self, id: &PartyId) -> Result<(), ProblemDetails> {
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/archive_party.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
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
            "party_party" if !self.sandbox => sqlx::query_as::<_, (String,)>(include_str!(
                "../../../sql/queries/metadata/link_party_party.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(e.id.as_str())
            .fetch_optional(&mut *self.conn)
            .await
            .map_err(db)?,
            "doc_header" if !self.sandbox => sqlx::query_as::<_, (String,)>(include_str!(
                "../../../sql/queries/metadata/link_doc_header.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(e.id.as_str())
            .fetch_optional(&mut *self.conn)
            .await
            .map_err(db)?,
            "ref_direction" if !self.sandbox => sqlx::query_as::<_, (String,)>(include_str!(
                "../../../sql/queries/metadata/link_ref_direction.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(e.id.as_str())
            .fetch_optional(&mut *self.conn)
            .await
            .map_err(db)?,
            _ => sqlx::query_as::<_, (String,)>(include_str!(
                "../../../sql/queries/metadata/link_custom.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(e.id.as_str())
            .bind(e.entity.as_str())
            .bind(self.sandbox)
            .fetch_optional(&mut *self.conn)
            .await
            .map_err(db)?,
        };
        Ok(row.is_some())
    }
    async fn create_record(&mut self, r: &CustomRecord) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_custom_record.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(r.id.as_str())
        .bind(r.entity_key.as_str())
        .bind(aifina_core::canonicalize_jcs_string(&r.data).map_err(invalid)?)
        .bind(self.now)
        .bind(self.sandbox)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
    async fn create_link(&mut self, l: &ModuleLink) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_module_link.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(l.id.as_str())
        .bind(l.source.entity.as_str())
        .bind(l.source.id.as_str())
        .bind(l.link_name.as_str())
        .bind(l.target.entity.as_str())
        .bind(l.target.id.as_str())
        .bind(self.now)
        .bind(self.sandbox)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
}
impl CatalogRepository for Repository<'_> {
    async fn insert_article(
        &mut self,
        a: &aifina_org::domain::Article,
    ) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_article.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(a.id.as_str())
        .bind(&a.name)
        .bind(a.name.to_lowercase())
        .bind(a.is_sensitive)
        .bind(&a.article_kind)
        .bind(&a.nu_deductible_mode)
        .bind(self.now)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?;
        Ok(())
    }
    async fn direction(&mut self, id: &PrefixedUlid) -> Result<RefDirection, ProblemDetails> {
        let (name, name_sort_key, hierarchy_path, parent, kpp, oktmo, is_active, created_at_utc_ms) =
            sqlx::query_as::<
                _,
                (
                    String,
                    String,
                    String,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                    bool,
                    i64,
                ),
            >(include_str!(
                "../../../sql/queries/metadata/parent_direction.sql"
            ))
            .bind(self.ctx.org_id.as_str())
            .bind(id.as_str())
            .fetch_optional(&mut *self.conn)
            .await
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
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_direction.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(d.id.as_str())
        .bind(d.name.as_str())
        .bind(d.name_sort_key.as_str())
        .bind(d.hierarchy_path.as_str())
        .bind(d.parent_id.as_ref().map(PrefixedUlid::as_str))
        .bind(d.tax_sub_code.as_deref())
        .bind(d.territory_code.as_deref())
        .bind(self.now)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
    async fn archive_direction(&mut self, id: &PrefixedUlid) -> Result<(), ProblemDetails> {
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/archive_direction.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(id.as_str())
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
            != 1
        {
            return Err(invalid("unknown or inactive direction"));
        }
        Ok(())
    }
}
