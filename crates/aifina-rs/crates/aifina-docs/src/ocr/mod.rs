//! Pure OCR staging and supplier-document integrity rules.
pub mod arithmetic_integrity;
pub mod bec_antifraud;
pub(crate) mod hsv_stamp_filter;
pub mod pdf_hidden_span_sanitizer;
pub mod scan_edo_dedup;
pub mod supplier_item_matcher;
pub mod xpia_orchestrator;

#[cfg(test)]
mod staging_tests;
#[cfg(test)]
mod validation_tests;
