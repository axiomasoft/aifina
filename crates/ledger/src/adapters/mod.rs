//! Typed CQRS registration shared by HTTP, direct and native callers.
pub mod coa;
mod coa_queries;
pub mod holding;
pub mod queries;
use crate::{
    application::{DocumentConfig, DocumentLifecycleService},
    domain::{
        balance::invalid,
        documents::{Draft, PatchDocumentLinesDiffCommand, Post},
    },
    ports::DocumentRepository,
};
use aifina_core::ProblemDetails;

/// Resolve the command to its authorization capability.
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        "doc.primary.draft" | "doc.draft.create" | "doc.draft.patch_lines" => {
            Some("doc.primary.draft")
        }
        "doc.register.post" | "doc.primary.post" => Some("doc.primary.post"),
        "doc.primary.post_incoming" => Some("doc.primary.post_incoming"),
        "doc.primary.post_outgoing" => Some("doc.primary.post_outgoing"),
        "doc.register.reverse" => Some("ledger.entry.reverse"),
        _ => journal::ability(key)
            .or_else(|| settlement::ability(key))
            .or_else(|| periods::ability(key))
            .or_else(|| month_close::ability(key)),
    }
}
/// Decode and dispatch a registered command inside the existing unit of work.
pub async fn dispatch<R: DocumentRepository>(
    repo: &mut R,
    config: &DocumentConfig,
    key: &str,
    payload_json: &str,
    idempotency: &str,
) -> Result<bool, ProblemDetails> {
    fn parse<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, ProblemDetails> {
        serde_json::from_str(raw).map_err(|e| invalid(&e.to_string()))
    }
    match key {
        "doc.draft.create" | "doc.primary.draft" => {
            repo.create(&parse::<Draft>(payload_json)?).await?
        }
        "doc.draft.patch_lines" => {
            DocumentLifecycleService::new(repo, config)
                .patch(parse::<PatchDocumentLinesDiffCommand>(payload_json)?)
                .await?
        }
        "doc.register.post"
        | "doc.primary.post"
        | "doc.primary.post_incoming"
        | "doc.primary.post_outgoing" => {
            DocumentLifecycleService::new(repo, config)
                .post_document(parse::<Post>(payload_json)?, idempotency)
                .await?
        }
        "doc.register.reverse" => {
            let c: crate::domain::documents::Correction = parse(payload_json)?;
            repo.reversal_draft(&c).await?;
            DocumentLifecycleService::new(repo, config)
                .post_document(
                    Post {
                        journal: None,
                        doc_id: c.doc_id,
                        expected_draft_revision: 0,
                    },
                    idempotency,
                )
                .await?;
            repo.mark_reversed(&c.original).await?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}
pub mod fx;
pub mod journal;
pub mod journal_queries;
pub mod settlement;
pub mod settlement_queries;

pub mod month_close;
pub mod periods;
pub mod storage_errors;
