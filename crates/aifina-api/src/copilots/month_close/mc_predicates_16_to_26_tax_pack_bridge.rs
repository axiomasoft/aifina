//! Load signed month-close controls for direct host consumers.
use aifina_analytics::month_close::mc_predicates_16_to_26_tax_pack_bridge as rules;
use aifina_core::ProblemDetails;
use aifina_parser_sandbox::atcp_archive::read_pack;
use ed25519_dalek::{Signature, VerifyingKey};
pub use rules::TaxControls;

/// Prepared controls verified against the publisher key.
pub struct MonthCloseRules(rules::MonthCloseRules);

impl std::ops::Deref for MonthCloseRules {
    type Target = rules::MonthCloseRules;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl MonthCloseRules {
    /// Authenticate the signed manifest and its rule inventory before compilation.
    pub fn from_signed_pack(
        bytes: &[u8],
        publisher: &VerifyingKey,
    ) -> Result<Self, ProblemDetails> {
        let invalid = |e: String| {
            ProblemDetails::from_code("aifina.copilot.invalid_month_close_rules", e)
                .with_status(422)
        };
        let archive = read_pack(bytes)?;
        let signature =
            Signature::from_slice(&archive.signature).map_err(|e| invalid(e.to_string()))?;
        publisher
            .verify_strict(&archive.manifest, &signature)
            .map_err(|e| invalid(e.to_string()))?;
        let data = archive
            .files
            .get(rules::RULE_FILE)
            .ok_or_else(|| invalid(rules::RULE_FILE.into()))?;
        rules::MonthCloseRules::from_verified_document(data).map(Self)
    }
}
