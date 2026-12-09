//! Repository for scoped extension endpoints.
pub mod domain_calculator;
use crate::domain::metadata_kernel::{CustomRecord, Endpoint, ModuleLink};
use aifina_core::ProblemDetails;
/// Every operation uses the same trusted tenant and sandbox.
#[allow(async_fn_in_trait)]
pub trait StudioRepository {
    /// Lock/check an endpoint inside the current transaction.
    async fn exists(&mut self, endpoint: &Endpoint) -> Result<bool, ProblemDetails>;
    /// Store the extension data.
    async fn create_record(&mut self, record: &CustomRecord) -> Result<(), ProblemDetails>;
    /// Insert a unique named relation.
    async fn create_link(&mut self, link: &ModuleLink) -> Result<(), ProblemDetails>;
}

/// Synchronous publish-time checks supplied by the accounting and query domains.
pub trait PublishGateValidator {
    /// Check zero posting delta and leading organization index for this exact bundle.
    fn validate(
        &self,
        bundle: &crate::application::bundle_service::AxiomaIrBundle,
    ) -> Result<(), ProblemDetails>;
}
