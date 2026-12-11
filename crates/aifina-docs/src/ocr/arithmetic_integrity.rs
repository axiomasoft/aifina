//! Enforce printed invoice arithmetic and the legacy-rate cutoff on OCR drafts.
use crate::{
    model::{PrimaryDocument, PrimaryKind},
    scaled_qty_price::validate_document,
};
use aifina_core::{BusinessDate, ProblemDetails, RoundingMode};

/// Provenance of an archival correction, established outside OCR.
#[derive(Debug, Clone, Copy)]
pub enum InvoiceOrigin {
    /// Ordinary invoice.
    Current,
    /// UKD correcting an original supply.
    ArchivalUkd(BusinessDate),
    /// ISF correcting an original supply.
    ArchivalIsf(BusinessDate),
}

/// Checks each quantity/price extension and exact vertical sums in document currency.
pub struct ArithmeticIntegrityChecker;
impl ArithmeticIntegrityChecker {
    /// Apply half-up line rounding and verify every printed amount.
    pub fn check(doc: &PrimaryDocument, origin: InvoiceOrigin) -> Result<(), ProblemDetails> {
        if doc.lines.is_empty() || doc.lines.iter().any(|l| l.rounding != RoundingMode::HalfUp) {
            return Err(crate::invalid(
                "OCR requires invoice lines with HALF_UP rounding",
            ));
        }
        validate_document(doc)?;
        let archival = match origin {
            InvoiceOrigin::Current => false,
            InvoiceOrigin::ArchivalUkd(date) => {
                doc.header.kind == PrimaryKind::Adjustment && date.inner().year() < 2026
            }
            InvoiceOrigin::ArchivalIsf(date) => date.inner().year() < 2026,
        };
        if !archival
            && doc.header.economic_date.inner().year() >= 2026
            && doc
                .lines
                .iter()
                .any(|line| i128::from(line.vat_rate.num()) * 5 == i128::from(line.vat_rate.den()))
        {
            return Err(crate::invalid("LEGACY_VAT_20_IN_2026"));
        }
        Ok(())
    }
}
