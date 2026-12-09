//! Archival annual statement with comparative columns and XML digest in PDF417.
use crate::{
    DocKind, PdfaProfile, RenderError, RenderTypstPdfaRequest, StampMode, TypstTemplateBundle,
    barcodes::render_pdf417_typst_cmyk, compile_pdfa,
};

/// Render canonical statement data using the pack's immutable paper layout.
pub fn render(id: &str, digest: &str, inputs_jcs: Vec<u8>) -> Result<Vec<u8>, RenderError> {
    let barcode = render_pdf417_typst_cmyk(&format!("{id}|{digest}"))?;
    let template =
        include_str!("../../../../../packs/ru/atcp/templates/typst/bfo_0710099_159n.typ");
    Ok(compile_pdfa(&RenderTypstPdfaRequest {
        doc_id: id.into(),
        revision: 1,
        doc_kind: DocKind::Bfo,
        stamp_mode: StampMode::None,
        profile: PdfaProfile::Pdfa2uArchival,
        embedded_xml_win1251: None,
        inputs_jcs,
        template_bundle: TypstTemplateBundle {
            main_typ: format!("{template}\n{barcode}"),
            virtual_files: Default::default(),
            custom_fonts: None,
        },
    })?
    .pdf_bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn bfo_print_includes_archival_profile() -> Result<(), crate::RenderError> {
        let pdf = super::render(
            "statement",
            "abcdef",
            br#"{"lines":{"1600":["7","0","0"]},"name":"Test","year":"2026"}"#.to_vec(),
        )?;
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(String::from_utf8_lossy(&pdf).contains("pdfaid:part"));
        Ok(())
    }
}
