//! Prior validation, batch classification, compatibility checks, and row updates.
use std::collections::{BTreeMap, BTreeSet};

use aifina_core::PrefixedUlid;
use aifina_ports::{BankStatementEntryStatus as Status, RawBankStatementEntry};

use super::super::{
    DedupError, IncrementalPositionMode, StatementRow, StatementScope, econ_fp_sha256,
};

pub(super) struct PriorIndex {
    pub(super) org_ids: BTreeSet<PrefixedUlid>,
    pub(super) by_provider: BTreeMap<String, usize>,
    pub(super) by_rail: BTreeMap<String, usize>,
    pub(super) groups: BTreeMap<String, Vec<usize>>,
}

#[derive(Clone)]
pub(super) enum Disp {
    Noop(usize),
    Matched(usize, String, bool),
    Alias(usize, bool),
    Unmatched(String),
}

pub(super) fn validate_prior(
    scope: &StatementScope,
    prior: &[StatementRow],
) -> Result<PriorIndex, DedupError> {
    let (mut org_ids, mut by_slot, mut by_fp_seq) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let (mut by_provider, mut by_rail) = (BTreeMap::new(), BTreeMap::new());
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, row) in prior.iter().enumerate() {
        if row.scope.org == scope.org && !org_ids.insert(row.id.clone()) {
            return Err(DedupError::Conflict);
        }
        if &row.scope != scope {
            continue;
        }
        if row.entry.amount.minor < 0 || i64::try_from(row.entry.occurrence_seq).is_err() {
            return Err(DedupError::InvalidEntry);
        }
        if ((row.expired || row.entry.status != Status::PostedSettled)
            && row.journal_entry_id.is_some())
            || (row.expired && row.entry.status == Status::PostedSettled)
        {
            return Err(DedupError::Conflict);
        }
        let fp = econ_fp_sha256(scope, &row.entry)?;
        if row.econ_fp_sha256 != fp
            || row.dedup_slot_key != format!("{fp}:{}", row.entry.occurrence_seq)
            || !by_slot.insert(row.dedup_slot_key.clone())
            || !by_fp_seq.insert((fp.clone(), row.entry.occurrence_seq))
        {
            return Err(DedupError::Conflict);
        }
        if let Some(k) = stable_provider_id(&row.entry)
            && by_provider.insert(k.to_owned(), idx).is_some()
        {
            return Err(DedupError::Conflict);
        }
        if let Some(k) = non_empty_ref(&row.entry.sbp_trx_id)
            && by_rail.insert(k.to_owned(), idx).is_some()
        {
            return Err(DedupError::Conflict);
        }
        groups.entry(fp).or_default().push(idx);
    }
    for indices in groups.values_mut() {
        indices.sort_by_key(|&i| prior[i].entry.occurrence_seq);
    }
    Ok(PriorIndex {
        org_ids,
        by_provider,
        by_rail,
        groups,
    })
}

pub(super) fn validate_entries(entries: &[RawBankStatementEntry]) -> Result<(), DedupError> {
    if entries
        .iter()
        .any(|e| e.amount.minor < 0 || i64::try_from(e.occurrence_seq).is_err())
    {
        return Err(DedupError::InvalidEntry);
    }
    Ok(())
}

pub(super) struct BatchClassification {
    pub(super) disps: Vec<Disp>,
    pub(super) promoted_to_fp: BTreeMap<usize, String>,
    pub(super) splits: BTreeSet<usize>,
}

