//! Studio validation and link creation.
pub mod form_session;
use crate::{
    domain::metadata_kernel::{CustomRecord, ModuleLink},
    ports::StudioRepository,
};
use aifina_core::ProblemDetails;
/// Allowed custom entity prefixes.
pub struct StudioConfig<'a> {
    /// Namespaces authorized to hold extensions.
    pub allowed_entity_namespaces: &'a [&'a str],
}
impl StudioConfig<'_> {
    fn allows(&self, key: &str) -> bool {
        key.rsplit_once('.').is_some_and(|(ns, name)| {
            self.allowed_entity_namespaces.contains(&ns)
                && !name.is_empty()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        })
    }
}
/// Additive metadata application service.
pub struct StudioMetadataKernel<'a, R> {
    /// Transaction-bound repository.
    pub repo: &'a mut R,
    /// Host namespace configuration.
    pub config: StudioConfig<'a>,
}
impl<R: StudioRepository> StudioMetadataKernel<'_, R> {
    /// Validate extension namespace and object shape.
    pub async fn record(&mut self, r: CustomRecord) -> Result<(), ProblemDetails> {
        if !self.config.allows(&r.entity_key) || !r.data.is_object() {
            return Err(invalid());
        }
        self.repo.create_record(&r).await
    }
    /// Resolve both ends before inserting the relation.
    pub async fn link(&mut self, l: ModuleLink) -> Result<(), ProblemDetails> {
        if l.link_name.trim().is_empty() {
            return Err(invalid());
        }
        for e in [&l.source, &l.target] {
            if !(matches!(
                e.entity.as_str(),
                "party_party" | "doc_header" | "ref_direction"
            ) || self.config.allows(&e.entity))
                || !self.repo.exists(e).await?
            {
                return Err(invalid());
            }
        }
        self.repo.create_link(&l).await
    }
}
fn invalid() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.studio.invalid_extension",
        "Unknown namespace, invalid data or inaccessible endpoint",
    )
}
pub mod bundle_service;
pub mod custom_report_compiler;
pub mod overlay_sandbox;
pub mod publish_gatekeeper;
