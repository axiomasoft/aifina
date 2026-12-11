//! Pure 5-level deterministic account-scoped bank statement deduplication (`StatementDedup`).
//!
//! Levels:
//! - L0: Record intraday `PendingHold` without producing a journal link.
//! - L1: Match immutable provider entry ID (`!provider_tx_id_mutable`).
//! - L2: Match immutable payment rail reference (`rail_reference`).
//! - L3: Match deterministic economic fingerprint + occurrence sequence (`econ_fp_sha256:seq`).
//! - L4: Expire unconfirmed `PendingHold` rows on `close_day`.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{BusinessDate, JcsError, JournalEntryId, OrgId, PrefixedUlid, jcs_sha256_hex};
use thiserror::Error;

use crate::domain::{NormalizedStatementEntry, StatementEntryStatus as Status};

/// Partition for statement identity, rail references, and closed-day decisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementScope {
    /// Tenant organization.
    pub org: OrgId,
    /// Internal bank account, independent of provider aliases.
    pub account: PrefixedUlid,
}

/// Durable statement identity and enrichment state produced by [`StatementDedup`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedStatementRow {
    /// Tenant and account owning this row.
    pub scope: StatementScope,
    /// Stable row identifier.
    pub id: PrefixedUlid,
    /// Existing accounting journal link, retained across enrichment.
    pub journal_entry_id: Option<JournalEntryId>,
    /// Normalized provider facts.
    pub entry: NormalizedStatementEntry,
    /// Account-scoped canonical economic fingerprint (SHA-256 over JCS).
    pub econ_fp_sha256: String,
    /// Fingerprint plus occurrence sequence within a complete ordered statement (`fp:seq`).
    pub dedup_slot_key: String,
    /// `true` when closed-day evidence retired an unconfirmed hold.
    pub expired: bool,
}

impl NormalizedStatementRow {
    /// Returns `true` while a settled row still awaits admission to downstream posting.
    #[must_use]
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

/// Canonical economic identity excludes mutable document numbers, rail metadata, and free text.
pub fn econ_fp_sha256(
    scope: &StatementScope,
    entry: &NormalizedStatementEntry,
) -> Result<String, JcsError> {
    jcs_sha256_hex(&(
        &scope.org,
        &scope.account,
        entry.booking_date,
        entry.is_credit,
        entry.amount,
        entry.counterparty_tax_id.as_deref().unwrap_or("").trim(),
    ))
}

/// Stateless 5-level bank statement deduplication engine.
pub struct StatementDedup;

impl StatementDedup {
    /// Merges a complete ordered statement slice for one account.
    /// Returns a fresh snapshot so prior state remains intact on failure.
    pub fn merge(
        scope: &StatementScope,
        prior: &[NormalizedStatementRow],
        entries: &[NormalizedStatementEntry],
        mut next_id: impl FnMut() -> PrefixedUlid,
    ) -> Result<Vec<NormalizedStatementRow>, DedupError> {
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
            if let Some(key) = stable_provider_id(&row.entry)
                && by_provider.insert(key.to_owned(), i).is_some()
            {
                return Err(DedupError::Conflict);
            }
            if let Some(key) = non_empty_ref(&row.entry.rail_reference)
                && by_rail.insert(key.to_owned(), i).is_some()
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

            let stable = stable_provider_id(raw)
                .and_then(|k| by_provider.get(k))
                .copied();
            let rail = non_empty_ref(&raw.rail_reference)
                .and_then(|k| by_rail.get(k))
                .copied();
            if stable.zip(rail).is_some_and(|(a, b)| a != b) {
                return Err(DedupError::Conflict);
            }

            // L1 stable provider ID, L2 rail enrichment, L3 economic occurrence.
            let i = if let Some(i) = stable.or(rail).or_else(|| by_slot.get(&slot).copied()) {
                let row = &mut rows[i];
                let existing = &mut row.entry;
                let same_rrn = non_empty_ref(&existing.rrn)
                    .is_some_and(|s| Some(s) == non_empty_ref(&raw.rrn));
                if (rail.is_none()
                    && !same_rrn
                    && stable_provider_id(existing)
                        .zip(stable_provider_id(raw))
                        .is_some_and(|(a, b)| a != b))
                    || non_empty_ref(&existing.rail_reference)
                        .zip(non_empty_ref(&raw.rail_reference))
                        .is_some_and(|(a, b)| a != b)
                {
                    return Err(DedupError::Conflict);
                }
                if existing.amount != raw.amount || existing.is_credit != raw.is_credit {
                    return Err(DedupError::Conflict);
                }
                if existing.status == Status::PostedSettled && raw.status == Status::PendingHold {
                    continue;
                }
                if row.econ_fp_sha256 != fp {
                    // A final bank reference may settle an earlier hold on a different booking day.
                    if existing.status != Status::PendingHold
                        || raw.status != Status::PostedSettled
                        || by_slot.get(&slot).is_some_and(|&other| other != i)
                    {
                        return Err(DedupError::Conflict);
                    }
                    by_slot.remove(&row.dedup_slot_key);
                    by_slot.insert(slot.clone(), i);
                    row.dedup_slot_key = slot;
                    row.econ_fp_sha256 = fp;
                    existing.booking_date = raw.booking_date;
                    existing
                        .counterparty_tax_id
                        .clone_from(&raw.counterparty_tax_id);
                    existing.occurrence_seq = occurrence_seq;
                }
                if stable_provider_id(existing).is_none() && !raw.external_entry_id.is_empty() {
                    existing
                        .external_entry_id
                        .clone_from(&raw.external_entry_id);
                    existing.provider_tx_id_mutable = raw.provider_tx_id_mutable;
                }
                if raw.rrn.is_some() {
                    existing.rrn.clone_from(&raw.rrn);
                }
                if raw.rail_reference.is_some() {
                    existing.rail_reference.clone_from(&raw.rail_reference);
                }
                if raw.rail_code.is_some() {
                    existing.rail_code.clone_from(&raw.rail_code);
                }
                if raw.counterparty_account.is_some() {
                    existing
                        .counterparty_account
                        .clone_from(&raw.counterparty_account);
                }
                if raw.country_ext_jcs.is_some() {
                    existing.country_ext_jcs.clone_from(&raw.country_ext_jcs);
                }
                if !raw.purpose.is_empty() {
                    existing.purpose.clone_from(&raw.purpose);
                }
                if !raw.counterparty_name.is_empty() {
                    existing
                        .counterparty_name
                        .clone_from(&raw.counterparty_name);
                }
                existing.status = raw.status;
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
                rows.push(NormalizedStatementRow {
                    scope: scope.clone(),
                    id,
                    journal_entry_id: None,
                    entry: NormalizedStatementEntry {
                        occurrence_seq,
                        ..raw.clone()
                    },
                    econ_fp_sha256: fp,
                    dedup_slot_key: slot,
                    expired: false,
                });
                i
            };
            if let Some(k) = stable_provider_id(&rows[i].entry) {
                by_provider.insert(k.to_owned(), i);
            }
            if let Some(k) = non_empty_ref(&rows[i].entry.rail_reference) {
                by_rail.insert(k.to_owned(), i);
            }
        }
        Ok(rows)
    }

