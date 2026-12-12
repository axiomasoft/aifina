//! Incremental occurrence alignment over persisted statement rows before delegating to SDK merge.
mod classify;

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use aifina_core::PrefixedUlid;
use aifina_ports::RawBankStatementEntry;
use axioma_banking::dedup::{NormalizedStatementRow, StatementDedup};

use self::classify::{
    Disp, apply_entry_update, check_compat, classify_batch, eligible, has_stable_identity,
    resolve_complete_ids, validate_entries, validate_prior,
};
use super::{
    DedupError, IncrementalPositionMode, StatementMergeOutcome, StatementRow, StatementScope,
    econ_fp_sha256, normalized_to_row, raw_to_normalized, row_to_normalized,
};

type Slots = BTreeMap<String, BTreeSet<u64>>;

enum Slot {
    Retained(usize),
    Prior(usize, Vec<usize>, bool),
    New(Vec<usize>),
}

pub(super) fn merge_complete(
    scope: &StatementScope,
    prior: &[StatementRow],
    entries: &[RawBankStatementEntry],
    mut next_id: impl FnMut() -> PrefixedUlid,
) -> Result<StatementMergeOutcome, DedupError> {
    let _ = validate_prior(scope, prior)?;
    validate_entries(entries)?;
    let p_norm: Vec<NormalizedStatementRow> = prior.iter().map(row_to_normalized).collect();
    let e_norm: Vec<_> = entries.iter().map(raw_to_normalized).collect();
    let merged = StatementDedup::merge(scope, &p_norm, &e_norm, &mut next_id)?;
    let rows: Vec<_> = merged.into_iter().map(normalized_to_row).collect();
    let resolved_ids = resolve_complete_ids(scope, &rows, entries)?;
    Ok(StatementMergeOutcome { rows, resolved_ids })
}

pub(super) fn merge_incremental(
    scope: &StatementScope,
    prior: &[StatementRow],
    entries: &[RawBankStatementEntry],
    mode: IncrementalPositionMode,
    mut next_id: impl FnMut() -> PrefixedUlid,
) -> Result<StatementMergeOutcome, DedupError> {
    merge_incremental_dyn(scope, prior, entries, mode, None, &mut next_id)
}

fn merge_incremental_dyn(
    scope: &StatementScope,
    prior: &[StatementRow],
    entries: &[RawBankStatementEntry],
    mode: IncrementalPositionMode,
    persisted: Option<&Slots>,
    next_id: &mut dyn FnMut() -> PrefixedUlid,
) -> Result<StatementMergeOutcome, DedupError> {
    let mut index = validate_prior(scope, prior)?;
    validate_entries(entries)?;
    if entries.is_empty() {
        return Ok(StatementMergeOutcome {
            rows: prior.to_vec(),
            resolved_ids: vec![],
        });
    }
    let fps: Vec<_> = entries
        .iter()
        .map(|e| econ_fp_sha256(scope, e))
        .collect::<Result<_, _>>()?;
    let (disps, promoted_to_fp, splits) = classify_batch(prior, &index, entries, &fps, mode)?;
    if !splits.is_empty() {
        let own = persisted.is_none().then(|| {
            let mut m = Slots::new();
            for (fp, g) in &index.groups {
                let seqs = g.iter().map(|&i| prior[i].entry.occurrence_seq).collect();
                m.insert(fp.clone(), seqs);
            }
            m
        });
        let slots = persisted.or(own.as_ref());
        let (mut rows, mut resolved_ids, mut start) =
            (prior.to_vec(), Vec::with_capacity(entries.len()), 0);
        for split in splits.into_iter().chain(std::iter::once(entries.len())) {
            if split > start {
                let s = &entries[start..split];
                let sub = merge_incremental_dyn(scope, &rows, s, mode, slots, next_id)?;
                rows = sub.rows;
                resolved_ids.extend(sub.resolved_ids);
                start = split;
            }
        }
        return Ok(StatementMergeOutcome { rows, resolved_ids });
    }
    let (mut out_rows, mut resolved, mut target_fps) =
        (prior.to_vec(), vec![None; entries.len()], BTreeSet::new());
    for (idx, disp) in disps.iter().enumerate() {
        match disp {
            Disp::Noop(p) => resolved[idx] = Some(prior[*p].id.clone()),
            Disp::Matched(_, fp, _) | Disp::Unmatched(fp) => {
                target_fps.insert(fp.clone());
            }
            Disp::Alias(..) => {}
        }
    }
    let mut ctx = GroupCtx {
        scope,
        prior,
        entries,
        disps: &disps,
        mode,
        org_ids: &mut index.org_ids,
        out_rows: &mut out_rows,
        resolved: &mut resolved,
    };
    for fp in target_fps {
        let group = index.groups.get(&fp).map(Vec::as_slice).unwrap_or(&[]);
        let res = persisted.and_then(|s| s.get(&fp));
        ctx.apply_group(&fp, group, res, &promoted_to_fp, &mut || next_id())?;
    }
    for (idx, disp) in disps.iter().enumerate() {
        if let Disp::Alias(head, _) = disp {
            resolved[idx] = resolved[*head].clone();
        }
    }
    let resolved_ids = resolved
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(DedupError::Conflict)?;
    let _ = validate_prior(scope, &out_rows)?;
    Ok(StatementMergeOutcome {
        rows: out_rows,
        resolved_ids,
    })
}

