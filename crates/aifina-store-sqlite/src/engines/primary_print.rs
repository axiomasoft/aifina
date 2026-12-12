//! RU country-pack binding and temporary re-export for `aifina_docs::application::primary_print`.
use super::upd_503_ukd_502::{self as codec, SellerTitle, Title, invalid as bad};
use aifina_core::ProblemDetails;
pub use aifina_docs::application::primary_print::{PrimaryXmlProvider, query, render_saved_with};
use aifina_docs::model::PrimaryDocument;
use aifina_render::{
    EmbeddedXmlAttachment, RenderedPdfaArtifact, StampMode, primary_forms_pdfa::Form,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RuPrintData {
    seller_title: Option<SellerTitle>,
    original: Option<Original>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Original {
    file_id: String,
    title: Title,
    xml_base64: Option<String>,
    document_xml: Option<String>,
}

struct RuXmlProvider;

impl PrimaryXmlProvider for RuXmlProvider {
    fn build_attachment(
        &self,
        doc: &PrimaryDocument,
        form: Form,
        render_data: &Value,
    ) -> Result<Option<EmbeddedXmlAttachment>, ProblemDetails> {
        let data: RuPrintData = serde_json::from_value(render_data.clone()).map_err(bad)?;
        if !(form.hybrid() || matches!(form, Form::Transport) || data.original.is_some()) {
            return Ok(None);
        }
        let (host, _schemas) = codec::offline_validator()?;
        let xml = if let Some(original) = data.original {
            if !original.title.matches(doc)
                || matches!(original.title, Title::Invoice) != matches!(form, Form::Invoice)
            {
                return Err(bad("source title does not match document"));
            }
            match (original.xml_base64, original.document_xml) {
                (Some(bytes), None) => codec::original(
                    &original.file_id,
                    STANDARD.decode(bytes).map_err(bad)?,
                    original.title,
                    &host,
                )?,
                (None, Some(body)) => {
                    codec::exchange(doc, &original.file_id, original.title, &body, &host)?
                }
                _ => return Err(bad("supply one signed original or one outbound title body")),
            }
        } else {
            codec::upd(
                doc,
                data.seller_title
                    .as_ref()
                    .ok_or_else(|| bad("source title required"))?,
                &host,
            )?
        };
        Ok(form.hybrid().then_some(EmbeddedXmlAttachment {
            filename: xml.filename,
            bytes: xml.bytes,
        }))
    }
}

/// Compile the snapshot obtained from the tenant-scoped print view with RU XML attachments.
pub async fn render_saved(
    raw: &str,
    stamp: StampMode,
) -> Result<RenderedPdfaArtifact, ProblemDetails> {
    render_saved_with(raw, stamp, Some(&RuXmlProvider)).await
}

#[cfg(test)]
mod e2e_07_tests;
