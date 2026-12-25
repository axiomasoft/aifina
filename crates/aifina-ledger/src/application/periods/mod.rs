//! Orchestration for soft-closed overrides, statutory late postings, VAT adjustments and delta costing.
pub mod cost_adjustment;
mod helpers;
pub mod late_posting_by_decision;
pub mod policy_commands;
pub mod statutory_posting;
pub mod vat_adjustment;

use crate::{
    application::posting_pipeline::PostingPipeline,
    domain::journal::{invalid, sealed::SealedGroup},
    ports::{journal::JournalRepository, periods::SoftPost},
};
use aifina_core::ProblemDetails;

/// Validate the reason before allocating journal identities.
pub async fn post_soft_closed<R: JournalRepository>(
    repo: &mut R,
    cmd: SoftPost,
    now: i64,
) -> Result<SealedGroup, ProblemDetails> {
    if cmd.reason.trim().is_empty() {
        return Err(invalid("ReasonRequiredObligation requires an audit reason"));
    }
    let links = vec![None; cmd.posting.entries.len()];
    PostingPipeline::commit(repo, cmd.posting, links, Some(cmd.reason), now).await
}
