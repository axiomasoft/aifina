//! Pure account-scoped statement merge. The caller persists the resulting rows atomically.
use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, JcsError, JournalEntryId, OrgId, PrefixedUlid, jcs_sha256_hex};
use aifina_ports::{BankStatementEntryStatus as Status, RawBankStatementEntry};
use thiserror::Error;

/// Partition for identity, rail and closed-day decisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementScope {
    /// Tenant organization.
    pub org: OrgId,
    /// Internal bank account, independent of provider aliases.
    pub account: PrefixedUlid,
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
    /// True exactly while a settled row still needs admission to the posting pipeline.
    pub fn needs_posting(&self) -> bool {
        self.entry.status == Status::PostedSettled && self.journal_entry_id.is_none()
    }
}

/// Import contradictions that cannot safely be resolved by deduplication.
#[derive(Debug, Error)]
pub enum DedupError {
    /// Failed to canonicalize input before hashing.
    #[error(transparent)]
    Fingerprint(#[from] JcsError),
    /// Reused reference disagrees with settled economics or a separate rail reference.
    #[error("conflicting statement identity")]
    Conflict,
    /// Statement amounts must be unsigned and identifiers unique.
    #[error("invalid statement entry")]
    InvalidEntry,
}

/// Canonical economic identity excludes mutable document numbers, rail metadata and free text.
pub fn econ_fp_sha256(
    scope: &StatementScope,
    entry: &RawBankStatementEntry,
) -> Result<String, JcsError> {
    jcs_sha256_hex(&(
        &scope.org,
        &scope.account,
        entry.booking_date,
        entry.is_credit,
        entry.amount,
        entry.counterparty_inn.trim(),
    ))
}

/// Stateless five-level import policy.
pub struct StatementDedupEngine;

impl StatementDedupEngine {
    /// Merge a complete ordered list for one account. Sequence numbers are local to each
    /// fingerprint. Returning a new snapshot keeps the caller's prior state intact on failure.
    pub fn merge(
        scope: &StatementScope,
        prior: &[StatementRow],
        entries: &[RawBankStatementEntry],
        mut next_id: impl FnMut() -> PrefixedUlid,
    ) -> Result<Vec<StatementRow>, DedupError> {
        let mut rows = prior.to_vec();
        let mut counts = BTreeMap::<String, u64>::new();
        let mut ids = BTreeSet::new();
        let mut by_provider = BTreeMap::new();
        let mut by_rail = BTreeMap::new();
        let mut by_slot = BTreeMap::new();
        for (i, row) in rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.scope.org == scope.org)
        {
            if !ids.insert(row.id.clone()) {
                return Err(DedupError::Conflict);
            }
            if &row.scope != scope {
                continue;
            }
            if by_slot.insert(row.dedup_slot_key.clone(), i).is_some() {
                return Err(DedupError::Conflict);
            }
            if let Some(key) = provider(&row.entry)
                && by_provider.insert(key.to_owned(), i).is_some()
            {
                return Err(DedupError::Conflict);
            }
            if let Some(key) = &row.entry.sbp_trx_id
                && by_rail.insert(key.clone(), i).is_some()
            {
                return Err(DedupError::Conflict);
            }
        }
        for raw in entries {
            if raw.amount.minor < 0 {
                return Err(DedupError::InvalidEntry);
            }
            let fp = econ_fp_sha256(scope, raw)?;
            let seq = counts.entry(fp.clone()).or_default();
            let slot = format!("{fp}:{seq}");
            let occurrence_seq = *seq;
            *seq += 1;
            let stable = provider(raw).and_then(|k| by_provider.get(k)).copied();
            let rail = raw
                .sbp_trx_id
                .as_ref()
                .and_then(|k| by_rail.get(k))
                .copied();
            if stable.zip(rail).is_some_and(|(a, b)| a != b) {
                return Err(DedupError::Conflict);
            }
            // L1 stable provider ID, L2 rail enrichment, L3 economic occurrence.
            let i = if let Some(i) = stable.or(rail).or_else(|| by_slot.get(&slot).copied()) {
                let row = &mut rows[i];
                let prior = &mut row.entry;
                let same_rrn = prior
                    .rrn
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .is_some_and(|s| Some(s) == raw.rrn.as_deref());
                if (rail.is_none()
                    && !same_rrn
                    && provider(prior)
                        .zip(provider(raw))
                        .is_some_and(|(a, b)| a != b))
                    || prior
                        .sbp_trx_id
                        .as_ref()
                        .zip(raw.sbp_trx_id.as_ref())
                        .is_some_and(|(a, b)| a != b)
                {
                    return Err(DedupError::Conflict);
                }
                if prior.amount != raw.amount || prior.is_credit != raw.is_credit {
                    return Err(DedupError::Conflict);
                }
                if prior.status == Status::PostedSettled && raw.status == Status::PendingHold {
                    continue;
                }
                if row.econ_fp_sha256 != fp {
                    // A final bank reference may settle an earlier hold on a different day.
                    if prior.status != Status::PendingHold
                        || raw.status != Status::PostedSettled
                        || by_slot.get(&slot).is_some_and(|&other| other != i)
                    {
                        return Err(DedupError::Conflict);
                    }
                    by_slot.remove(&row.dedup_slot_key);
                    by_slot.insert(slot.clone(), i);
                    row.dedup_slot_key = slot;
                    row.econ_fp_sha256 = fp;
                    prior.booking_date = raw.booking_date;
                    prior.counterparty_inn.clone_from(&raw.counterparty_inn);
                    prior.occurrence_seq = occurrence_seq;
                }
                if provider(prior).is_none() && !raw.external_entry_id.is_empty() {
                    prior.external_entry_id.clone_from(&raw.external_entry_id);
                    prior.provider_tx_id_mutable = raw.provider_tx_id_mutable;
                }
                if raw.rrn.is_some() {
                    prior.rrn.clone_from(&raw.rrn);
                }
                if raw.sbp_trx_id.is_some() {
                    prior.sbp_trx_id.clone_from(&raw.sbp_trx_id);
                }
                prior.settled_rail = raw.settled_rail.or(prior.settled_rail);
                if !raw.purpose.is_empty() {
                    prior.purpose.clone_from(&raw.purpose);
                }
                if !raw.counterparty_name.is_empty() {
                    prior.counterparty_name.clone_from(&raw.counterparty_name);
                }
                prior.status = raw.status;
                if raw.status == Status::PostedSettled {
                    row.expired = false;
                }
                i
            } else {
                let id = next_id();
                if !ids.insert(id.clone()) {
                    return Err(DedupError::Conflict);
                }
                let i = rows.len();
                by_slot.insert(slot.clone(), i);
                // L0 records a hold without producing a journal link.
                rows.push(StatementRow {
                    scope: scope.clone(),
                    id,
                    journal_entry_id: None,
                    entry: RawBankStatementEntry {
                        occurrence_seq,
                        ..raw.clone()
                    },
                    econ_fp_sha256: fp,
                    dedup_slot_key: slot,
                    expired: false,
                });
                i
            };
            if let Some(k) = provider(&rows[i].entry) {
                by_provider.insert(k.to_owned(), i);
            }
            if let Some(k) = &rows[i].entry.sbp_trx_id {
                by_rail.insert(k.clone(), i);
            }
        }
        Ok(rows)
    }

    /// L4 expires holds still outstanding after merging the final settled statement for a day.
    pub fn close_day(scope: &StatementScope, day: BusinessDate, rows: &mut [StatementRow]) {
        for row in rows.iter_mut().filter(|r| {
            &r.scope == scope
                && r.entry.booking_date == day
                && r.entry.status == Status::PendingHold
        }) {
            row.expired = true;
        }
    }
}

fn provider(entry: &RawBankStatementEntry) -> Option<&str> {
    (!entry.provider_tx_id_mutable && !entry.external_entry_id.trim().is_empty())
        .then_some(&entry.external_entry_id)
}
