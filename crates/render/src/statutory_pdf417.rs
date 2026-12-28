//! Archival offline copy of the exact return XML and its machine-readable form.
use crate::{
    RenderError,
    barcodes::render_pdf417_typst_cmyk,
    pdfa_compiler::*,
    signature_guard::{DocKind, StampMode},
};

/// Render the document reference as PDF417 and embed the original declaration byte-for-byte.
pub fn export_xml(doc_id: &str, digest: &str, xml: Vec<u8>) -> Result<Vec<u8>, RenderError> {
    let barcode = render_pdf417_typst_cmyk(&format!("{doc_id}|{digest}"))?;
    Ok(compile_pdfa(&RenderTypstPdfaRequest {
        doc_id: doc_id.into(),
        revision: 1,
        doc_kind: DocKind::Bfo,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa3uHybridXml,
        template_bundle: TypstTemplateBundle {
            main_typ: format!("= Налоговая декларация\n{barcode}"),
            virtual_files: Default::default(),
            custom_fonts: None,
        },
        inputs_jcs: b"{}".to_vec(),
        embedded_xml_win1251: Some(EmbeddedXmlAttachment {
            filename: "declaration.xml".into(),
            bytes: xml,
        }),
    })?
    .pdf_bytes)
}
