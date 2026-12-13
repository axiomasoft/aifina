//! Reconstruct complete occurrence groups for the SDK when a poll overlaps an older page.
use super::*;
use aifina_ports::RawBankStatementEntry as Entry;
use aifina_treasury::dedup::{StatementRow, econ_fp_sha256};

pub(super) struct Alignment {
    pub(super) entries: Vec<Entry>,
    /// Absolute slot of each original page element, for instruction reconciliation.
    pub(super) positions: Vec<usize>,
}

pub(super) fn align(
    scope: &StatementScope,
    prior: &[StatementRow],
    page: &[Entry],
) -> Result<Alignment, ProblemDetails> {
    let stable = |e: &Entry| !e.provider_tx_id_mutable && !e.external_entry_id.trim().is_empty();
    let mut rrns = BTreeMap::new();
    let mut provider = BTreeMap::new();
    let mut rail = BTreeMap::new();
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for row in prior {
        let e = &row.entry;
        if let Some(rrn) = &e.rrn
            && !rrn.trim().is_empty()
        {
            rrns.entry((row.econ_fp_sha256.as_str(), rrn))
                .and_modify(|r| *r = None)
                .or_insert(Some(row));
        }
        if stable(e) {
            provider.insert(&e.external_entry_id, row);
        }
        if let Some(key) = &e.sbp_trx_id {
            rail.insert(key, row);
        }
        groups
            .entry(row.econ_fp_sha256.as_str())
            .or_default()
            .push(e);
    }
    let mut incoming = BTreeMap::<_, Vec<_>>::new();
    let mut page_ids = BTreeSet::new();
    let mut page_rails = BTreeSet::new();
    for (index, entry) in page.iter().enumerate() {
        if (stable(entry) && !page_ids.insert(&entry.external_entry_id))
            || entry
                .sbp_trx_id
                .as_ref()
                .is_some_and(|key| key.trim().is_empty() || !page_rails.insert(key))
        {
            return Err(invalid("invalid or duplicate poll identity"));
        }
        let fp = econ_fp_sha256(scope, entry).map_err(invalid)?;
        incoming.entry(fp).or_default().push((index, entry));
    }
    let mut result = Vec::new();
    let mut positions = vec![0; page.len()];
    for (fp, entries) in incoming {
        let mut slots = groups.remove(fp.as_str()).unwrap_or_default();
        slots.sort_by_key(|e| e.occurrence_seq);

        let mut free = BTreeSet::new();
        for (i, e) in slots.iter().enumerate() {
            if usize::try_from(e.occurrence_seq) != Ok(i) {
                return Err(invalid("noncontiguous occurrence"));
            }
            if !stable(e) && e.sbp_trx_id.is_none() {
                free.insert(i);
            }
        }
        let mut unmatched = Vec::new();
        let mut seen = BTreeSet::new();
        for (index, entry) in entries {
            let existing = stable(entry)
                .then(|| provider.get(&entry.external_entry_id))
                .flatten()
                .or_else(|| entry.sbp_trx_id.as_ref().and_then(|k| rail.get(k)))
                .or_else(|| {
                    entry
                        .rrn
                        .as_ref()
                        .and_then(|k| rrns.get(&(fp.as_str(), k))?.as_ref())
                });
            if let Some(row) = existing.filter(|row| row.econ_fp_sha256 == fp) {
                let i = usize::try_from(row.entry.occurrence_seq).map_err(invalid)?;
                if !seen.insert(i) {
                    return Err(invalid("duplicate poll identity"));
                }
                positions[index] = i;
                free.remove(&i);
                slots[i] = entry;
            } else {
                unmatched.push((index, entry));
            }
        }
        // An omitted stable row cannot be distinguished from an unreferenced delta.
        let omitted_stable = seen.len() + free.len() < slots.len();
        for (index, entry) in unmatched {
            if let Some(i) = free.pop_first() {
                positions[index] = i;
                slots[i] = entry;
            } else if !stable(entry) && entry.sbp_trx_id.is_none() && omitted_stable {
                return Err(invalid("ambiguous poll occurrence"));
            } else {
                positions[index] = slots.len();
                slots.push(entry);
            }
        }
        result.extend(slots.into_iter().cloned());
    }
    Ok(Alignment {
        entries: result,
        positions,
    })
}