pub(super) fn classify_batch(
    prior: &[StatementRow],
    index: &PriorIndex,
    entries: &[RawBankStatementEntry],
    fps: &[String],
    mode: IncrementalPositionMode,
) -> Result<BatchClassification, DedupError> {
    let (mut disps, mut seen) = (
        Vec::with_capacity(entries.len()),
        BTreeMap::<usize, (usize, String)>::new(),
    );
    let (mut promoted_to_fp, mut splits) = (BTreeMap::<usize, String>::new(), BTreeSet::new());
    let (mut b_prov, mut b_rail) = (BTreeMap::new(), BTreeMap::new());
    let confirmed = mode == IncrementalPositionMode::ConfirmedProviderOrdinal;
    for (src, e) in entries.iter().enumerate() {
        let fp = &fps[src];
        if let Some((p, by_rail)) = match_pair(e, &index.by_provider, &index.by_rail)? {
            let ex = &prior[p];
            check_compat(&ex.entry, e, by_rail)?;
            if let Some(&(prev_src, ref prev_fp)) = seen.get(&p) {
                check_compat(&entries[prev_src], e, by_rail)?;
                if confirmed
                    && prev_fp == fp
                    && entries[prev_src].occurrence_seq != e.occurrence_seq
                {
                    return Err(DedupError::Conflict);
                }
                if ex.entry.status == Status::PostedSettled && e.status == Status::PendingHold {
                    disps.push(Disp::Noop(p));
                    continue;
                }
                if prev_fp != fp {
                    if !(entries[prev_src].status == Status::PendingHold
                        && e.status == Status::PostedSettled)
                    {
                        return Err(DedupError::Conflict);
                    }
                    splits.insert(src);
                }
            }
            if ex.entry.status == Status::PostedSettled && e.status == Status::PendingHold {
                if confirmed
                    && ex.econ_fp_sha256 == *fp
                    && e.occurrence_seq != ex.entry.occurrence_seq
                {
                    return Err(DedupError::Conflict);
                }
                disps.push(Disp::Noop(p));
                continue;
            }
            let promoted = ex.econ_fp_sha256 != *fp;
            if promoted {
                if ex.entry.status != Status::PendingHold
                    || e.status != Status::PostedSettled
                    || promoted_to_fp.get(&p).is_some_and(|o| o != fp)
                {
                    return Err(DedupError::Conflict);
                }
                promoted_to_fp.insert(p, fp.clone());
            } else if confirmed && e.occurrence_seq != ex.entry.occurrence_seq {
                return Err(DedupError::Conflict);
            }
            seen.insert(p, (src, fp.clone()));
            disps.push(Disp::Matched(p, fp.clone(), promoted));
            continue;
        }
        if let Some((head, by_rail)) = match_pair(e, &b_prov, &b_rail)? {
            check_compat(&entries[head], e, by_rail)?;
            let downgrade =
                entries[head].status == Status::PostedSettled && e.status == Status::PendingHold;
            if fps[head] != *fp {
                if entries[head].status == Status::PendingHold && e.status == Status::PostedSettled
                {
                    splits.insert(src);
                    disps.push(Disp::Alias(head, false));
                } else if downgrade {
                    disps.push(Disp::Alias(head, true));
                } else {
                    return Err(DedupError::Conflict);
                }
            } else if confirmed && entries[head].occurrence_seq != e.occurrence_seq {
                return Err(DedupError::Conflict);
            } else {
                disps.push(Disp::Alias(head, downgrade));
            }
            continue;
        }
        if let Some(k) = stable_provider_id(e) {
            b_prov.insert(k.to_owned(), src);
        }
        if let Some(k) = non_empty_ref(&e.sbp_trx_id) {
            b_rail.insert(k.to_owned(), src);
        }
        disps.push(Disp::Unmatched(fp.clone()));
    }
    Ok(BatchClassification {
        disps,
        promoted_to_fp,
        splits,
    })
}

