use super::{LocalCoreEngine, problem_from_core};
use crate::api::{BinaryDocumentMeta, ProblemDetailsDto};
use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_ports::{CustodyBlobRef, FileCustodyPort};
use sha2::{Digest, Sha256};

impl LocalCoreEngine {
    pub(crate) async fn put_attachment_bytes(
        &self,
        bytes: &[u8],
        content_type: &str,
        idempotency_key: &str,
    ) -> Result<String, ProblemDetailsDto> {
        {
            let anchor = self.authority.read().unwrap_or_else(|e| e.into_inner());
            anchor.assert_write_allowed().map_err(problem_from_core)?;
        }

        let receipt = self
            .cas
            .put_immutable_blob(&self.org_id, bytes, content_type, idempotency_key)
            .await
            .map_err(problem_from_core)?;
        Ok(receipt.blob_ref.0)
    }

    pub(crate) async fn load_attachment_bytes(
        &self,
        vault_uri: &str,
        _max_width_px: Option<u32>,
    ) -> Result<Vec<u8>, ProblemDetailsDto> {
        let blob_ref = CustodyBlobRef(vault_uri.to_owned());
        self.cas
            .get_blob_stream(&self.org_id, &blob_ref, None, None)
            .await
            .map_err(problem_from_core)
    }

    pub(crate) async fn render_pdf_a(
        &self,
        template_id: &str,
        document_id: &str,
        standard: &str,
    ) -> Result<(BinaryDocumentMeta, Vec<u8>), ProblemDetailsDto> {
        if template_id == aifina_docs::commands::GET {
            let filters =
                canonicalize_jcs_string(&serde_json::json!({"id":document_id})).map_err(|e| {
                    problem_from_core(ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        e.to_string(),
                    ))
                })?;
            let raw = self
                .read_metadata(aifina_docs::storage::PRINT.into(), &filters)
                .await?;
            let artifact = aifina_store_sqlite::engines::primary_print::render_saved(
                &raw,
                aifina_render::StampMode::None,
            )
            .await
            .map_err(problem_from_core)?;
            let meta = BinaryDocumentMeta {
                mime_type: "application/pdf".into(),
                pdf_standard: artifact.profile.label().into(),
                sha256_hex: hex::encode(Sha256::digest(&artifact.pdf_bytes)),
                page_count: u32::try_from(artifact.page_count).map_err(|_| {
                    problem_from_core(ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        "too many pages",
                    ))
                })?,
            };
            return Ok((meta, artifact.pdf_bytes));
        }
        let payload = format!(
            "%PDF-1.7\n%AiFina template={template_id} doc={document_id} std={standard}\n%%EOF\n"
        )
        .into_bytes();
        let sha256_hex = hex::encode(Sha256::digest(&payload));
        let meta = BinaryDocumentMeta {
            mime_type: "application/pdf".to_owned(),
            pdf_standard: if standard == "a-3u" {
                "PDF/A-3u".to_owned()
            } else {
                "PDF/A-2u+UA-1".to_owned()
            },
            sha256_hex,
            page_count: 1,
        };
        Ok((meta, payload))
    }
}
