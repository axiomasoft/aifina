//! Domain-neutral SPI traits decoupling `aifina-authz` engine evaluation from product catalogs.
//!
//! Vertical products (Accounting, Hospitality/POS, CRM, WMS) supply their own implementations
//! of these traits at the composition root without modifying Layer 0 `aifina-authz`.

use crate::ability_catalog::AbilitySpec;
use crate::persona_registry::PersonaSpec;
use crate::sod_rules::SodRuleSpec;

/// SPI trait supplying the domain-specific `authz_ability` catalog and `ai_forbidden` lock keys.
pub trait AbilityCatalog: Send + Sync {
    /// Returns all registered ability specifications for this vertical.
    fn abilities(&self) -> &[AbilitySpec];

    /// Looks up a single ability by its canonical hierarchical key (`domain.resource.verb`).
    fn lookup(&self, key: &str) -> Option<&AbilitySpec> {
        self.abilities().iter().find(|spec| spec.key == key)
    }

    /// Returns the non-overridable `ai_forbidden = true` capability keys for this product.
    fn ai_forbidden_keys(&self) -> &[&'static str];

    /// Returns `true` when `key` is barred from AI / AI-delegated execution.
    fn is_ai_forbidden(&self, key: &str) -> bool {
        self.ai_forbidden_keys().contains(&key)
            || self.lookup(key).is_some_and(|spec| spec.ai_forbidden)
    }
}

/// SPI trait supplying product business personas and built-in role masks (`|active_persona| == 1`).
pub trait PersonaCatalog: Send + Sync {
    /// Returns every built-in persona specification registered by this product.
    fn personas(&self) -> Vec<PersonaSpec>;

    /// Looks up a persona specification by its canonical `active_persona` key.
    fn lookup_persona(&self, persona_key: &str) -> Option<PersonaSpec> {
        self.personas()
            .into_iter()
            .find(|spec| spec.id.as_str() == persona_key)
    }
}

/// SPI trait supplying Segregation-of-Duties (`SoD`) conflict rules for a product vertical.
pub trait SodRuleCatalog: Send + Sync {
    /// Returns all SoD rule specifications enforced by the engine.
    fn rules(&self) -> &[SodRuleSpec];

    /// Looks up a single SoD rule by its stable code (e.g. `"SOD-01"`).
    fn lookup_rule(&self, code: &str) -> Option<&SodRuleSpec> {
        self.rules().iter().find(|rule| rule.code == code)
    }
}

/// Single structured PII span discovered by a [`PiiPatternDetector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedPiiSpan {
    /// Inclusive UTF-8 byte start offset in the scanned text.
    pub start: usize,
    /// Exclusive UTF-8 byte end offset in the scanned text.
    pub end: usize,
    /// Stable PII category tag (e.g. `"INN_FL"`, `"SNILS"`, `"PASSPORT"`, `"CARD_PAN"`).
    pub tag_name: &'static str,
}

/// SPI trait for jurisdiction- and vertical-specific structured PII pattern detection.
pub trait PiiPatternDetector: Send + Sync {
    /// Scans `text` and returns non-overlapping structured PII spans sorted by byte offset.
    fn detect_spans(&self, text: &str) -> Vec<DetectedPiiSpan>;
}

/// Verdict returned by [`KAnonymityGuard::evaluate_group`] for aggregate reporting / MCP contexts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KAnonymityVerdict {
    /// Aggregate satisfies both `distinct_subjects >= k` and the dominance ceiling.
    Allowed,
    /// Aggregate has fewer than `k` distinct individuals and must be rolled up / suppressed.
    InsufficientGroupSize {
        /// Observed distinct subject count.
        observed: usize,
        /// Minimum required group size `k`.
        required: usize,
    },
    /// A single subject dominates the aggregate (`2 * max_single > total`) and would be inferable.
    DominanceExceeded,
}

impl KAnonymityVerdict {
    /// Returns `true` when the aggregate may be disclosed directly without anonymization rollup.
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// SPI trait enforcing `k`-anonymity and single-subject dominance checks on sensitive aggregates.
pub trait KAnonymityGuard: Send + Sync {
    /// Minimum distinct subject count `k` required before disclosing a subgroup aggregate.
    fn min_group_size(&self) -> usize;

    /// Evaluates whether a subgroup of `distinct_subjects` with largest contribution
    /// `max_single_minor` out of `total_minor` satisfies `k`-anonymity and anti-dominance.
    fn evaluate_group(
        &self,
        distinct_subjects: usize,
        max_single_minor: i128,
        total_minor: i128,
    ) -> KAnonymityVerdict;
}
