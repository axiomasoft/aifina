use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_org::{ExtIdentityAlias, ExtIdentityLink, ports::IdentityRepository};
impl IdentityRepository for Repository<'_> {
    async fn insert_link(&mut self, l: &ExtIdentityLink) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/register_identity.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(l.id.as_str())
        .bind(l.external_system.as_sql_str())
        .bind(l.entity_kind.as_str())
        .bind(l.external_id.as_str())
        .bind(l.external_bigint_id)
        .bind(l.internal_ulid.as_str())
        .bind(l.valid_from)
        .bind(l.valid_to)
        .bind(self.now)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
    async fn insert_alias(&mut self, a: &ExtIdentityAlias) -> Result<(), ProblemDetails> {
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/register_alias.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(a.id.as_str())
        .bind(a.external_system.as_sql_str())
        .bind(a.entity_kind.as_str())
        .bind(a.alias_external_id.as_str())
        .bind(a.canonical_link_id.as_str())
        .bind(a.canonical_internal_ulid.as_str())
        .bind(self.now)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
            != 1
        {
            return Err(invalid("unknown or inactive canonical identity"));
        }
        Ok(())
    }
}
