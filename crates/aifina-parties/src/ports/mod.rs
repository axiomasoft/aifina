//! Business partner storage within the active receipt transaction.
use aifina_core::ProblemDetails;
pub use axioma_parties::ports::{PartnerTermsRepository, PartyRepository};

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
