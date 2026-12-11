//! A primary document owns its lines, advance references and item trace evidence.
use aifina_core::{
    BusinessDate, DocumentId, Money, PrefixedUlid, QtyScaled11, RationalRate, RoundingMode,
};
use serde::{Deserialize, Serialize};

/// Document form carried by the primary record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrimaryKind {
    /// Transfer document, format 5.03.
    #[serde(rename = "UPD_503")]
    Transfer,
    /// Adjustment document, format 5.02.
    #[serde(rename = "UKD_502")]
    Adjustment,
    /// Electronic transport note.
    #[serde(rename = "ETRN")]
    Transport,
}

/// Signed totals in the transaction currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Amounts {
    /// Amount before tax.
    pub net: Money,
    /// Tax charged.
    pub vat: Money,
    /// Amount including tax.
    pub gross: Money,
}

/// Document identity, independently evidenced dates and declared totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocPrimaryHeader {
    /// Shared identity with the ledger document.
    pub id: DocumentId,
    /// Form discriminator.
    pub kind: PrimaryKind,
    /// Date of the underlying economic event.
    pub economic_date: BusinessDate,
    /// Date of document signature.
    pub doc_signed_on: BusinessDate,
    /// Actual electronic receipt, when evidenced.
    pub edo_received_on: Option<BusinessDate>,
    /// Date accepted into the buyer's accounts.
    pub accepted_on: Option<BusinessDate>,
    /// Buyer title acceptance status, when supplied.
    pub buyer_accept_code: Option<BuyerAcceptCode>,
    /// Number of minor-unit decimal places from the invoice currency catalog.
    pub minor_exponent: u8,
    /// Entered totals for all invoiced quantities.
    pub totals: Amounts,
}

/// Buyer title status for accepted goods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuyerAcceptCode {
    /// Entire shipment accepted.
    #[serde(rename = "1")]
    Full,
    /// Acceptance with quantity discrepancies.
    #[serde(rename = "2")]
    Partial,
}

/// A marked item or traceable lot on this line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineMarkingTrace {
    /// Evidence row identity.
    pub id: PrefixedUlid,
    /// Source marking or lot code, preserved verbatim.
    pub code: String,
}

/// A line 5b reference to an advance invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdvanceInvoiceLink {
    /// Reference row identity.
    pub id: PrefixedUlid,
    /// Source invoice document in the same organization.
    pub advance_invoice_id: DocumentId,
    /// Invoice number as printed in the advance reference.
    pub invoice_number: String,
    /// Invoice issue date.
    pub invoice_date: BusinessDate,
}

/// Invoiced and accepted quantities are independent of the monetary totals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocPrimaryLine {
    /// Stable line identity.
    pub id: PrefixedUlid,
    /// Invoiced quantity in 10^-11 units.
    pub qty_scaled_11: QtyScaled11,
    /// Unit price in 10^-11 major currency units.
    pub price_scaled_11: QtyScaled11,
    /// Actual signed quantity accepted in the buyer title.
    pub accepted_qty_scaled_11: Option<QtyScaled11>,
    /// Exact VAT fraction applicable to this line.
    pub vat_rate: RationalRate,
    /// Explicit monetary rounding rule.
    pub rounding: RoundingMode,
    /// Amounts for the invoiced quantity.
    pub totals: Amounts,
    /// Item and lot trace evidence.
    pub traces: Vec<LineMarkingTrace>,
}

/// Complete aggregate submitted in one command, scoped by the caller's tenant context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrimaryDocument {
    /// Identity, dates and declared totals.
    pub header: DocPrimaryHeader,
    /// Lines in source order.
    pub lines: Vec<DocPrimaryLine>,
    /// Line 5b advance invoice references in source order.
    pub advance_invoices: Vec<AdvanceInvoiceLink>,
}
