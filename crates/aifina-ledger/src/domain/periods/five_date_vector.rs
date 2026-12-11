//! Calendar coordinates of an individual book emission.
use aifina_core::{BusinessDate, ProblemDetails};
use serde::Serialize;

use super::invalid;
use crate::domain::settlement::VatSheetKind;

/// Inclusive expiry on the calendar anniversary (clamped to the last day of the month).
pub fn anniversary(start: BusinessDate, years: i16) -> Result<BusinessDate, ProblemDetails> {
    let date = start.inner();
    if years <= 0 {
        return Err(invalid("window must be positive"));
    }
    let year = date
        .year()
        .checked_add(years)
        .ok_or_else(|| invalid("year overflow"))?;
    let month = BusinessDate::new(year, date.month(), 1).map_err(invalid)?;
    BusinessDate::new(
        year,
        date.month(),
        date.day().min(month.inner().days_in_month()),
    )
    .map_err(invalid)
}

/// Civil tax quarter independent of the host time zone.
pub fn quarter(date: BusinessDate) -> String {
    format!(
        "{:04}-Q{}",
        date.inner().year(),
        (date.inner().month() - 1) / 3 + 1
    )
}

/// Calendar facts and the independently resolved tax register coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FiveDateVector {
    /// Original economic event.
    pub economic_date: BusinessDate,
    /// Date on the signed primary document.
    pub doc_signed_on: BusinessDate,
    /// Actual electronic receipt, if evidenced.
    pub edo_received_on: Option<BusinessDate>,
    /// Effective date of this emission.
    pub occurred_on: BusinessDate,
    /// Profit tax declaration period.
    pub tax_period_nu: String,
    /// VAT declaration quarter.
    pub vat_period: String,
    /// Register sheet within that quarter.
    pub vat_sheet_kind: VatSheetKind,
}
impl FiveDateVector {
    /// Derived rather than independently settable.
    pub fn posting_period(&self) -> String {
        format!(
            "{:04}-{:02}",
            self.occurred_on.inner().year(),
            self.occurred_on.inner().month()
        )
    }
}
