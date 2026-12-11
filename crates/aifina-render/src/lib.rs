//! Sandboxed Typst 0.15.1 PDF/A-2u & PDF/A-3u compiler, GOST QR ST00012 / PDF417 barcode
//! generators, signature policy guard, and thin `rust_xlsxwriter =0.105.0` (`constant_memory`)
//! `.xlsx` export wrapper.
//!
//! Architectural invariant (`00-ARCHITECTURE-OVERRIDE.md §5`): zero accounting/tax rules and
//! zero hand-rolled ZIP64/OOXML writers live in this crate.

#![forbid(unsafe_code)]

pub mod art93_scan_normalizer;
pub mod barcodes;
pub mod pdfa_compiler;
pub mod port_adapter;
pub mod primary_forms_pdfa;
pub mod signature_guard;
pub mod skd_pivot_xlsx;
pub mod statutory_pdf417;
pub mod typst_worker_pool;
pub mod typst_world;
pub mod xlsx_writer;

use thiserror::Error;

/// FFI-aligned status code mapping.
pub const AIFINA_RS_OK: i32 = 0;
/// Invalid UTF-8 input.
pub const AIFINA_RS_ERR_INVALID_UTF8: i32 = 2;
/// Invalid RFC 8785 JCS input.
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// Typst compilation or sandbox access error.
pub const AIFINA_RS_ERR_TYPST_COMPILE_FAILED: i32 = 20;
/// PDF/A-2u / PDF/A-3u conformance or signature policy error.
pub const AIFINA_RS_ERR_PDFA_CONFORMANCE_FAILED: i32 = 21;
/// XLSX writer I/O error.
pub const AIFINA_RS_ERR_XLSX_STREAM_IO_FAILED: i32 = 22;
/// XLSX limit exceeded (`10^15 - 1` mantissa ceiling or `tmpfs` TMPDIR).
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

    /// Sandbox violation inside `AifinaTypstWorld`.
    #[error("sandbox access denied: {0}")]
    SandboxAccessDenied(String),

    /// Typst template compilation or layout failed.
    #[error("typst compilation failed: {0}")]
    TypstCompileFailed(String),

    /// Typst compilation exceeded the worker pool hard timeout (guards against infinite loops).
    #[error("typst compilation timed out after {timeout_ms} ms")]
    TypstTimeout {
        /// Enforced hard timeout in milliseconds.
        timeout_ms: u64,
    },

    /// Typst worker pool capacity or runaway-worker quarantine ceiling reached.
    #[error("typst worker pool exhausted: {0}")]
    TypstPoolExhausted(String),

    /// PDF/A-2u or PDF/A-3u conformance failure.
    #[error("PDF/A conformance failed: {0}")]
    PdfaConformanceFailed(String),

    /// Facsimile stamp forbidden on statutory/primary accounting document.
    #[error("facsimile stamp is forbidden on statutory document kind {doc_kind:?}")]
    FacsimileForbiddenOnStatutoryDoc {
        /// Document kind that rejected the facsimile stamp.
        doc_kind: signature_guard::DocKind,
    },

    /// Invalid electronic signature metadata.
    #[error("invalid stamp metadata: {0}")]
    InvalidStampMetadata(String),

    /// Invalid barcode payload or negative kopeck amount.
    #[error("invalid barcode input: {0}")]
    InvalidBarcodeInput(String),

    /// XLSX writer I/O or state machine failure.
    #[error("XLSX stream I/O failed: {0}")]
    XlsxStreamIoFailed(String),

    /// XLSX writer limit exceeded (IEEE-754 `10^15 - 1` mantissa or `tmpfs` TMPDIR).
    #[error("XLSX limit exceeded: {0}")]
    XlsxLimitExceeded(String),
}

impl RenderError {
    /// Returns the deterministic status code.
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        match self {
            Self::InvalidUtf8(_) => AIFINA_RS_ERR_INVALID_UTF8,
            Self::InvalidJcsInput(_) | Self::InvalidBarcodeInput(_) => {
                AIFINA_RS_ERR_INVALID_JCS_INPUT
            }
            Self::SandboxAccessDenied(_)
            | Self::TypstCompileFailed(_)
            | Self::TypstTimeout { .. }
            | Self::TypstPoolExhausted(_) => AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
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
    TypstTemplateBundle, compile_pdfa, compile_pdfa_strict,
};
pub use port_adapter::TypstDocumentRenderAdapter;
pub use signature_guard::{
    BlueEsigStamp, DocKind, RenderSignaturePolicyGuard, StampMode, render_blue_esig_stamp_svg,
};
pub use typst_worker_pool::{TypstWorkerPool, TypstWorkerPoolConfig, TypstWorkerPoolStats};
pub use typst_world::{
    AifinaTypstWorld, DataInjectionMode, FontBlob, REQUEST_DATA_VIRTUAL_PATH,
    default_cyrillic_fonts,
};
pub use xlsx_writer::{
    MAX_SAFE_EXCEL_MINOR, XlsxCell, assert_disk_backed_tmpdir, format_minor_kopecks,
    sanitize_formula_text, write_xlsx_constant_memory,
};

pub mod bfo_fsbu4_print_pdf417;
