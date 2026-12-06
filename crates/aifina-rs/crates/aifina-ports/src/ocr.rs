//! Port 8: Structured OCR extraction port (`OcrPort`) with prompt-injection flagging.

use std::collections::BTreeSet;

use aifina_core::{OrgId, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::{BoxFuture, CustodyBlobRef};

/// Security flag emitted by OCR when untrusted text attempts prompt injection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OcrSecurityFlag {
    /// Normal document content.
    None,
    /// Untrusted document contains suspected prompt-injection instructions.
    PromptInjectionAttempt,
}

/// Normalized bounding box in integer thousandths of page dimensions (`0..=1000`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrCellBox {
    /// Zero-based page index.
    pub page_index: u32,
    /// Left coordinate in thousandths of page width.
    pub x_milli: u16,
    /// Top coordinate in thousandths of page height.
    pub y_milli: u16,
    /// Width in thousandths of page width.
    pub width_milli: u16,
    /// Height in thousandths of page height.
    pub height_milli: u16,
}

/// Extracted cell with text, confidence in `rate_nano`, and coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrExtractedCell {
    /// Semantic field key or table coordinate label.
    pub field_key: String,
    /// Extracted UTF-8 text value.
    pub text_value: String,
    /// Confidence scaled by `10^9` (`0..=1_000_000_000`).
    pub confidence_nano: i64,
    /// Bounding box on the source page.
    pub box_coords: OcrCellBox,
}

/// Request to extract structured document fields from a custody blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrExtractionRequest {
    /// Tenant organization identifier.
    pub org_id: OrgId,
    /// Reference to immutable source file (`vault://sha256/...`).
    pub blob_ref: CustodyBlobRef,
    /// Source MIME type.
    pub mime_type: String,
    /// Optional expected document kind hint (`upd`, `act`, `waybill`).
    pub document_hint: Option<String>,
}

/// Structured OCR extraction output with cell coordinates and security flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrExtractionResult {
    /// Source blob reference.
    pub blob_ref: CustodyBlobRef,
    /// Extracted structured cells with coordinates.
    pub cells: Vec<OcrExtractedCell>,
    /// Security flags detected during extraction.
    pub security_flags: BTreeSet<OcrSecurityFlag>,
    /// SHA-256 hex digest of normalized extracted text.
    pub raw_text_hash_sha256: String,
}

impl OcrExtractionResult {
    /// Returns `true` when a prompt-injection attempt was flagged.
    #[must_use]
    pub fn has_prompt_injection_attempt(&self) -> bool {
        self.security_flags
            .contains(&OcrSecurityFlag::PromptInjectionAttempt)
    }
}

/// Port 8: Structured OCR extraction over immutable custody blobs (never posts directly).
pub trait OcrPort: Send + Sync {
    /// Extracts structured fields and cell coordinates from `request.blob_ref`.
    fn extract_structured_document<'a>(
        &'a self,
        request: &'a OcrExtractionRequest,
    ) -> BoxFuture<'a, Result<OcrExtractionResult, ProblemDetails>>;
}
