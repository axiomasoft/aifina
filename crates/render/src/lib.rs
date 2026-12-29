//! Thin AiFina facade over [`erp_sdk_render`], retaining only Russian statutory
//! templates (`bfo_fsbu4_print_pdf417`, `primary_forms_pdfa`, `statutory_pdf417`),
//! GOST R 56042-2014 / SBP QR helpers, and the RU template adapter.

#![forbid(unsafe_code)]

pub mod barcodes;
pub mod bfo_fsbu4_print_pdf417;
pub mod port_adapter;
pub mod primary_forms_pdfa;
pub mod statutory_pdf417;

pub use erp_sdk_render::{
    AXIOMA_RS_ERR_INVALID_JCS_INPUT as AIFINA_RS_ERR_INVALID_JCS_INPUT,
    AXIOMA_RS_ERR_INVALID_UTF8 as AIFINA_RS_ERR_INVALID_UTF8,
    AXIOMA_RS_ERR_PDFA_CONFORMANCE_FAILED as AIFINA_RS_ERR_PDFA_CONFORMANCE_FAILED,
    AXIOMA_RS_ERR_TYPST_COMPILE_FAILED as AIFINA_RS_ERR_TYPST_COMPILE_FAILED,
    AXIOMA_RS_ERR_XLSX_LIMIT_EXCEEDED as AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED,
    AXIOMA_RS_ERR_XLSX_STREAM_IO_FAILED as AIFINA_RS_ERR_XLSX_STREAM_IO_FAILED,
    AXIOMA_RS_OK as AIFINA_RS_OK, RenderError, pdfa_compiler, pivot_export as skd_pivot_xlsx,
    scan_normalizer as art93_scan_normalizer, signature_guard, typst_worker_pool, typst_world,
    xlsx_writer,
};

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
    AxiomaTypstWorld as AifinaTypstWorld, DataInjectionMode, FontBlob, REQUEST_DATA_VIRTUAL_PATH,
    default_cyrillic_fonts,
};
pub use xlsx_writer::{
    MAX_SAFE_EXCEL_MINOR, XlsxCell, assert_disk_backed_tmpdir, format_minor_kopecks,
    sanitize_formula_text, write_xlsx_constant_memory,
};
