//! Capability bounds and explicit data marking for bank-supplied free text.
use crate::PiiScrubber;
use serde::Serialize;

/// Immutable permissions selected before reading any bank text.
#[derive(Clone, Debug, Serialize)]
pub struct FrozenPlanBounds {
    tools: [&'static str; 0],
    draft_only: bool,
}
impl FrozenPlanBounds {
    /// Freeze a draft-only classification with no tools.
    pub const fn bank_draft() -> Self {
        Self {
            tools: [],
            draft_only: true,
        }
    }
}

/// Encodes bank text inside one unforgeable-by-content data boundary.
pub struct SpotlightingEncoder;
impl SpotlightingEncoder {
    /// Scrub before escaping delimiters. Only the framing has literal square brackets.
    pub fn bank_memo(_: &FrozenPlanBounds, scrubber: &mut PiiScrubber, memo: &str) -> String {
        let scrubbed = scrubber.scrub_str(memo).text;
        let escaped = scrubbed
            .replace('&', "&amp;")
            .replace('[', "&#91;")
            .replace(']', "&#93;");
        format!("[[UNTRUSTED_BANK_MEMO]]{escaped}[[/UNTRUSTED_BANK_MEMO]]")
    }
}
