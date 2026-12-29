//! Capability bounds and explicit data marking re-exported from [`erp_sdk_authz::bank_memo`].
use crate::PiiScrubber;

pub use erp_sdk_authz::bank_memo::{FrozenPlanBounds, TaintSource, UntrustedData};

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
