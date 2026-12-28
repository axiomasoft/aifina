//! Port 6: Statutory PDF/A and tabular `.xlsx` rendering port (`DocumentRenderPort`),
//! delegating generic DTOs to [`erp_sdk_ports::render`].

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

pub use erp_sdk_ports::render::TabularExportSpec;

/// Statutory form or report template identifier (AiFina-specific).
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

/// High-level request to render a statutory PDF/A form or document.
pub type PdfRenderRequest = erp_sdk_ports::render::PdfRenderRequest<StatutoryFormTemplate>;

/// Backwards-compatible alias for [`PdfRenderRequest`].
pub type StatutoryPdfRenderRequest = PdfRenderRequest;

/// Rendered statutory PDF/A artifact.
pub type StatutoryPdfArtifact = erp_sdk_ports::render::PdfArtifact;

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
