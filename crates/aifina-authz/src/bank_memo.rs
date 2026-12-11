//! Capability bounds and explicit data marking for externally supplied document content.
use crate::PiiScrubber;
use serde::Serialize;

/// Immutable permissions selected before reading any bank text.
#[derive(Clone, Debug, Serialize)]
pub struct FrozenPlanBounds {
    tools: [&'static str; 0],
    draft_only: bool,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    ocr: Option<OcrWriteBounds>,
}

/// Write capabilities selected by the OCR entry point.
#[derive(Clone, Debug, Serialize)]
struct OcrWriteBounds {
    write_scope: [&'static str; 1],
    allow_party_mutation: bool,
    allow_bank_account_mutation: bool,
}

/// Provenance carried independently of document text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaintSource {
    /// Content originating outside the trust boundary.
    UntrustedExternal,
}

/// OCR data and the frozen draft capabilities under which it was read.
#[derive(Clone, Debug)]
pub struct UntrustedData<T> {
    value: T,
    bounds: FrozenPlanBounds,
}

impl<T> UntrustedData<T> {
    /// Freeze OCR capabilities before inspecting the external source.
    pub const fn external(value: T) -> Self {
        Self {
            value,
            bounds: FrozenPlanBounds::ocr_draft(),
        }
    }

    /// Access the data without treating it as an instruction.
    pub const fn data(&self) -> &T {
        &self.value
    }

    /// Read the immutable capability envelope.
    pub const fn bounds(&self) -> &FrozenPlanBounds {
        &self.bounds
    }

    /// External provenance persists on derived data.
    pub const fn taint(&self) -> TaintSource {
        TaintSource::UntrustedExternal
    }

    /// Carry the source's frozen capabilities forward onto the extracted value.
    pub fn derived<U>(&self, value: U) -> UntrustedData<U> {
        UntrustedData {
            value,
            bounds: self.bounds.clone(),
        }
    }
}
impl FrozenPlanBounds {
    /// Freeze OCR before content access. Only creating a document draft is in scope.
    pub const fn ocr_draft() -> Self {
        Self {
            tools: [],
            draft_only: true,
            ocr: Some(OcrWriteBounds {
                write_scope: ["DocDraftEntryCreate"],
                allow_party_mutation: false,
                allow_bank_account_mutation: false,
            }),
        }
    }

    /// Freeze a draft-only classification with no tools.
    pub const fn bank_draft() -> Self {
        Self {
            tools: [],
            draft_only: true,
            ocr: None,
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
