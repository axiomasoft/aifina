use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_org::{ExtIdentityAlias, ExtIdentityLink, ports::IdentityRepository};
impl IdentityRepository for Repository<'_> {
    async fn insert_link(&mut self, l: &ExtIdentityLink) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/register_identity.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    l.id.as_str(),
                    l.external_system.as_sql_str(),
                    l.entity_kind.as_str(),
                    l.external_id.as_str(),
                    l.external_bigint_id,
                    l.internal_ulid.as_str(),
                    l.valid_from,
                    l.valid_to,
                    self.now
                ],
            )
            .map_err(db)?;
        Ok(())
    }
    async fn insert_alias(&mut self, a: &ExtIdentityAlias) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/register_alias.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    a.id.as_str(),
                    a.external_system.as_sql_str(),
                    a.entity_kind.as_str(),
                    a.alias_external_id.as_str(),
                    a.canonical_link_id.as_str(),
                    a.canonical_internal_ulid.as_str(),
                    self.now
                ],
            )
            .map_err(db)?
            != 1
        {
            return Err(invalid("unknown or inactive canonical identity"));
        }
        Ok(())
    }
}
