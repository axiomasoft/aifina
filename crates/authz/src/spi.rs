//! SPI facade re-exporting domain-neutral traits from [`erp_sdk_authz::spi`] plus AiFina's
//! typed [`PersonaCatalog`].

use crate::persona_registry::PersonaSpec;

pub use erp_sdk_authz::spi::{
    AbilityCatalog, DefaultKAnonymityGuard, DetectedPiiSpan, KAnonymityGuard, KAnonymityVerdict,
    MIN_K_ANONYMITY, NoopPiiPatternDetector, PersonaDescriptorSpec, PiiPatternDetector,
    SodGovernanceMode, SodRuleCatalog, SodRuleSpec, SodScope, UiDensity,
};

/// SPI trait supplying AiFina business personas and built-in role masks (`|active_persona| == 1`).
pub trait PersonaCatalog: Send + Sync {
    /// Returns every built-in persona specification registered by AiFina.
    fn personas(&self) -> Vec<PersonaSpec>;

    /// Looks up a persona specification by its canonical `active_persona` key.
    fn lookup_persona(&self, persona_key: &str) -> Option<PersonaSpec> {
        self.personas()
            .into_iter()
            .find(|spec| spec.id.as_str() == persona_key)
    }
}
