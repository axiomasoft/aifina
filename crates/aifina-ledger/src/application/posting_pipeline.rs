//! Validate an entire economic event before allocating a sequence or inserting a row.
use crate::domain::journal::sealed::{
    EntryIdentity, JournalEntryKind, LineReversalRef, SealedGroup,
};
use crate::domain::journal::{JournalBuilder, PostingGroup, invalid, storno::Reversal};
use crate::ports::journal::JournalRepository;
use aifina_core::{JournalEntryId, PrefixedUlid, ProblemDetails};
use std::collections::BTreeMap;

/// Transaction-bound posting pipeline.
pub struct PostingPipeline;
impl PostingPipeline {
    /// Resolve regular account versions before checking I1, exact emissions and reconciliation.
    pub async fn commit_posting_group<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let reversals = vec![None; posting.entries.len()];
        Self::commit_extended(
            repo,
            posting,
            reversals,
            None,
            None,
            Vec::new(),
            false,
            None,
            now,
        )
        .await
    }

    /// Commit a sensitive payroll posting (`is_sensitive_entry = true` on all legs and pairs).
    pub async fn commit_sensitive_payroll<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reason: Option<String>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let rev = vec![None; posting.entries.len()];
        let mut g = Self::commit_inner(
            repo,
            posting,
            rev,
            reason,
            Some(JournalEntryKind::Regular),
            Vec::new(),
            true,
            None,
            true,
            now,
        )
        .await?;
        g.force_sensitive = true;
        Ok(g)
    }

    /// Commit a settlement clearing group (`entry_kind = 'settlement_clearing'`).
    pub async fn commit_settlement_clearing<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let reversals = vec![None; posting.entries.len()];
        Self::commit_extended(
            repo,
            posting,
            reversals,
            None,
            Some(JournalEntryKind::SettlementClearing),
            Vec::new(),
            false,
            None,
            now,
        )
        .await
    }

    /// Commit a 4-leg settlement reclassification group (`entry_kind = 'settlement_reclass'`)
    /// with per-line reversal references on its red storno legs.
    pub async fn commit_settlement_reclass<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        per_entry_line_reversals: Vec<Vec<Option<LineReversalRef>>>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let reversals = vec![None; posting.entries.len()];
        Self::commit_extended(
            repo,
            posting,
            reversals,
            None,
            Some(JournalEntryKind::SettlementReclass),
            per_entry_line_reversals,
            false,
            None,
            now,
        )
        .await
    }

    /// Commit a multi-mode FX revaluation group (`entry_kind = 'fx_revaluation'`).
    pub async fn commit_fx_revaluation<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reason: Option<String>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let reversals = vec![None; posting.entries.len()];
        Self::commit_extended(
            repo,
            posting,
            reversals,
            reason,
            Some(JournalEntryKind::FxRevaluation),
            Vec::new(),
            true,
            None,
            now,
        )
        .await
    }

    /// Commit a multi-mode FX revaluation group bound to an optional month-close run.
    pub async fn commit_fx_revaluation_for_close<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reason: Option<String>,
        close_run_id: Option<PrefixedUlid>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let reversals = vec![None; posting.entries.len()];
        Self::commit_extended(
            repo,
            posting,
            reversals,
            reason,
            Some(JournalEntryKind::FxRevaluation),
            Vec::new(),
            true,
            close_run_id,
            now,
        )
        .await
    }

    /// Commit a month-close posting group (`entry_kind = 'month_close'`).
    pub async fn commit_month_close<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        close_run_id: PrefixedUlid,
        reason: Option<String>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let reversals = vec![None; posting.entries.len()];
        Self::commit_extended(
            repo,
            posting,
            reversals,
            reason,
            Some(JournalEntryKind::MonthClose),
            Vec::new(),
            true,
            Some(close_run_id),
            now,
        )
        .await
    }

    /// Commit a year-end reformation group (`entry_kind = 'year_reformation'`).
    pub async fn commit_year_reformation<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        close_run_id: PrefixedUlid,
        reason: Option<String>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let reversals = vec![None; posting.entries.len()];
        Self::commit_extended(
            repo,
            posting,
            reversals,
            reason,
            Some(JournalEntryKind::YearReformation),
            Vec::new(),
            true,
            Some(close_run_id),
            now,
        )
        .await
    }

    /// Commit a late cost-adjustment group (`entry_kind = 'cost_adjustment'`).
    pub async fn commit_cost_adjustment<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reason: Option<String>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let reversals = vec![None; posting.entries.len()];
        Self::commit_extended(
            repo,
            posting,
            reversals,
            reason,
            Some(JournalEntryKind::CostAdjustment),
            Vec::new(),
            false,
            None,
            now,
        )
        .await
    }

    /// Commit an entry-level reversal group (full or partial red storno).
    pub async fn commit_reversal_group<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reversals: Vec<Option<Reversal>>,
        reason: Option<String>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        Self::commit_extended(
            repo,
            posting,
            reversals,
            reason,
            None,
            Vec::new(),
            false,
            None,
            now,
        )
        .await
    }

    pub(super) async fn commit<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reversals: Vec<Option<Reversal>>,
        reason: Option<String>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        Self::commit_with_close_run(repo, posting, reversals, reason, None, now).await
    }

    pub(super) async fn commit_with_close_run<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reversals: Vec<Option<Reversal>>,
        reason: Option<String>,
        close_run_id: Option<PrefixedUlid>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        Self::commit_extended(
            repo,
            posting,
            reversals,
            reason,
            None,
            Vec::new(),
            false,
            close_run_id,
            now,
        )
        .await
    }

    pub(super) async fn commit_single_book_reversal<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reversals: Vec<Option<Reversal>>,
        reason: Option<String>,
        close_run_id: Option<PrefixedUlid>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        Self::commit_extended(
            repo,
            posting,
            reversals,
            reason,
            None,
            Vec::new(),
            true,
            close_run_id,
            now,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal posting pipeline commit helper"
    )]
    async fn commit_extended<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reversals: Vec<Option<Reversal>>,
        reason: Option<String>,
        entry_kind: Option<JournalEntryKind>,
        per_entry_line_reversals: Vec<Vec<Option<LineReversalRef>>>,
        single_book_statutory: bool,
        close_run_id: Option<PrefixedUlid>,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        Self::commit_inner(
            repo,
            posting,
            reversals,
            reason,
            entry_kind,
            per_entry_line_reversals,
            single_book_statutory,
            close_run_id,
            false,
            now,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal posting pipeline commit helper"
    )]
    async fn commit_inner<R: JournalRepository>(
        repo: &mut R,
        posting: PostingGroup,
        reversals: Vec<Option<Reversal>>,
        reason: Option<String>,
        entry_kind: Option<JournalEntryKind>,
        per_entry_line_reversals: Vec<Vec<Option<LineReversalRef>>>,
        single_book_statutory: bool,
        close_run_id: Option<PrefixedUlid>,
        force_sensitive: bool,
        now: i64,
    ) -> Result<SealedGroup, ProblemDetails> {
        let mut accounts = BTreeMap::new();
        for entry in &posting.entries {
            for line in &entry.lines {
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    accounts.entry(line.leg.account_version_id.clone())
                {
                    let av = repo.account_version(slot.key()).await?;
                    slot.insert(av);
                }
            }
        }
        let red_flags: Vec<Vec<bool>> = per_entry_line_reversals
            .iter()
            .map(|refs| refs.iter().map(Option::is_some).collect())
            .collect();
        JournalBuilder::build_with_options(
            &posting,
            &accounts,
            now,
            reversals.first().and_then(Option::as_ref).map(|r| r.mode),
            &red_flags,
            single_book_statutory,
        )?;
        let identities = posting
            .entries
            .iter()
            .enumerate()
            .zip(reversals)
            .map(|((idx, entry), reversal)| {
                let line_ids = (0..entry.lines.len())
                    .map(|_| PrefixedUlid::generate("jln").map_err(invalid))
                    .collect::<Result<_, _>>()?;
                let analytic_slices = entry
                    .lines
                    .iter()
                    .map(super::rollup_projection_builder::analytic_slice)
                    .collect::<Result<_, _>>()?;
                let pair_ids = (0..entry.pairs.len())
                    .map(|_| PrefixedUlid::generate("jcp").map_err(invalid))
                    .collect::<Result<_, _>>()?;
                let line_reversals = per_entry_line_reversals
                    .get(idx)
                    .cloned()
                    .unwrap_or_default();
                Ok(EntryIdentity {
                    pair_ids,
                    analytic_slices,
                    id: JournalEntryId::generate(),
                    line_ids,
                    reversal,
                    entry_kind,
                    line_reversals,
                    close_run_id: close_run_id.clone(),
                })
            })
            .collect::<Result<_, ProblemDetails>>()?;
        let group = SealedGroup {
            reason,
            id: JournalEntryId::generate(),
            posting,
            identities,
            force_sensitive,
        };
        repo.seal_group(&group).await?;
        Ok(group)
    }
}
