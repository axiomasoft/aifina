//! Sandboxed Typst 0.15.1 PDF/A-2u & PDF/A-3u compiler, GOST QR ST00012 / PDF417 barcode
//! generators, signature policy guard, and O(1)-memory streaming ZIP64 OOXML `.xlsx` writer.
//!
//! Architectural invariant (`ADR-002`): zero accounting, tax, or ledger rules live in this crate.

#![forbid(unsafe_code)]

pub mod barcodes;
pub mod pdfa_compiler;
pub mod signature_guard;
pub mod typst_world;
pub mod xlsx_zip64_stream;

use thiserror::Error;

/// FFI-aligned status code mapping (`examples/rust/aifina_rs_ffi.h`).
pub const AIFINA_RS_OK: i32 = 0;
/// Invalid UTF-8 input (`AIFINA_RS_ERR_INVALID_UTF8`).
pub const AIFINA_RS_ERR_INVALID_UTF8: i32 = 2;
/// Invalid RFC 8785 JCS input (`AIFINA_RS_ERR_INVALID_JCS_INPUT`).
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// Typst compilation or sandbox access error (`AIFINA_RS_ERR_TYPST_COMPILE_FAILED`).
pub const AIFINA_RS_ERR_TYPST_COMPILE_FAILED: i32 = 20;
/// PDF/A-2u / PDF/A-3u conformance or signature policy error (`AIFINA_RS_ERR_PDFA_CONFORMANCE_FAILED`).
pub const AIFINA_RS_ERR_PDFA_CONFORMANCE_FAILED: i32 = 21;
/// Streaming ZIP64 `.xlsx` I/O error (`AIFINA_RS_ERR_XLSX_STREAM_IO_FAILED`).
pub const AIFINA_RS_ERR_XLSX_STREAM_IO_FAILED: i32 = 22;
/// Streaming `.xlsx` batch, IEEE-754 mantissa, or buffer limit error (`AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED`).
pub const AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED: i32 = 23;

/// Canonical error type for `aifina-render`.
#[derive(Debug, Error)]
pub enum RenderError {
    /// Input JSON/JCS failed parsing or canonicalization.
    #[error("invalid JCS input: {0}")]
    InvalidJcsInput(String),

    /// Input bytes are not valid UTF-8.
    #[error("invalid UTF-8 input: {0}")]
    InvalidUtf8(String),

    /// Sandbox violation inside `AifinaTypstWorld` (e.g. `@preview/*` or `..` path traversal).
    #[error("sandbox access denied: {0}")]
    SandboxAccessDenied(String),

    /// Typst template compilation or layout failed.
    #[error("typst compilation failed: {0}")]
    TypstCompileFailed(String),

    /// PDF/A-2u or PDF/A-3u conformance failure.
    #[error("PDF/A conformance failed: {0}")]
    PdfaConformanceFailed(String),

    /// Facsimile stamp forbidden on statutory/primary accounting document (ст. 169 НК РФ, ст. 9 402-ФЗ).
    #[error("facsimile stamp is forbidden on statutory document kind {doc_kind:?}")]
    FacsimileForbiddenOnStatutoryDoc {
        /// Document kind that rejected the facsimile stamp.
        doc_kind: signature_guard::DocKind,
    },

    /// Invalid electronic signature metadata (e.g. malformed MChD 003 GUID).
    #[error("invalid stamp metadata: {0}")]
    InvalidStampMetadata(String),

    /// Invalid barcode payload or negative kopeck amount.
    #[error("invalid barcode input: {0}")]
    InvalidBarcodeInput(String),

    /// Streaming XLSX writer I/O or state machine failure.
    #[error("XLSX stream I/O failed: {0}")]
    XlsxStreamIoFailed(String),

    /// Streaming XLSX writer limit exceeded (batch size, IEEE-754 `<v>` 10^15 - 1 mantissa, or RAM budget).
    #[error("XLSX limit exceeded: {0}")]
    XlsxLimitExceeded(String),
}

impl RenderError {
    /// Returns the deterministic C11 FFI status code matching `aifina_rs_ffi.h`.
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        match self {
            Self::InvalidUtf8(_) => AIFINA_RS_ERR_INVALID_UTF8,
            Self::InvalidJcsInput(_) | Self::InvalidBarcodeInput(_) => {
                AIFINA_RS_ERR_INVALID_JCS_INPUT
            }
            Self::SandboxAccessDenied(_) | Self::TypstCompileFailed(_) => {
                AIFINA_RS_ERR_TYPST_COMPILE_FAILED
            }
            Self::PdfaConformanceFailed(_)
            | Self::FacsimileForbiddenOnStatutoryDoc { .. }
            | Self::InvalidStampMetadata(_) => AIFINA_RS_ERR_PDFA_CONFORMANCE_FAILED,
            Self::XlsxStreamIoFailed(_) => AIFINA_RS_ERR_XLSX_STREAM_IO_FAILED,
            Self::XlsxLimitExceeded(_) => AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED,
        }
    }
}

pub use barcodes::{
    GostSt00012Payload, Pdf417Matrix, encode_pdf417_matrix, render_gost_st00012_qr_svg,
    render_pdf417_cmyk_svg, render_pdf417_typst_cmyk, render_sbp_qr_svg,
};
pub use pdfa_compiler::{
    EmbeddedXmlAttachment, PdfaProfile, RenderTypstPdfaRequest, RenderedPdfaArtifact,
    TypstTemplateBundle, compile_pdfa,
};
pub use signature_guard::{
    BlueEsigStamp, DocKind, RenderSignaturePolicyGuard, StampMode, render_blue_esig_stamp_svg,
};
pub use typst_world::{AifinaTypstWorld, FontBlob, default_cyrillic_fonts};
pub use xlsx_zip64_stream::{
    AifinaRsXlsxWriter, MAX_BATCH_BYTES, MAX_BATCH_ROWS, MAX_SAFE_EXCEL_MINOR,
    MAX_WRITER_BUFFER_BYTES, OverflowPolicy, StreamingOoxmlWriter, WorkbookSpec, XlsxFinishStats,
    XlsxRow, format_minor_kopecks,
};
