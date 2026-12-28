use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_parties::domain::contracts::{Contract, Identifier};
use aifina_parties::ports::PartnerTermsRepository;
impl PartnerTermsRepository for Repository<'_> {
    async fn persist_contract(&mut self, c: &Contract) -> Result<(), ProblemDetails> {
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_contract.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(c.id.as_str())
        .bind(c.party_id.as_str())
        .bind(c.number.as_str())
        .bind(c.signed_on.to_string())
        .bind(c.currency.as_str())
        .bind(self.now)
        .bind(c.contract_kind.as_str())
        .bind(c.fx_clause_mode.as_str())
        .bind(c.fx_spread_bps)
        .bind(c.fx_fixed_rate_nano)
        .bind(c.fx_corridor_min_nano)
        .bind(c.fx_corridor_max_nano)
        .bind(c.igk_code.as_deref())
        .bind(c.vat_agent_kvo.as_deref())
        .bind(c.ic_partner_org_id.as_ref().map(|id| id.as_str()))
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
    async fn persist_identifier(&mut self, i: &Identifier) -> Result<(), ProblemDetails> {
        if sqlx::query(include_str!(
            "../../../sql/queries/metadata/create_party_identifier.sql"
        ))
        .bind(self.ctx.org_id.as_str())
        .bind(i.id.as_str())
        .bind(self.now)
        .bind(i.party_id.as_str())
        .bind(i.scheme.as_str())
        .bind(i.value.as_str())
        .bind(i.valid_from)
        .bind(i.valid_to)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected()
            != 1
        {
            return Err(invalid("uninstalled identifier scheme"));
        }
        Ok(())
    }
}
