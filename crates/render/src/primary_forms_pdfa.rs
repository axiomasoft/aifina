//! Packaged forms compiled with embedded fonts and immutable source attachments.
use crate::{
    DocKind, EmbeddedXmlAttachment, GostSt00012Payload, PdfaProfile, RenderError,
    RenderSignaturePolicyGuard, RenderTypstPdfaRequest, RenderedPdfaArtifact, StampMode,
    TypstTemplateBundle, pdfa_compiler::compile_pdfa_with_relationship, render_blue_esig_stamp_svg,
    render_gost_st00012_qr_svg, render_sbp_qr_svg,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use typst::pdf::AttachedFileRelationship;
macro_rules! template {
    ($name:literal) => {
        include_str!(concat!(
            "../../../packs/ru/atcp/templates/typst/",
            $name,
            ".typ"
        ))
    };
}
macro_rules! forms {
    ($( $name:ident => ($kind:ident, $template:literal) ),+ $(,)?) => {
        /// Paper or electronic layout selected by the immutable print metadata.
        #[derive(Clone, Copy, Debug, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Form { $(#[doc = $template] $name),+ }
        impl Form {
            /// Statutory stamp classification and packaged layout.
            pub fn profile(self) -> (DocKind, &'static str) {
                match self { $(Self::$name => (DocKind::$kind, template!($template))),+ }
            }
        }
    };
}
forms! {
    Upd => (Upd, "upd_503_pp26"),
    Ukd => (Ukd, "ukd_502"),
    Invoice => (InvoiceToPay, "invoice_qr"),
    Torg12 => (Torg12, "torg12"),
    Act => (Act, "act"),
    Ko1 => (Pko, "ko1_ko2_ko4"),
    Ko2 => (Rko, "ko1_ko2_ko4"),
    Ko4 => (CashOrder, "ko1_ko2_ko4"),
    Ao1 => (Act, "ao1"),
    Transport => (Act, "etrn"),
}
impl Form {
    /// Electronic titles embed original XML.
    pub fn hybrid(self) -> bool {
        matches!(self, Self::Upd | Self::Ukd)
    }
}
/// Verified document data and approved, pre-registered payment QR details.
pub struct PrintInput<'a> {
    /// Stable document identity.
    pub id: &'a str,
    /// Canonical template fields.
    pub jcs: Vec<u8>,
    /// Original source preserved byte-for-byte.
    pub xml: Option<EmbeddedXmlAttachment>,
    /// Optional detached signature of that source.
    pub signature: Option<Vec<u8>>,
    /// Payment requisites.
    pub payment: Option<GostSt00012Payload>,
    /// Registered dynamic QR link.
    pub sbp: Option<String>,
}
/// Compile the selected pack template in the hermetic world.
pub fn render(
    form: Form,
    stamp: StampMode,
    input: PrintInput<'_>,
) -> Result<RenderedPdfaArtifact, RenderError> {
    let (kind, template) = form.profile();
    RenderSignaturePolicyGuard::validate(kind, &stamp)?;
    let mut main = template.to_owned();
    let mut files = BTreeMap::from([(
        "lines.typ".to_owned(),
        template!("lines").as_bytes().to_vec(),
    )]);
    if matches!(form, Form::Invoice) {
        let payment = input.payment.ok_or_else(|| {
            RenderError::InvalidBarcodeInput("invoice payment details missing".into())
        })?;
        files.insert(
            "payment.svg".into(),
            render_gost_st00012_qr_svg(&payment)?.1.into_bytes(),
        );
        if let Some(url) = input.sbp {
            files.insert("sbp.svg".into(), render_sbp_qr_svg(&url)?.into_bytes());
            main.push_str("\n#image(\"sbp.svg\",width:32mm)");
        }
    }
    if let Some(sig) = input.signature {
        if input.xml.is_none() || sig.is_empty() {
            return Err(RenderError::PdfaConformanceFailed(
                "detached signature requires source XML".into(),
            ));
        }
        files.insert("source.sig".into(), sig);
        main.push_str("\n#pdf.attach(\"source.sig\", relationship: \"source\", mime-type: \"application/pkcs7-signature\", description: \"Detached signature\")");
    }
    match &stamp {
        StampMode::BlueEsigStamp(s) => {
            files.insert(
                "stamp.svg".into(),
                render_blue_esig_stamp_svg(s).into_bytes(),
            );
            main.push_str("\n#image(\"stamp.svg\",width:70mm)");
        }
        StampMode::Facsimile {
            signer_name,
            signer_title,
        } => {
            files.insert(
                "signature.txt".into(),
                format!("{signer_title} {signer_name}").into_bytes(),
            );
            main.push_str("\n#text(read(\"signature.txt\"))");
        }
        StampMode::None => main.push_str("\nПодпись __________________"),
    }
    compile_pdfa_with_relationship(
        &RenderTypstPdfaRequest {
            doc_id: input.id.into(),
            revision: 1,
            doc_kind: kind,
            stamp_mode: stamp,
            profile: if form.hybrid() {
                PdfaProfile::Pdfa3uHybridXml
            } else {
                PdfaProfile::Pdfa2uArchival
            },
            template_bundle: TypstTemplateBundle {
                main_typ: main,
                virtual_files: files,
                custom_fonts: None,
            },
            inputs_jcs: input.jcs,
            embedded_xml_win1251: input.xml,
        },
        AttachedFileRelationship::Source,
    )
}
#[cfg(test)]
mod fidelity_tests;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn primary_doc_print_profiles() {
        assert!([Form::Upd, Form::Ukd].into_iter().all(Form::hybrid));
        assert!(!Form::Invoice.hybrid());
        assert!(Form::Invoice.profile().0.allows_facsimile());
        assert!(!Form::Ko1.profile().0.allows_facsimile());
    }
}
