//! Port 6: Statutory PDF/A and tabular `.xlsx` rendering port (`DocumentRenderPort`).

use aifina_core::{OrgId, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

/// Statutory form or report template identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatutoryFormTemplate {
    /// УПД 5.03.
    Upd503,
    /// УКД 5.02.
    Ukd502,
    /// Invoice with GOST QR ST00012.
    InvoiceQrSt00012,
    /// КУДиР.
    Kudir,
    /// Statutory financial statements with PDF417.
    BfoPdf417,
    /// RKN Order No. 179 (28.10.2022) PII destruction act (`PDF/A-2u`).
    Rkn179DestructionAct,
    /// Generic tabular report.
    GenericTable,
    /// Signed counterparty evidence dossier.
    DueDiligenceDossier,
}

/// High-level request to render a PDF/A form or document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfRenderRequest {
    /// Tenant organization identifier.
    pub org_id: OrgId,
    /// Statutory or domain form template.
    pub template: StatutoryFormTemplate,
    /// RFC 8785 canonical JSON payload for the template.
    pub canonical_payload_jcs: String,
    /// Optional embedded XML for hybrid PDF/A-3u.
    pub embedded_xml_bytes: Option<Vec<u8>>,
    /// Whether to produce PDF/A-3u instead of PDF/A-2u.
    pub pdf_a3u_hybrid: bool,
}

/// Backwards-compatible alias for [`PdfRenderRequest`].
pub type StatutoryPdfRenderRequest = PdfRenderRequest;

/// Rendered statutory PDF/A artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatutoryPdfArtifact {
    /// Raw PDF/A bytes.
    pub pdf_bytes: Vec<u8>,
    /// SHA-256 hex digest of `pdf_bytes`.
    pub sha256_hex: String,
    /// PDF/A profile string (`"PDF/A-2u"` or `"PDF/A-3u"`).
    pub profile: String,
    /// Render duration in milliseconds.
    pub render_duration_ms: u64,
}

/// High-level request to export a tabular report as `.xlsx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabularExportSpec {
    /// Tenant organization identifier.
    pub org_id: OrgId,
    /// Worksheet title.
    pub sheet_title: String,
    /// Ordered column headers.
    pub column_headers: Vec<String>,
    /// Whether to emit live `SUBTOTAL(9, ...)` summary formulas.
    pub include_subtotal_formulas: bool,
}

/// Port 6: Statutory PDF/A (`Typst 0.15.1`) and `.xlsx` (`rust_xlsxwriter`) rendering port.
pub trait DocumentRenderPort: Send + Sync {
    /// Renders a form or document into PDF/A-2u or hybrid PDF/A-3u.
    fn render_statutory_pdf<'a>(
        &'a self,
        request: &'a PdfRenderRequest,
    ) -> BoxFuture<'a, Result<StatutoryPdfArtifact, ProblemDetails>>;

    /// Exports structured tabular rows into an `.xlsx` byte payload.
    fn export_tabular_xlsx<'a>(
        &'a self,
        spec: &'a TabularExportSpec,
        rows: &'a [Vec<String>],
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>>;
}