struct GroupCtx<'a> {
    scope: &'a StatementScope,
    prior: &'a [StatementRow],
    entries: &'a [RawBankStatementEntry],
    disps: &'a [Disp],
    mode: IncrementalPositionMode,
    org_ids: &'a mut BTreeSet<PrefixedUlid>,
    out_rows: &'a mut Vec<StatementRow>,
    resolved: &'a mut [Option<PrefixedUlid>],
}

struct GroupPlan<'a, 'b> {
    ctx: &'a mut GroupCtx<'b>,
    remaining: &'a [usize],
    prior_by_seq: &'a BTreeMap<u64, usize>,
    promoted_seq: BTreeMap<usize, u64>,
    consumed: BTreeSet<usize>,
    claimed: BTreeSet<u64>,
    cursor: Option<u64>,
    plan: BTreeMap<u64, Slot>,
}

impl GroupPlan<'_, '_> {
    fn bind_prior(&mut self, p: usize, seq: u64, src: usize, sources: Vec<usize>) {
        self.consumed.insert(p);
        self.claimed.insert(seq);
        self.plan.insert(seq, Slot::Prior(p, sources, false));
        self.ctx.resolved[src] = Some(self.ctx.prior[p].id.clone());
    }

    fn alloc_new(&mut self, sources: Vec<usize>) -> Result<(), DedupError> {
        let seq = alloc_next_seq(&mut self.cursor)?;
        self.claimed.insert(seq);
        self.plan.insert(seq, Slot::New(sources));
        Ok(())
    }

    fn place_unmatched(&mut self, src: usize) -> Result<(), DedupError> {
        let (e, sources) = (&self.ctx.entries[src], collect_sources(src, self.ctx.disps));
        if self.ctx.mode == IncrementalPositionMode::ConfirmedProviderOrdinal {
            let seq = e.occurrence_seq;
            if !self.claimed.insert(seq) {
                return Err(DedupError::Conflict);
            }
            if let Some(&p) = self.prior_by_seq.get(&seq) {
                if self.consumed.contains(&p) || has_stable_identity(&self.ctx.prior[p].entry) {
                    return Err(DedupError::Conflict);
                }
                check_compat(&self.ctx.prior[p].entry, e, false)?;
                self.bind_prior(p, seq, src, sources);
            } else {
                self.cursor = self.cursor.max(Some(seq));
                self.plan.insert(seq, Slot::New(sources));
            }
            return Ok(());
        }
        if !has_stable_identity(e) {
            if !self.remaining.is_empty() || !self.promoted_seq.is_empty() {
                return Err(DedupError::Conflict);
            }
            return self.alloc_new(vec![src]);
        }
        if let Some(&p) = self
            .remaining
            .iter()
            .find(|&&i| !self.consumed.contains(&i) && eligible(&self.ctx.prior[i], e))
        {
            self.bind_prior(p, self.ctx.prior[p].entry.occurrence_seq, src, sources);
            return Ok(());
        }
        self.alloc_new(sources)
    }
}

