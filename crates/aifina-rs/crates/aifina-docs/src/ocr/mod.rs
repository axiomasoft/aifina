//! Pure OCR staging and supplier-document integrity rules.
pub mod arithmetic_integrity;
pub mod bec_antifraud;
pub mod pdf_hidden_span_sanitizer;
pub mod scan_edo_dedup;
pub mod supplier_item_matcher;
pub mod xpia_orchestrator;

#[cfg(test)]
mod staging_tests;
#[cfg(test)]
mod validation_tests;
