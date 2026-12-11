//! Typed CQRS registration for journal commands.
use crate::{
    application::{
        posting_pipeline::PostingPipeline,
        red_storno_service::{RedStornoService, ReverseCommand},
    },
    domain::journal::invalid,
    ports::journal::JournalRepository,
};
use aifina_core::{JournalEntryId, ProblemDetails, canonicalize_jcs_string};
use serde::Serialize;
/// Authorization required by journal commands.
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        "ledger.post_manual_memo" | super::periods::SOFT_POST => Some("ledger.entry.post"),
        "ledger.red_storno" => Some("ledger.entry.reverse"),
        _ => None,
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JournalReceipt {
    entry_id: JournalEntryId,
    #[serde(skip_serializing_if = "Option::is_none")]
    storno_entry_id: Option<JournalEntryId>,
    posting_group_id: JournalEntryId,
}
/// Execute in an existing transaction and return the actual persisted identities.
pub async fn dispatch<R: JournalRepository>(
    repo: &mut R,
    key: &str,
    payload: &str,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    let (group, index) = match key {
        "ledger.post_manual_memo" => (
            PostingPipeline::commit_posting_group(
                repo,
                serde_json::from_str(payload).map_err(invalid)?,
                now,
            )
            .await?,
            0,
        ),
        super::periods::SOFT_POST => (
            crate::application::periods::post_soft_closed(
                repo,
                serde_json::from_str(payload).map_err(invalid)?,
                now,
            )
            .await?,
            0,
        ),
        "ledger.red_storno" => {
            let cmd: ReverseCommand = serde_json::from_str(payload).map_err(invalid)?;
            let target = cmd.entry_id.clone();
            let group = RedStornoService::reverse(repo, cmd, now).await?;
            let index = group
                .identities
                .iter()
                .position(|i| i.reversal.as_ref().is_some_and(|r| r.entry_id == target))
                .ok_or_else(|| invalid("missing reversal target"))?;
            (group, index)
        }
        _ => return Ok(None),
    };
    let id = group
        .identities
        .get(index)
        .ok_or_else(|| invalid("missing entry"))?
        .id
        .clone();
    canonicalize_jcs_string(&JournalReceipt {
        entry_id: id.clone(),
        storno_entry_id: (key == "ledger.red_storno").then_some(id),
        posting_group_id: group.id,
    })
    .map(Some)
    .map_err(invalid)
}