impl GroupCtx<'_> {
    fn apply_group(
        &mut self,
        target_fp: &str,
        group: &[usize],
        reserved: Option<&BTreeSet<u64>>,
        promoted_to_fp: &BTreeMap<usize, String>,
        next_id: &mut impl FnMut() -> PrefixedUlid,
    ) -> Result<(), DedupError> {
        let seq_of = |i: usize| self.prior[i].entry.occurrence_seq;
        let remaining: Vec<usize> = group
            .iter()
            .copied()
            .filter(|i| !promoted_to_fp.contains_key(i))
            .collect();
        let prior_by_seq: BTreeMap<u64, usize> =
            remaining.iter().map(|&i| (seq_of(i), i)).collect();
        let plan = prior_by_seq
            .iter()
            .map(|(&s, &i)| (s, Slot::Retained(i)))
            .collect();
        let cursor = group
            .last()
            .map(|&i| seq_of(i))
            .max(reserved.and_then(|s| s.last().copied()));
        let claimed: BTreeSet<u64> = group
            .iter()
            .map(|&i| seq_of(i))
            .chain(reserved.into_iter().flatten().copied())
            .filter(|s| !prior_by_seq.contains_key(s))
            .collect();
        let mut gp = GroupPlan {
            ctx: self,
            remaining: &remaining,
            prior_by_seq: &prior_by_seq,
            promoted_seq: BTreeMap::new(),
            consumed: BTreeSet::new(),
            claimed,
            cursor,
            plan,
        };
        for (src, disp) in gp.ctx.disps.iter().enumerate() {
            if let Disp::Matched(p, fp, false) = disp
                && fp == target_fp
            {
                let seq = gp.ctx.prior[*p].entry.occurrence_seq;
                gp.consumed.insert(*p);
                gp.claimed.insert(seq);
                push_prior_slot(&mut gp.plan, seq, *p, src, false)?;
                gp.ctx.resolved[src] = Some(gp.ctx.prior[*p].id.clone());
            }
        }
        for (src, disp) in gp.ctx.disps.iter().enumerate() {
            match disp {
                Disp::Matched(p, fp, true) if fp == target_fp => {
                    let seq = match gp.promoted_seq.entry(*p) {
                        Entry::Occupied(e) => *e.get(),
                        Entry::Vacant(v) => {
                            let s = if gp.ctx.mode
                                == IncrementalPositionMode::ConfirmedProviderOrdinal
                            {
                                gp.ctx.entries[src].occurrence_seq
                            } else {
                                alloc_next_seq(&mut gp.cursor)?
                            };
                            if !gp.claimed.insert(s) || gp.prior_by_seq.contains_key(&s) {
                                return Err(DedupError::Conflict);
                            }
                            *v.insert(s)
                        }
                    };
                    push_prior_slot(&mut gp.plan, seq, *p, src, true)?;
                    gp.ctx.resolved[src] = Some(gp.ctx.prior[*p].id.clone());
                }
                Disp::Unmatched(fp) if fp == target_fp => gp.place_unmatched(src)?,
                _ => {}
            }
        }
        let plan = gp.plan;
        let contiguous = !plan.is_empty()
            && u64::try_from(plan.len()).is_ok_and(|n| plan.keys().copied().eq(0..n));
        let multi = plan
            .values()
            .any(|a| matches!(a, Slot::Prior(_, s, _) | Slot::New(s) if s.len() > 1));
        if contiguous && !multi {
            self.exec_sdk(&plan, next_id)
        } else {
            self.exec_sparse(target_fp, &plan, next_id)
        }
    }

    fn exec_sdk(
        &mut self,
        plan: &BTreeMap<u64, Slot>,
        next_id: &mut impl FnMut() -> PrefixedUlid,
    ) -> Result<(), DedupError> {
        let (mut g_prior, mut prior_pos, mut recon, mut new_src) =
            (Vec::new(), Vec::new(), Vec::new(), BTreeMap::new());
        for (&seq, act) in plan {
            match act {
                Slot::Retained(p) | Slot::Prior(p, _, _) => {
                    prior_pos.push(*p);
                    g_prior.push(row_to_normalized(&self.prior[*p]));
                    let raw = match act {
                        Slot::Prior(_, src, _) => &self.entries[src[0]],
                        _ => &self.prior[*p].entry,
                    };
                    recon.push(raw_to_normalized(raw));
                }
                Slot::New(src) => {
                    new_src.insert(seq, src[0]);
                    recon.push(raw_to_normalized(&self.entries[src[0]]));
                }
            }
        }
        let merged = StatementDedup::merge(self.scope, &g_prior, &recon, next_id)?;
        for (pos, p_idx) in prior_pos.into_iter().enumerate() {
            self.out_rows[p_idx] = normalized_to_row(merged[pos].clone());
        }
        for row in merged.into_iter().skip(g_prior.len()) {
            let row = normalized_to_row(row);
            if !self.org_ids.insert(row.id.clone()) {
                return Err(DedupError::Conflict);
            }
            if let Some(&src) = new_src.get(&row.entry.occurrence_seq) {
                self.resolved[src] = Some(row.id.clone());
            }
            self.out_rows.push(row);
        }
        Ok(())
    }

    fn exec_sparse(
        &mut self,
        target_fp: &str,
        plan: &BTreeMap<u64, Slot>,
        next_id: &mut impl FnMut() -> PrefixedUlid,
    ) -> Result<(), DedupError> {
        for (&seq, act) in plan {
            match act {
                Slot::Retained(_) => {}
                Slot::Prior(p, sources, _) => {
                    let mut row = self.prior[*p].clone();
                    for &src in sources {
                        apply_entry_update(&mut row, &self.entries[src], target_fp, seq)?;
                    }
                    self.out_rows[*p] = row;
                }
                Slot::New(sources) => {
                    let id = next_id();
                    if !self.org_ids.insert(id.clone()) {
                        return Err(DedupError::Conflict);
                    }
                    let mut entry = self.entries[sources[0]].clone();
                    entry.occurrence_seq = seq;
                    let mut row = StatementRow {
                        scope: self.scope.clone(),
                        id: id.clone(),
                        journal_entry_id: None,
                        entry,
                        econ_fp_sha256: target_fp.to_owned(),
                        dedup_slot_key: format!("{target_fp}:{seq}"),
                        expired: false,
                    };
                    for &src in &sources[1..] {
                        apply_entry_update(&mut row, &self.entries[src], target_fp, seq)?;
                    }
                    self.resolved[sources[0]] = Some(id);
                    self.out_rows.push(row);
                }
            }
        }
        Ok(())
    }
}

