//! Debit-by-credit correspondence on the disjoint materialized and journal branches.
use super::{OVERFLOW, Snapshot};
use crate::{
    planner::pivot_2d_compiler::{CellKey, PivotPlan, PivotTotals},
    rollup::lambda_tail_merger::LambdaTailPlan,
};
use aifina_core::{AccountId, BusinessDate, DateRange, Money, OrgId};
use aifina_ledger::domain::coa::BookScope;
use std::collections::{BTreeMap, BTreeSet};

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

impl Correspondence {
    fn accumulate(&self, cells: &mut PivotTotals, limit: u64) -> Result<(), &'static str> {
        let key = CellKey {
            row: self.debit.as_prefixed().clone(),
            column: self.credit.as_prefixed().clone(),
            currency: self.amount.currency,
        };
        cells.add(key, 0, self.amount.minor, limit)
    }

    fn included(
        &self,
        snapshot: &Snapshot,
        period: DateRange,
        options: ChessOptions,
    ) -> Result<bool, &'static str> {
        Ok(snapshot.contains(&self.org, self.book, self.committed_seq)?
            && (period.start()..=period.end()).contains(&self.occurred_on)
            && (options.include_internal_reclass || !self.internal_reclass))
    }
}

/// Journal-only scan. Count every allocation against the deployment budget
/// before excluding internal transfers or reducing the result to one account.
#[derive(Default)]
pub(crate) struct JournalChess {
    debits: BTreeSet<AccountId>,
    credits: BTreeSet<AccountId>,
    scanned: u64,
    cells: PivotTotals,
}

impl JournalChess {
    pub(crate) fn push(
        &mut self,
        snapshot: &Snapshot,
        period: DateRange,
        options: ChessOptions,
        pair: Correspondence,
    ) -> Result<(), &'static str> {
        use crate::turnover::COST;
        self.scanned = self.scanned.checked_add(1).ok_or("ERR_QUERY_COST")?;
        self.debits.insert(pair.debit.clone());
        self.credits.insert(pair.credit.clone());
        let pivot = PivotPlan::compile(
            &COST,
            self.debits.len() as u64,
            self.credits.len() as u64,
            [0, self.scanned],
        )?;
        let (_, limit) = pivot.limits(None)?;
        if pair.included(snapshot, period, options)? {
            pair.accumulate(&mut self.cells, limit)?;
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<BTreeMap<CellKey, Money>, &'static str> {
        amounts(self.cells.finish()?)
    }
}

fn amounts(cells: BTreeMap<CellKey, [i64; 2]>) -> Result<BTreeMap<CellKey, Money>, &'static str> {
    cells
        .into_iter()
        .map(|(key, [minor, _])| {
            let amount = Money::new(minor, key.currency).map_err(|_| OVERFLOW)?;
            Ok((key, amount))
        })
        .collect()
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
    let (mut remaining, limit) = pivot.limits(None)?;
    let mut cells = PivotTotals::default();
    for row in merge.merge(rollup.iter().map(at), tail.iter().map(at)) {
        if row.included(snapshot, period, options)? {
            remaining = remaining.checked_sub(1).ok_or("ERR_QUERY_COST")?;
            row.accumulate(&mut cells, limit)?;
        }
    }
    amounts(cells.finish()?)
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

#[test]
fn report_smoke_cost_counts_filtered_allocations_and_preserves_signed_totals()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::turnover::COST;
    use aifina_core::CurrencyCode;
    let snapshot = Snapshot {
        org: OrgId::from_parts(0, 0, 1),
        book: BookScope::Mgmt,
        pinned_watermark: 1,
    };
    let day = BusinessDate::new(2026, 3, 5)?;
    let period = DateRange::new(day, day)?;
    let currency = CurrencyCode::USD;
    let mut pair = Correspondence {
        org: snapshot.org.clone(),
        book: snapshot.book,
        committed_seq: 1,
        occurred_on: day,
        debit: AccountId::from_parts(0, 0, 1),
        credit: AccountId::from_parts(0, 0, 2),
        amount: Money::new(1, currency)?,
        internal_reclass: false,
    };
    let mut scan = JournalChess::default();
    let options = ChessOptions::default();
    for _ in 0..60_000 {
        scan.push(&snapshot, period, options, pair.clone())?;
    }
    pair.amount = Money::new(-7, currency)?;
    scan.push(&snapshot, period, options, pair.clone())?;
    pair.internal_reclass = true;
    scan.push(&snapshot, period, options, pair.clone())?;
    assert_eq!(scan.scanned, 60_002);
    let cells = scan.finish()?;
    assert_eq!(cells.len(), 1);
    assert_eq!(cells.values().next(), Some(&Money::new(59_993, currency)?));
    let mut full = JournalChess {
        scanned: COST.max_scan_rows,
        ..Default::default()
    };
    assert_eq!(
        full.push(&snapshot, period, options, pair.clone()),
        Err("ERR_QUERY_COST")
    );
    let mut wide = JournalChess::default();
    for n in 0..COST.max_cells {
        pair.debit = AccountId::from_parts(0, 0, n);
        wide.push(&snapshot, period, options, pair.clone())?;
    }
    pair.credit = AccountId::from_parts(0, 0, 3);
    assert_eq!(
        wide.push(&snapshot, period, options, pair),
        Err("ERR_QUERY_COST")
    );
    Ok(())
}
