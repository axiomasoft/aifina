//! Pure OCR staging and supplier-document integrity rules.
pub use aifina_sdk_documents::ocr::{
    arithmetic_integrity, bec_antifraud, hsv_stamp_filter, pdf_hidden_span_sanitizer,
    scan_edo_dedup, supplier_item_matcher,
};
pub mod xpia_orchestrator;

#[cfg(test)]
mod staging_tests;
#[cfg(test)]
mod validation_tests;
