use super::{Repository, db, invalid};
use aifina_core::ProblemDetails;
use aifina_parties::domain::contracts::{Contract, Identifier};
use aifina_parties::ports::PartnerTermsRepository;
impl PartnerTermsRepository for Repository<'_> {
    async fn persist_contract(&mut self, c: &Contract) -> Result<(), ProblemDetails> {
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_contract.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    c.id.as_str(),
                    c.party_id.as_str(),
                    c.number.as_str(),
                    c.signed_on.to_string(),
                    c.currency.as_str(),
                    self.now,
                    c.contract_kind.as_str(),
                    c.fx_clause_mode.as_str(),
                    c.fx_spread_bps,
                    c.fx_fixed_rate_nano,
                    c.fx_corridor_min_nano,
                    c.fx_corridor_max_nano,
                    c.igk_code.as_deref(),
                    c.vat_agent_kvo.as_deref(),
                    c.ic_partner_org_id.as_ref().map(|id| id.as_str())
                ],
            )
            .map_err(db)?;
        Ok(())
    }
    async fn persist_identifier(&mut self, i: &Identifier) -> Result<(), ProblemDetails> {
        if self
            .conn
            .execute(
                include_str!("../../../sql/queries/metadata/create_party_identifier.sql"),
                rusqlite::params![
                    self.ctx.org_id.as_str(),
                    i.id.as_str(),
                    self.now,
                    i.party_id.as_str(),
                    i.scheme.as_str(),
                    i.value.as_str(),
                    i.valid_from,
                    i.valid_to
                ],
            )
            .map_err(db)?
            != 1
        {
            return Err(invalid("uninstalled identifier scheme"));
        }
        Ok(())
    }
}
