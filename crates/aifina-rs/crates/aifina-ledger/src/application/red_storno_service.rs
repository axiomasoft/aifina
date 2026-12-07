//! Group reversal preserves the original classification and all book emissions.
use super::posting_pipeline::PostingPipeline;
use crate::domain::journal::sealed::SealedGroup;
use crate::{
    domain::journal::{
        JournalEntry, invalid,
        storno::{Reversal, StornoMode, StornoScope, reverse_full_entry, validate_reversal},
    },
    ports::journal::JournalRepository,
};
use aifina_core::{BusinessDate, JournalEntryId, ProblemDetails};
use serde::{Deserialize, Serialize};
/// Explicit partial reversal and original line correspondence.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartialEmission {
    /// Positive counter or negative red lines.
    pub entry: JournalEntry,
    /// One-based original line numbers.
    pub original_lines: Vec<u16>,
}
/// Full reversal when partial emissions are absent.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReverseCommand {
    /// Any entry in the original group.
    pub entry_id: JournalEntryId,
    /// New posting date.
    pub occurred_on: BusinessDate,
    /// Audit explanation.
    pub reason: String,
    /// Defaults to a red reversal.
    pub mode: Option<StornoMode>,
    /// One allocation per original book, in emission order.
    pub partial: Option<Vec<PartialEmission>>,
}
/// Reverse a sealed group within the caller's transaction.
pub struct RedStornoService;
impl RedStornoService {
    /// Commit a full red reversal, a partial red reversal or a counter-entry.
    pub async fn reverse<R: JournalRepository>(
        repo: &mut R,
        cmd: ReverseCommand,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        if cmd.reason.trim().is_empty() {
            return Err(invalid("reversal reason is required"));
        }
        let original = repo.original_group(&cmd.entry_id).await?;
        let mut posting = original.posting.clone();
        posting.occurred_on = cmd.occurred_on;
        let mode = cmd.mode.unwrap_or(StornoMode::RedNegative);
        let scope = if cmd.partial.is_some() {
            StornoScope::Partial
        } else {
            StornoScope::Full
        };
        if let Some(parts) = &cmd.partial
            && parts.len() != posting.entries.len()
        {
            return Err(invalid("missing partial book"));
        }
        let mut parts = cmd.partial.into_iter().flatten();
        let mut links = Vec::new();
        for (entry, identity) in posting.entries.iter_mut().zip(original.identities) {
            if identity.reversal.is_some() {
                return Err(invalid("cannot reverse a reversal"));
            }
            let (new, line_numbers) = if let Some(part) = parts.next() {
                (part.entry, part.original_lines)
            } else {
                let count = u16::try_from(entry.lines.len()).map_err(invalid)?;
                (reverse_full_entry(entry, mode)?, (1..=count).collect())
            };
            let link = Reversal {
                entry_id: identity.id,
                line_numbers,
                mode,
                scope,
            };
            validate_reversal(entry, &new, &link)?;
            *entry = new;
            links.push(Some(link));
        }
        PostingPipeline::commit(repo, posting, links, Some(cmd.reason), now).await
    }
}
