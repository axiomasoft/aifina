//! Keep computed amounts separate from narrative text until presentation.

use std::collections::BTreeMap;

use crate::drilldown::uri_codec::{DrilldownScope, DrilldownToken};
use aifina_core::{ProblemDetails, WireMoney};

/// A computed value that can be referenced by narrative text.
pub struct NumberSlot {
    /// Monetary result, including its currency.
    pub amount: WireMoney,
    drilldown_uri: String,
}

impl NumberSlot {
    /// Bind an authorized report-cell trace to a computed scenario amount.
    pub fn from_trace(
        amount: WireMoney,
        uri: String,
        scope: &DrilldownScope,
        key: &[u8; 32],
    ) -> Result<Self, &'static str> {
        amount
            .minor_in(scope.currency)
            .map_err(|_| "incompatible trace currency")?;
        DrilldownToken::verify(&uri, scope, key)?;
        Ok(Self {
            amount,
            drilldown_uri: uri,
        })
    }

    /// The signed link for this value's source selection.
    pub fn drilldown_uri(&self) -> &str {
        &self.drilldown_uri
    }
}

/// Unverified input from a narrative template.
pub enum NarrativePart<'a> {
    /// Literal prose.
    Text(&'a str),
    /// Name of a required computed value.
    Slot(&'a str),
}

/// A validated fragment available to the renderer.
pub enum VerifiedPart<'a> {
    /// Literal prose.
    Text(&'a str),
    /// Resolved, currency-tagged scenario amount.
    Number(&'a NumberSlot),
}

fn invalid(reason: &str, detail: &str) -> ProblemDetails {
    let mut problem = ProblemDetails::from_code(&format!("aifina.ai.{reason}"), detail)
        .with_status(422)
        .with_hint("Use a reference to a computed number slot.");
    problem.problem_type = format!("urn:aifina:problem:ai:{}", reason.replace('_', "-"));
    problem
}

/// Enforces numeric provenance on each literal text fragment.
pub struct ZeroRawNumberValidator;

impl ZeroRawNumberValidator {
    /// Reject literal numeric characters, including non-ASCII digits.
    pub fn validate(text: &str) -> Result<(), ProblemDetails> {
        if text.chars().any(char::is_numeric) {
            return Err(invalid(
                "raw_number_forbidden",
                "literal narrative text contains a number",
            ));
        }
        // Template delimiters belong to the typed slot channel. Even a single
        // brace could complete a placeholder across adjacent text fragments.
        if text.contains(['{', '}']) {
            return Err(invalid(
                "unknown_number_slot",
                "unresolved template delimiter",
            ));
        }
        Ok(())
    }
}

/// Ordered fragments with all slot references resolved.
pub struct VerifiedNarrative<'a>(Vec<VerifiedPart<'a>>);

impl<'a> VerifiedNarrative<'a> {
    /// Expose the validated text and the amounts supplied by the scenario.
    pub fn parts(&self) -> &[VerifiedPart<'a>] {
        &self.0
    }

    /// Resolve references against the computed scenario before returning any prose.
    pub fn assemble(
        parts: &[NarrativePart<'a>],
        slots: &'a BTreeMap<String, NumberSlot>,
    ) -> Result<Self, ProblemDetails> {
        for part in parts {
            if let NarrativePart::Text(text) = part {
                ZeroRawNumberValidator::validate(text)?;
            }
        }
        parts
            .iter()
            .map(|part| match part {
                NarrativePart::Text(text) => Ok(VerifiedPart::Text(text)),
                NarrativePart::Slot(key) => slots
                    .get(*key)
                    .filter(|_| !key.trim().is_empty() && !key.contains(['{', '}']))
                    .map(VerifiedPart::Number)
                    .ok_or_else(|| invalid("unknown_number_slot", "unresolved number slot")),
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}
