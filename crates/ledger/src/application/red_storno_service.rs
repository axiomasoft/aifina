//! Group reversal preserves the original classification and all book emissions.
use super::posting_pipeline::PostingPipeline;
pub use super::red_storno_once::{
    FullStornoCommittedRecovery, FullStornoReceipt, FullStornoRecoveryStatus, FullStornoRepository,
    FullStornoRequest, StockCompensationCheck, StockPositionCheck, StornoAdmissionContext,
    StornoSourceExpectation, full_storno_request_hash, sum_entry_sides,
};
use crate::domain::journal::sealed::SealedGroup;
use crate::{
    domain::journal::{
        JournalEntry, invalid,
        storno::{Reversal, StornoMode, StornoScope, reverse_full_entry, validate_reversal},
    },
    ports::journal::JournalRepository,
};
use aifina_core::{BusinessDate, JournalEntryId, PrefixedUlid, ProblemDetails};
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
    /// Override income-tax period when reversing into a newer open quarter (e.g. UKD).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_period_nu: Option<String>,
    /// Override VAT declaration quarter when reversing into a newer open quarter (e.g. UKD).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_period: Option<String>,
    /// Override VAT register sheet (`main` / `additional_sheet`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_sheet_kind: Option<String>,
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
        Self::reverse_with_close_run(repo, cmd, None, now).await
    }

    /// Execute a guarded, idempotent full reversal of a posted group at most once.
    pub async fn reverse_full_once<R: FullStornoRepository>(
        repo: &mut R,
        req: FullStornoRequest,
        admission: &StornoAdmissionContext,
        now: i64,
    ) -> Result<FullStornoReceipt, ProblemDetails> {
        super::red_storno_once::execute_full_storno_once(repo, req, admission, now).await
    }

    /// Recover a committed full reversal by idempotency key and evaluate replacement admission.
    pub async fn recover_full_storno_by_key<R: FullStornoRepository>(
        repo: &mut R,
        org_id: &aifina_core::OrgId,
        idempotency_key: &str,
        admission: &StornoAdmissionContext,
    ) -> Result<FullStornoRecoveryStatus, ProblemDetails> {
        super::red_storno_once::recover_full_storno_by_key(repo, org_id, idempotency_key, admission)
            .await
    }

    /// Commit a full or partial reversal bound to an admitted month-close run.
    pub async fn reverse_with_close_run<R: JournalRepository>(
        repo: &mut R,
        cmd: ReverseCommand,
        close_run_id: Option<PrefixedUlid>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        if cmd.reason.trim().is_empty() {
            return Err(invalid("reversal reason is required"));
        }
        let original = repo.original_group(&cmd.entry_id).await?;
        let mut posting = original.posting.clone();
        posting.occurred_on = cmd.occurred_on;
        if let Some(nu) = cmd.tax_period_nu {
            posting.tax_period_nu = Some(nu);
        }
        if let Some(vp) = cmd.vat_period {
            posting.vat_period = Some(vp);
        }
        if let Some(vs) = cmd.vat_sheet_kind {
            posting.vat_sheet_kind = Some(vs);
        }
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
        let is_single_book = original.identities.iter().any(|id| {
            matches!(
                id.entry_kind,
                Some(
                    crate::domain::journal::sealed::JournalEntryKind::FxRevaluation
                        | crate::domain::journal::sealed::JournalEntryKind::MonthClose
                        | crate::domain::journal::sealed::JournalEntryKind::YearReformation
                )
            )
        });
        let mut links = Vec::new();
        for (entry, identity) in posting.entries.iter_mut().zip(original.identities) {
            if identity.reversal.is_some() {
                return Err(invalid("cannot reverse a reversal"));
            }
            let (new, line_numbers) = if let Some(part) = parts.next() {
                (part.entry, part.original_lines)
            } else {
                let count = u16::try_from(entry.lines.len()).map_err(invalid)?;
                let mut rev = reverse_full_entry(entry, mode)?;
                rev.occurred_on = None;
                (rev, (1..=count).collect())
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
        if is_single_book {
            PostingPipeline::commit_single_book_reversal(
                repo,
                posting,
                links,
                Some(cmd.reason),
                close_run_id,
                now,
            )
            .await
        } else {
            PostingPipeline::commit_with_close_run(
                repo,
                posting,
                links,
                Some(cmd.reason),
                close_run_id,
                now,
            )
            .await
        }
    }
}
