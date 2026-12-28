//! Business partner storage within the active receipt transaction.
pub use axioma_parties::ports::{PartnerTermsRepository, PartyRepository};
use kernel::ProblemDetails;

/// Pack-owned registries supply dated evidence for exactly one organization and party.
pub trait DueDiligenceRegistryPort: Send + Sync {
    /// Collect mandatory evidence as of the requested business date.
    fn fetch<'a>(
        &'a self,
        org: &'a kernel::OrgId,
        party: &'a kernel::PartyId,
        as_of: kernel::BusinessDate,
    ) -> ports::BoxFuture<'a, Result<crate::domain::radar::RegistryManifest, ProblemDetails>>;
}