fn push_prior_slot(
    plan: &mut BTreeMap<u64, Slot>,
    seq: u64,
    p: usize,
    src: usize,
    promoted: bool,
) -> Result<(), DedupError> {
    match plan.entry(seq) {
        Entry::Vacant(v) if promoted => {
            v.insert(Slot::Prior(p, vec![src], true));
            Ok(())
        }
        Entry::Occupied(mut o) => match o.get_mut() {
            Slot::Retained(idx) if !promoted => {
                let idx = *idx;
                o.insert(Slot::Prior(idx, vec![src], false));
                Ok(())
            }
            Slot::Prior(_, sources, pr) if *pr == promoted => {
                sources.push(src);
                Ok(())
            }
            _ => Err(DedupError::Conflict),
        },
        _ => Err(DedupError::Conflict),
    }
}

fn collect_sources(head: usize, disps: &[Disp]) -> Vec<usize> {
    disps
        .iter()
        .enumerate()
        .filter_map(|(i, d)| match d {
            Disp::Alias(h, false) if *h == head => Some(i),
            _ => (i == head).then_some(i),
        })
        .collect()
}

fn alloc_next_seq(cursor: &mut Option<u64>) -> Result<u64, DedupError> {
    let next = match *cursor {
        None => 0,
        Some(m) => m.checked_add(1).ok_or(DedupError::InvalidEntry)?,
    };
    i64::try_from(next).map_err(|_| DedupError::InvalidEntry)?;
    *cursor = Some(next);
    Ok(next)
}
