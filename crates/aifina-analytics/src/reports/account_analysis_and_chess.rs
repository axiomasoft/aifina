//! Debit-by-credit correspondence on the disjoint materialized and journal branches.
use super::{OVERFLOW, Snapshot};
use crate::{
    planner::pivot_2d_compiler::{CellKey, PivotFact, PivotPlan},
    rollup::lambda_tail_merger::LambdaTailPlan,
};
use aifina_core::{AccountId, BusinessDate, DateRange, Money, OrgId};
use aifina_ledger::domain::coa::BookScope;
use std::collections::BTreeMap;

/// One explicit allocation from rpt_rollup_corr_month or its sealed journal tail.
#[derive(Clone, Debug)]
pub struct Correspondence {
    /// Tenant owning both axes.
    pub org: OrgId,
    /// Reporting book.
    pub book: BookScope,
    /// Sequence of the underlying sealed entry.
    pub committed_seq: u64,
    /// Posting date of that entry.
    pub occurred_on: BusinessDate,
    /// Debit account identity.
    pub debit: AccountId,
    /// Credit account identity.
    pub credit: AccountId,
    /// Signed allocated amount, not the gross amount of either leg.
    pub amount: Money,
    /// Internal reclassification from the source posting.
    pub internal_reclass: bool,
}

/// Controls visibility of internal transfers between accounting classifications.
#[derive(Clone, Copy, Debug, Default)]
pub struct ChessOptions {
    /// Include internal reclassification allocations in both axes.
    pub include_internal_reclass: bool,
}

/// One allocation contributes once to its cell in the pinned view.
pub fn chess(
    snapshot: &Snapshot,
    period: DateRange,
    options: ChessOptions,
    pivot: &PivotPlan,
    rollup_watermark: u64,
    rollup: &[Correspondence],
    tail: &[Correspondence],
) -> Result<BTreeMap<CellKey, Money>, &'static str> {
    let merge = LambdaTailPlan::new(rollup_watermark, snapshot.pinned_watermark);
    fn at(r: &Correspondence) -> (u64, &Correspondence) {
        (r.committed_seq, r)
    }
    let mut facts = Vec::new();
    for row in merge.merge(rollup.iter().map(at), tail.iter().map(at)) {
        if snapshot.contains(&row.org, row.book, row.committed_seq)?
            && (period.start()..=period.end()).contains(&row.occurred_on)
            && (options.include_internal_reclass || !row.internal_reclass)
        {
            facts.push(PivotFact {
                org: row.org.clone(),
                row: row.debit.as_prefixed().clone(),
                column: row.credit.as_prefixed().clone(),
                amount: row.amount,
            });
        }
    }
    pivot
        .cells(&snapshot.org, [facts, Vec::new()], None)?
        .into_iter()
        .map(|(key, totals)| {
            let amount = Money::new(totals[0], key.currency).map_err(|_| OVERFLOW)?;
            Ok((key, amount))
        })
        .collect()
}

/// Return both debit and credit correspondences for one account.
pub fn account_analysis(
    account: &AccountId,
    cells: &BTreeMap<CellKey, Money>,
) -> BTreeMap<CellKey, Money> {
    cells
        .iter()
        .filter(|(k, _)| &k.row == account.as_prefixed() || &k.column == account.as_prefixed())
        .map(|(k, v)| (k.clone(), *v))
        .collect()
}
