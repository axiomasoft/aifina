//! Typed CQRS registration for journal commands.
use crate::{
    application::{
        posting_pipeline::PostingPipeline,
        red_storno_service::{
            FullStornoRecoveryStatus, FullStornoRepository, FullStornoRequest, RedStornoService,
            ReverseCommand, StockCompensationCheck, StornoAdmissionContext,
        },
    },
    domain::journal::invalid,
    ports::journal::JournalRepository,
};
use aifina_core::{JournalEntryId, OrgId, ProblemDetails, canonicalize_jcs_string};
use serde::{Deserialize, Serialize};

/// Command key for guarded single-shot full red storno.
pub const RED_STORNO_ONCE: &str = "ledger.red_storno_once";

/// Command payload for `ledger.red_storno_once` through production dispatchers.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FullStornoDispatchPayload {
    /// Core single-shot full storno request.
    pub request: FullStornoRequest,
    /// Optional warehouse compensation verification (F17c) supplied by stock register or fixture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_compensation: Option<StockCompensationCheck>,
    /// Optional live source version when supplied by optimistic document check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_source_version: Option<u64>,
}

/// Authorization required by journal commands.
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        "ledger.post_manual_memo" | super::periods::SOFT_POST => Some("ledger.entry.post"),
        "ledger.red_storno" | RED_STORNO_ONCE => Some("ledger.entry.reverse"),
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

/// Execute a guarded, single-shot full red storno in the caller's transaction.
pub async fn dispatch_full_storno_once<R: FullStornoRepository>(
    repo: &mut R,
    req: FullStornoRequest,
    admission: &StornoAdmissionContext,
    now: i64,
) -> Result<String, ProblemDetails> {
    let receipt = RedStornoService::reverse_full_once(repo, req, admission, now).await?;
    canonicalize_jcs_string(&receipt).map_err(invalid)
}

/// Recover a committed single-shot full red storno by idempotency key.
pub async fn recover_full_storno_by_key<R: FullStornoRepository>(
    repo: &mut R,
    org_id: &OrgId,
    idempotency_key: &str,
    admission: &StornoAdmissionContext,
) -> Result<FullStornoRecoveryStatus, ProblemDetails> {
    RedStornoService::recover_full_storno_by_key(repo, org_id, idempotency_key, admission).await
}
