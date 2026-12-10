//! Wire projections for the Sibling deal invoice slot.
use aifina_core::{CommandReceiptId, DocumentId, OrgId, WireMoney};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// One visible page of invoices for a deal.
pub struct DealInvoices {
    /// External deal identifier.
    pub deal_uuid: Uuid,
    /// Bound local organization.
    pub org_id: OrgId,
    /// Active local persona.
    pub role: String,
    /// Invoices in the requested page.
    pub invoices: Vec<InvoiceRow>,
    /// Opaque continuation for the same query.
    #[serde(skip)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// Invoice register row visible to the active persona.
pub struct InvoiceRow {
    /// Local document identifier.
    pub invoice_id: DocumentId,
    /// Assigned document number.
    pub number: String,
    /// Document type.
    pub kind: String,
    /// Current document status.
    pub status: String,
    /// Total including VAT.
    pub total_gross: WireMoney,
    /// VAT component.
    pub vat: WireMoney,
    /// Amount paid to date.
    pub paid: WireMoney,
    /// Existing Vaulter artifact, when available.
    pub vaulter_ref: Option<String>,
    /// Bank-validated QR from the saved print projection.
    pub sbp_qr_payload: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
/// Result of the invoice creation command.
pub struct CreatedInvoice {
    /// Local document identifier.
    pub invoice_id: DocumentId,
    /// Durably committed command receipt.
    pub cmd_receipt_id: CommandReceiptId,
}

/// Register a primary draft and its deal identity in one command.
pub const CREATE: &str = "sibling.deal.create_invoice";
/// Scoped invoice register.
pub const LIST: &str = "sibling.deal.list_invoices";
/// Check deal membership before admitting a draft or replaying its receipt.
pub const BIND: &str = "sibling.deal.bind";
/// Resolve resources without disclosing foreign identities.
pub fn hidden() -> aifina_core::ProblemDetails {
    aifina_core::ProblemDetails::from_code(
        "aifina.resource.not_found",
        "deal or document unavailable",
    )
    .with_status(404)
}
/// Invalid confirmed form fields.
pub fn invalid(detail: impl ToString) -> aifina_core::ProblemDetails {
    aifina_core::ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}
