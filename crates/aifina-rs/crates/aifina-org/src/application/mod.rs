//! Organization catalog use cases.
use crate::{
    domain::{NewDirection, RefDirection, compute_hierarchy_path},
    ports::CatalogRepository,
};
use aifina_core::{ProblemDetails, TenantCtx};
/// Directory service operating within the current unit of work.
pub struct CatalogService<'a, R>(pub &'a mut R);
impl<R: CatalogRepository> CatalogService<'_, R> {
    /// Validate and register an article.
    pub async fn article(&mut self, a: crate::domain::Article) -> Result<(), ProblemDetails> {
        a.validate()?;
        self.0.insert_article(&a).await
    }
    /// Compute the path from the persisted parent and validate directory attributes.
    pub async fn create(
        &mut self,
        ctx: &TenantCtx,
        d: NewDirection,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        let parent = match &d.parent_id {
            Some(id) => Some(self.0.direction(id).await?),
            None => None,
        };
        let invalid = |e: crate::tenancy_hierarchy::OrgDomainError| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        };
        if d.id.prefix() != "dir" || parent.as_ref().is_some_and(|p| !p.is_active) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "Invalid direction identity or inactive parent",
            ));
        }
        let path = compute_hierarchy_path(&ctx.org_id, parent.as_ref(), &d.id).map_err(invalid)?;
        let row = RefDirection {
            id: d.id,
            org_id: ctx.org_id.clone(),
            parent_id: d.parent_id,
            hierarchy_path: path,
            name_sort_key: d.name.to_lowercase(),
            name: d.name,
            tax_sub_code: d.kpp,
            territory_code: d.territory_code,
            is_active: true,
            created_at_utc_ms: now,
        };
        row.validate().map_err(invalid)?;
        self.0.insert_direction(&row).await
    }
}

pub mod identity;
