//! Tenant transaction operations on the organization catalog.
use crate::domain::RefDirection;
use aifina_core::{PrefixedUlid, ProblemDetails};
/// Scoped directory persistence.
#[allow(async_fn_in_trait)]
pub trait CatalogRepository: IdentityRepository {
    /// Insert a validated P&L or cash-flow article.
    async fn insert_article(
        &mut self,
        article: &crate::domain::Article,
    ) -> Result<(), ProblemDetails>;
    /// Resolve one visible parent.
    async fn direction(&mut self, id: &PrefixedUlid) -> Result<RefDirection, ProblemDetails>;
    /// Insert the direction with the materialized path.
    async fn insert_direction(&mut self, direction: &RefDirection) -> Result<(), ProblemDetails>;
    /// Mark a directory row inactive.
    async fn archive_direction(&mut self, id: &PrefixedUlid) -> Result<(), ProblemDetails>;
}

/// Tenant-scoped immutable identity links and merge redirects.
#[allow(async_fn_in_trait)]
pub trait IdentityRepository {
    /// Insert with a storage-enforced overlap constraint.
    async fn insert_link(&mut self, l: &crate::ExtIdentityLink) -> Result<(), ProblemDetails>;
    /// Resolve and save an alias in one write.
    async fn insert_alias(&mut self, a: &crate::ExtIdentityAlias) -> Result<(), ProblemDetails>;
}