pub(super) fn resolve_complete_ids(
    scope: &StatementScope,
    rows: &[StatementRow],
    entries: &[RawBankStatementEntry],
) -> Result<Vec<PrefixedUlid>, DedupError> {
    let (mut by_provider, mut by_rail, mut by_slot) =
        (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    for row in rows.iter().filter(|r| &r.scope == scope) {
        if let Some(k) = stable_provider_id(&row.entry) {
            by_provider.insert(k, row.id.clone());
        }
        if let Some(k) = non_empty_ref(&row.entry.sbp_trx_id) {
            by_rail.insert(k, row.id.clone());
        }
        by_slot.insert(row.dedup_slot_key.as_str(), row.id.clone());
    }
    let mut counts = BTreeMap::<String, u64>::new();
    entries
        .iter()
        .map(|e| {
            let fp = econ_fp_sha256(scope, e)?;
            let seq = counts.entry(fp.clone()).or_default();
            let slot = format!("{fp}:{seq}");
            *seq = seq.checked_add(1).ok_or(DedupError::InvalidEntry)?;
            stable_provider_id(e)
                .and_then(|k| by_provider.get(k))
                .or_else(|| non_empty_ref(&e.sbp_trx_id).and_then(|k| by_rail.get(k)))
                .or_else(|| by_slot.get(slot.as_str()))
                .cloned()
                .ok_or(DedupError::Conflict)
        })
        .collect()
}

pub(super) fn apply_entry_update(
    row: &mut StatementRow,
    raw: &RawBankStatementEntry,
    fp: &str,
    seq: u64,
) -> Result<(), DedupError> {
    let by_rail = non_empty_ref(&row.entry.sbp_trx_id)
        .is_some_and(|k| Some(k) == non_empty_ref(&raw.sbp_trx_id));
    check_compat(&row.entry, raw, by_rail)?;
    if (row.entry.status == Status::PostedSettled || row.expired)
        && raw.status == Status::PendingHold
    {
        return Ok(());
    }
    if row.econ_fp_sha256 != fp {
        if row.entry.status != Status::PendingHold || raw.status != Status::PostedSettled {
            return Err(DedupError::Conflict);
        }
        row.econ_fp_sha256 = fp.to_owned();
        row.dedup_slot_key = format!("{fp}:{seq}");
        row.entry.booking_date = raw.booking_date;
        row.entry.counterparty_inn.clone_from(&raw.counterparty_inn);
        row.entry.occurrence_seq = seq;
    }
    if stable_provider_id(&row.entry).is_none() && !raw.external_entry_id.is_empty() {
        row.entry
            .external_entry_id
            .clone_from(&raw.external_entry_id);
        row.entry.provider_tx_id_mutable = raw.provider_tx_id_mutable;
    }
    copy_opt(&mut row.entry.rrn, &raw.rrn);
    copy_opt(&mut row.entry.sbp_trx_id, &raw.sbp_trx_id);
    copy_opt(&mut row.entry.settled_rail, &raw.settled_rail);
    copy_nonempty(&mut row.entry.purpose, &raw.purpose);
    copy_nonempty(&mut row.entry.counterparty_name, &raw.counterparty_name);
    row.entry.status = raw.status;
    if raw.status == Status::PostedSettled {
        row.expired = false;
    }
    Ok(())
}

pub(super) fn eligible(prior: &StatementRow, incoming: &RawBankStatementEntry) -> bool {
    !prior.expired
        && !has_stable_identity(&prior.entry)
        && !(prior.entry.status == Status::PostedSettled && incoming.status == Status::PendingHold)
        && !opt_ne(
            non_empty_ref(&prior.entry.rrn),
            non_empty_ref(&incoming.rrn),
        )
        && !opt_ne(prior.entry.settled_rail, incoming.settled_rail)
}

pub(super) fn check_compat(
    existing: &RawBankStatementEntry,
    raw: &RawBankStatementEntry,
    by_rail: bool,
) -> Result<(), DedupError> {
    let same_rrn = non_empty_ref(&existing.rrn).is_some_and(|s| Some(s) == non_empty_ref(&raw.rrn));
    if (!by_rail && !same_rrn && opt_ne(stable_provider_id(existing), stable_provider_id(raw)))
        || opt_ne(
            non_empty_ref(&existing.sbp_trx_id),
            non_empty_ref(&raw.sbp_trx_id),
        )
        || existing.amount != raw.amount
        || existing.is_credit != raw.is_credit
    {
        return Err(DedupError::Conflict);
    }
    Ok(())
}

pub(super) fn has_stable_identity(entry: &RawBankStatementEntry) -> bool {
    stable_provider_id(entry).is_some() || non_empty_ref(&entry.sbp_trx_id).is_some()
}

fn copy_opt<T: Clone>(dst: &mut Option<T>, src: &Option<T>) {
    if src.is_some() {
        dst.clone_from(src);
    }
}

fn copy_nonempty(dst: &mut String, src: &str) {
    if !src.is_empty() {
        dst.clear();
        dst.push_str(src);
    }
}

fn opt_ne<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool {
    matches!((a, b), (Some(x), Some(y)) if x != y)
}

fn match_pair(
    e: &RawBankStatementEntry,
    by_prov: &BTreeMap<String, usize>,
    by_rail: &BTreeMap<String, usize>,
) -> Result<Option<(usize, bool)>, DedupError> {
    let p = stable_provider_id(e).and_then(|k| by_prov.get(k).copied());
    let r = non_empty_ref(&e.sbp_trx_id).and_then(|k| by_rail.get(k).copied());
    if p.zip(r).is_some_and(|(a, b)| a != b) {
        return Err(DedupError::Conflict);
    }
    Ok(p.or(r).map(|idx| (idx, r.is_some())))
}

fn stable_provider_id(entry: &RawBankStatementEntry) -> Option<&str> {
    (!entry.provider_tx_id_mutable && !entry.external_entry_id.trim().is_empty())
        .then_some(entry.external_entry_id.as_str())
}

fn non_empty_ref(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|s| !s.trim().is_empty())
}
