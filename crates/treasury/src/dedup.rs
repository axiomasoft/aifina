//! Account-scoped 5-level statement deduplication delegating to [`erp_sdk_banking::dedup`].
mod occurrences;
pub mod poll;

use erp_sdk_banking::{dedup::NormalizedStatementRow, domain::NormalizedStatementEntry};
use aifina_core::{BusinessDate, JcsError, JournalEntryId, PrefixedUlid};
use aifina_ports::{BankStatementEntryStatus as Status, RawBankStatementEntry, bank::SettledRail};

pub use erp_sdk_banking::dedup::{DedupError, StatementScope};

/// Position trust policy for an incremental bank statement poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum IncrementalPositionMode {
    /// Feed does not guarantee absolute per-fingerprint occurrence ordinals.
    Unconfirmed,
    /// Feed explicitly guarantees each entry's `occurrence_seq` is its absolute ordinal.
    ConfirmedProviderOrdinal,
}

/// Merged statement rows plus the resolved row ID for each input entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementMergeOutcome {
    /// Complete updated set of statement rows across all scopes in `prior`.
    pub rows: Vec<StatementRow>,
    /// Resolved `StatementRow::id` for each entry in the input batch, in input order.
    pub resolved_ids: Vec<PrefixedUlid>,
}

/// Durable statement identity and enrichment state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementRow {
    /// Tenant and account owning this row.
    pub scope: StatementScope,
    /// Stable row ID.
    pub id: PrefixedUlid,
    /// Existing journal link, retained across enrichment.
    pub journal_entry_id: Option<JournalEntryId>,
    /// Normalized provider facts.
    pub entry: RawBankStatementEntry,
    /// Account-scoped economic fingerprint.
    pub econ_fp_sha256: String,
    /// Fingerprint plus occurrence within a complete ordered statement.
    pub dedup_slot_key: String,
    /// Closed-day evidence retired an unconfirmed hold.
    pub expired: bool,
}

impl StatementRow {
    /// True exactly while a settled, non-expired row still awaits admission to the posting pipeline.
    #[must_use]
    pub fn needs_posting(&self) -> bool {
        !self.expired
            && self.entry.status == Status::PostedSettled
            && self.journal_entry_id.is_none()
    }
}

pub(crate) fn raw_to_normalized(entry: &RawBankStatementEntry) -> NormalizedStatementEntry {
    NormalizedStatementEntry {
        external_entry_id: entry.external_entry_id.clone(),
        provider_tx_id_mutable: entry.provider_tx_id_mutable,
        rail_code: entry.settled_rail.map(|r| match r {
            SettledRail::Sbp => "sbp".to_owned(),
            SettledRail::DigitalRuble => "digital_ruble".to_owned(),
        }),
        rail_reference: entry.sbp_trx_id.clone(),
        rrn: entry.rrn.clone(),
        status: entry.status,
        booking_date: entry.booking_date,
        amount: entry.amount,
        is_credit: entry.is_credit,
        counterparty_name: entry.counterparty_name.clone(),
        counterparty_tax_id: (!entry.counterparty_inn.is_empty())
            .then(|| entry.counterparty_inn.clone()),
        counterparty_account: None,
        purpose: entry.purpose.clone(),
        occurrence_seq: entry.occurrence_seq,
        country_ext_jcs: None,
    }
}

fn normalized_to_raw(entry: NormalizedStatementEntry) -> RawBankStatementEntry {
    let settled_rail = match entry.rail_code.as_deref() {
        Some("sbp") => Some(SettledRail::Sbp),
        Some("digital_ruble") => Some(SettledRail::DigitalRuble),
        _ => None,
    };
    RawBankStatementEntry {
        external_entry_id: entry.external_entry_id,
        provider_tx_id_mutable: entry.provider_tx_id_mutable,
        rrn: entry.rrn,
        sbp_trx_id: entry.rail_reference,
        settled_rail,
        status: entry.status,
        booking_date: entry.booking_date,
        amount: entry.amount,
        is_credit: entry.is_credit,
        counterparty_name: entry.counterparty_name,
        counterparty_inn: entry.counterparty_tax_id.unwrap_or_default(),
        purpose: entry.purpose,
        occurrence_seq: entry.occurrence_seq,
    }
}

pub(crate) fn row_to_normalized(row: &StatementRow) -> NormalizedStatementRow {
    NormalizedStatementRow {
        scope: row.scope.clone(),
        id: row.id.clone(),
        journal_entry_id: row.journal_entry_id.clone().map(Into::into),
        entry: raw_to_normalized(&row.entry),
        econ_fp_sha256: row.econ_fp_sha256.clone(),
        dedup_slot_key: row.dedup_slot_key.clone(),
        expired: row.expired,
    }
}

pub(crate) fn normalized_to_row(row: NormalizedStatementRow) -> StatementRow {
    StatementRow {
        scope: row.scope,
        id: row.id,
        journal_entry_id: row
            .journal_entry_id
            .and_then(|id| JournalEntryId::parse(id.as_str()).ok()),
        entry: normalized_to_raw(row.entry),
        econ_fp_sha256: row.econ_fp_sha256,
        dedup_slot_key: row.dedup_slot_key,
        expired: row.expired,
    }
}

/// Canonical economic identity excludes mutable document numbers, rail metadata and free text.
pub fn econ_fp_sha256(
    scope: &StatementScope,
    entry: &RawBankStatementEntry,
) -> Result<String, JcsError> {
    erp_sdk_banking::dedup::econ_fp_sha256(scope, &raw_to_normalized(entry))
}

/// Stateless five-level import policy delegating to [`erp_sdk_banking::dedup::StatementDedup`].
pub struct StatementDedupEngine;

impl StatementDedupEngine {
    /// Merge a complete ordered list for one account via [`erp_sdk_banking::dedup::StatementDedup::merge`].
    pub fn merge(
        scope: &StatementScope,
        prior: &[StatementRow],
        entries: &[RawBankStatementEntry],
        next_id: impl FnMut() -> PrefixedUlid,
    ) -> Result<Vec<StatementRow>, DedupError> {
        Self::merge_complete_with_ids(scope, prior, entries, next_id).map(|out| out.rows)
    }

    /// Merge a complete ordered snapshot and return each input entry's resolved row ID.
    pub fn merge_complete_with_ids(
        scope: &StatementScope,
        prior: &[StatementRow],
        entries: &[RawBankStatementEntry],
        next_id: impl FnMut() -> PrefixedUlid,
    ) -> Result<StatementMergeOutcome, DedupError> {
        occurrences::merge_complete(scope, prior, entries, next_id)
    }

    /// Merge an incremental statement poll, aligning against persisted `prior` occurrences.
    pub fn merge_incremental(
        scope: &StatementScope,
        prior: &[StatementRow],
        entries: &[RawBankStatementEntry],
        position_mode: IncrementalPositionMode,
        mut next_id: impl FnMut() -> PrefixedUlid,
    ) -> Result<StatementMergeOutcome, DedupError> {
        occurrences::merge_incremental(scope, prior, entries, position_mode, None, &mut next_id)
    }

    /// L4 expires holds still outstanding after merging the final settled statement for a day.
    pub fn close_day(scope: &StatementScope, day: BusinessDate, rows: &mut [StatementRow]) {
        for row in rows.iter_mut().filter(|r| {
            &r.scope == scope
                && r.entry.booking_date == day
                && r.entry.status == Status::PendingHold
                && r.journal_entry_id.is_none()
        }) {
            row.expired = true;
        }
    }
}
