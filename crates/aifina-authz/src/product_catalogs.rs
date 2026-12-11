//! Default AiFina product implementations of the Layer 0 `aifina-authz` SPI catalogs.

use crate::ability_catalog::{ABILITY_CATALOG, AI_FORBIDDEN_KEYS, AbilitySpec};
use crate::persona_masks::build_persona_spec;
use crate::persona_registry::{PersonaId, PersonaSpec};
use crate::pii_checksums::{PiiTag, scan_structured_pii};
use crate::sod_rules::{SOD_RULES, SodRuleSpec};
pub use crate::spi::DefaultKAnonymityGuard;
use crate::spi::{
    AbilityCatalog, DetectedPiiSpan, PersonaCatalog, PiiPatternDetector, SodRuleCatalog,
};

/// Default AiFina accounting product [`AbilityCatalog`] backed by [`ABILITY_CATALOG`].
#[derive(Debug, Default, Clone, Copy)]
pub struct AifinaAbilityCatalog;

impl AbilityCatalog for AifinaAbilityCatalog {
    fn abilities(&self) -> &[AbilitySpec] {
        ABILITY_CATALOG
    }

    fn ai_forbidden_keys(&self) -> &[&'static str] {
        &AI_FORBIDDEN_KEYS
    }
}

/// Default AiFina product [`PersonaCatalog`] exposing all 8 business personas + 2 admin roles.
#[derive(Debug, Default, Clone, Copy)]
pub struct AifinaPersonaCatalog;

impl PersonaCatalog for AifinaPersonaCatalog {
    fn personas(&self) -> Vec<PersonaSpec> {
        PersonaId::ALL
            .iter()
            .copied()
            .map(build_persona_spec)
            .collect()
    }
}

/// Default AiFina product [`SodRuleCatalog`] backed by `SOD-01..SOD-10`.
#[derive(Debug, Default, Clone, Copy)]
pub struct AifinaSodRuleCatalog;

impl SodRuleCatalog for AifinaSodRuleCatalog {
    fn rules(&self) -> &[SodRuleSpec] {
        SOD_RULES
    }
}

/// Default AiFina structured [`PiiPatternDetector`] (12-digit FL INN, SNILS, passport, Luhn PAN, personal account).
#[derive(Debug, Default, Clone, Copy)]
pub struct AifinaPiiPatternDetector;

impl PiiPatternDetector for AifinaPiiPatternDetector {
    fn detect_spans(&self, text: &str) -> Vec<DetectedPiiSpan> {
        let mut raw = Vec::new();
        scan_structured_pii(text, 0, &mut raw);
        raw.into_iter()
            .map(|span| DetectedPiiSpan {
                start: span.start,
                end: span.end,
                tag_name: match span.tag {
                    PiiTag::Person => "PERSON",
                    PiiTag::InnFl => "INN_FL",
                    PiiTag::Snils => "SNILS",
                    PiiTag::Passport => "PASSPORT",
                    PiiTag::CardPan => "CARD_PAN",
                    PiiTag::AccountFl => "ACCOUNT_FL",
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spi::{KAnonymityGuard, KAnonymityVerdict};

    #[test]
    fn product_catalogs_implement_all_five_authz_spi_traits() {
        let abilities: &dyn AbilityCatalog = &AifinaAbilityCatalog;
        assert!(!abilities.abilities().is_empty());
        assert!(abilities.is_ai_forbidden("bank.payment.sign_send"));
        assert!(abilities.lookup("bank.payment.sign_send").is_some());

        let personas: &dyn PersonaCatalog = &AifinaPersonaCatalog;
        assert_eq!(personas.personas().len(), PersonaId::ALL.len());
        assert!(personas.lookup_persona("chief_accountant").is_some());

        let sod: &dyn SodRuleCatalog = &AifinaSodRuleCatalog;
        assert_eq!(sod.rules().len(), SOD_RULES.len());
        assert!(sod.lookup_rule("SOD-01").is_some());

        let detector: &dyn PiiPatternDetector = &AifinaPiiPatternDetector;
        let spans = detector.detect_spans("SNILS 112-233-445 95");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].tag_name, "SNILS");

        let k_guard: &dyn KAnonymityGuard = &DefaultKAnonymityGuard::default();
        assert_eq!(k_guard.min_group_size(), 3);
        assert_eq!(
            k_guard.evaluate_group(2, 100, 200),
            KAnonymityVerdict::InsufficientGroupSize {
                observed: 2,
                required: 3
            }
        );
        assert_eq!(
            k_guard.evaluate_group(4, 600, 1000),
            KAnonymityVerdict::DominanceExceeded
        );
        assert_eq!(
            k_guard.evaluate_group(3, 400, 1000),
            KAnonymityVerdict::Allowed
        );
    }
}
