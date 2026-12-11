//! Business partner catalog workflows.
use crate::{
    domain::{LegalAttributes, Party, invalid},
    ports::PartyRepository,
};
use aifina_core::{
    PartyId, PrefixedUlid, ProblemDetails, TenantCtx, domain::temporal::ValidInterval,
};
use serde::Deserialize;
/// A version insertion with optional compare-and-swap predecessor.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartyVersion {
    /// Stable party identity.
    pub party_id: PartyId,
    /// New version identity.
    pub id: PrefixedUlid,
    /// Expected current identity for supersession.
    pub previous: Option<PrefixedUlid>,
    /// Valid time.
    pub valid: ValidInterval,
    /// Public legal facts.
    pub attributes: LegalAttributes,
}
/// Service over an enlisted repository.
pub struct PartyService<'a, R>(pub &'a mut R);
impl<R: PartyRepository> PartyService<'_, R> {
    /// Store the terms of a contract for an active business partner.
    pub async fn contract(
        &mut self,
        c: crate::domain::contracts::Contract,
    ) -> Result<(), ProblemDetails> {
        c.validate()?;
        self.0.active_kind(&c.party_id).await?;
        self.0.persist_contract(&c).await
    }
    /// Validate scheme visibility before recording an assignment.
    pub async fn identifier(
        &mut self,
        i: crate::domain::contracts::Identifier,
        schemes: &crate::domain::contracts::IdentifierSchemeConfig<'_>,
    ) -> Result<(), ProblemDetails> {
        i.validate(self.0.active_kind(&i.party_id).await? == "person", schemes)?;
        self.0.persist_identifier(&i).await
    }
    /// Validate public identity before persistence.
    pub async fn create(&mut self, p: Party) -> Result<(), ProblemDetails> {
        p.validate()?;
        self.0.create_party(&p).await
    }
    /// Person-specific legal details must remain in the vault.
    pub async fn supersede(
        &mut self,
        ctx: &TenantCtx,
        v: PartyVersion,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        v.attributes.validate()?;
        if !v.valid.is_valid() || self.0.active_kind(&v.party_id).await? == "person" {
            return Err(invalid(
                "invalid legal interval or private person attributes",
            ));
        }
        self.0
            .append_version(
                ctx,
                &v.party_id,
                &v.id,
                v.previous.as_ref(),
                v.valid,
                now,
                &v.attributes,
            )
            .await
    }
}
