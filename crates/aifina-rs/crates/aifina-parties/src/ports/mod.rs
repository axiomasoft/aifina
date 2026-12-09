//! Business partner storage within the active receipt transaction.
use crate::domain::{LegalAttributes, Party};
use aifina_core::{PartyId, ProblemDetails};
use aifina_ports::ports::temporal::TemporalRepository;
/// Stable identity storage with versioned legal facts.
#[allow(async_fn_in_trait)]
pub trait PartyRepository:
    PartnerTermsRepository + TemporalRepository<PartyId, LegalAttributes>
{
    /// Persist a validated identity.
    async fn create_party(&mut self, party: &Party) -> Result<(), ProblemDetails>;
    /// Read active identity kind before appending legal details.
    async fn active_kind(&mut self, id: &PartyId) -> Result<String, ProblemDetails>;
    /// Archive without destroying versions.
    async fn archive(&mut self, id: &PartyId) -> Result<(), ProblemDetails>;
}

/// Storage for assigned identifiers and contracts after validating the parent party.
#[allow(async_fn_in_trait)]
pub trait PartnerTermsRepository {
    /// Insert the contract with its typed currency clause.
    async fn persist_contract(
        &mut self,
        c: &crate::domain::contracts::Contract,
    ) -> Result<(), ProblemDetails>;
    /// Insert a temporal assignment under an installed scheme.
    async fn persist_identifier(
        &mut self,
        i: &crate::domain::contracts::Identifier,
    ) -> Result<(), ProblemDetails>;
}

/// Pack-owned registries supply dated evidence for exactly one organization and party.
pub trait DueDiligenceRegistryPort: Send + Sync {
    /// Collect mandatory evidence as of the requested business date.
    fn fetch<'a>(
        &'a self,
        org: &'a aifina_core::OrgId,
        party: &'a aifina_core::PartyId,
        as_of: aifina_core::BusinessDate,
    ) -> aifina_ports::BoxFuture<'a, Result<crate::domain::radar::RegistryManifest, ProblemDetails>>;
}