    /// L4 expires holds still outstanding after merging the final settled statement for `day`.
    pub fn close_day(
        scope: &StatementScope,
        day: BusinessDate,
        rows: &mut [NormalizedStatementRow],
    ) {
        for row in rows.iter_mut().filter(|r| {
            &r.scope == scope
                && r.entry.booking_date == day
                && r.entry.status == Status::PendingHold
        }) {
            row.expired = true;
        }
    }
}

fn stable_provider_id(entry: &NormalizedStatementEntry) -> Option<&str> {
    (!entry.provider_tx_id_mutable && !entry.external_entry_id.trim().is_empty())
        .then_some(&entry.external_entry_id)
}

fn non_empty_ref(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{CurrencyCode, Money};

    #[test]
    fn dedup_promotes_mutable_hold_and_expires_unconfirmed()
    -> Result<(), Box<dyn std::error::Error>> {
        let ccy = CurrencyCode::parse("XTS")?;
        let d1 = BusinessDate::parse("2026-04-01")?;
        let d2 = BusinessDate::parse("2026-04-02")?;
        let scope = StatementScope {
            org: OrgId::from_parts(1, 0, 1),
            account: PrefixedUlid::from_parts("acc", 1, 0, 1)?,
        };
        let mut seq = 1u64;
        let mut next = || {
            let id = PrefixedUlid::from_parts("pay", 1, 0, seq)
                .unwrap_or_else(|_| scope.account.clone());
            seq += 1;
            id
        };
        let hold = NormalizedStatementEntry {
            external_entry_id: "tmp-night-1".into(),
            provider_tx_id_mutable: true,
            rail_code: Some("instant_qr".into()),
            rail_reference: Some("RAIL-001".into()),
            rrn: Some("000001".into()),
            status: Status::PendingHold,
            booking_date: d1,
            amount: Money::new(50_000, ccy)?,
            is_credit: true,
            counterparty_name: "Client".into(),
            counterparty_tax_id: Some("1234567890".into()),
            counterparty_account: None,
            purpose: "Order #7".into(),
            occurrence_seq: 0,
            country_ext_jcs: None,
        };
        let ghost_hold = NormalizedStatementEntry {
            external_entry_id: "tmp-night-2".into(),
            rail_reference: Some("RAIL-002".into()),
            amount: Money::new(10_000, ccy)?,
            ..hold.clone()
        };
        let initial = StatementDedup::merge(&scope, &[], &[hold.clone(), ghost_hold], &mut next)?;
        assert_eq!(initial.len(), 2);
        assert!(!initial[0].needs_posting());

        // Settled entry arrives on next day with final immutable provider ID and matching rail ref.
        let settled = NormalizedStatementEntry {
            external_entry_id: "final-9001".into(),
            provider_tx_id_mutable: false,
            status: Status::PostedSettled,
            booking_date: d2,
            ..hold
        };
        let mut merged = StatementDedup::merge(&scope, &initial, &[settled], &mut next)?;
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].entry.external_entry_id, "final-9001");
        assert!(!merged[0].entry.provider_tx_id_mutable);
        assert!(merged[0].needs_posting());

        StatementDedup::close_day(&scope, d1, &mut merged);
        assert!(!merged[0].expired);
        assert!(merged[1].expired);
        Ok(())
    }
}
