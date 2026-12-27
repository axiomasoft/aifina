//! Snapshot-pinned multi-currency consolidation reconciliation over a single
//! authorized read horizon (`CONSOL = SUM(MGMT_detail) + SUM(unique confirmed MGMT_ELIM)`).
//!
//! Guarantees:
//! - Single-level aggregation: `DetailLevel::Subtotal` rows are never added.
//! - Multi-currency isolation: never sums minor units across currencies; never invents `RUB`.
//! - Elimination pairs are deduplicated by `pair_id`; conflicting, broken, disputed, or
//!   unconfirmed pairs suppress the affected currency total and full snapshot completion.
//! - `ROLLUP` and `CUBE` grand totals are cross-checked on every complete currency.
//! - Cursor continuation tokens and direct links are HMAC-SHA256 authenticated against
//!   `(snapshot_id, policy_epoch, period, book, direction_ids, perimeter_hash)`.
//! - Revoked/unauthorized rows produce zero leakage (no id, name, amount, count, or residual).

pub mod types;

pub use types::{
    ConsolidationEntry, CurrencyGroupRow, CurrencyReconciliation, DetailLevel, DetailRowView,
    EliminationPairRef, EliminationPairStatus, EmptyKind, ExcludedEntity, ExclusionReason,
    IncompleteReason, LineBookmark, PairSummary, SnapshotContext, SnapshotReconciliation,
};

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    AccountId, ActorId, CurrencyCode, DateRange, Money, OrgId, PrefixedUlid, TaxId, WireMoney,
    canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::cqrs::QueryRequest;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;

use crate::{
    consolidation::{ConsolidationGrouping, PerimeterMember},
    drilldown::uri_codec::{DrilldownScope, DrilldownToken},
    planner::{
        query_cost_guard::QueryCostGuard,
        semantic_query_v2::{AccountingLayer, Metric, PeriodAccess, SemanticQueryPlan},
    },
};

const CURSOR_PREFIX: &str = "aifina://consol-cursor/v1?p=";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorPayload {
    snapshot_id: String,
    policy_epoch: u64,
    period_start: String,
    period_end: String,
    book: String,
    direction_ids: Vec<String>,
    perimeter_hash: String,
    last_line_id: PrefixedUlid,
}

fn perimeter_hash(ctx: &SnapshotContext) -> Result<String, &'static str> {
    let mut members: Vec<(&str, &str, bool)> = ctx
        .perimeter
        .iter()
        .map(|m| {
            (
                m.org_id.as_str(),
                m.filing_unit_id.as_str(),
                m.is_elimination_entity,
            )
        })
        .collect();
    members.sort_unstable();
    let mut excluded: Vec<(&str, ExclusionReason, &str)> = ctx
        .excluded_entities
        .iter()
        .map(|e| (e.org_id.as_str(), e.reason, e.basis.as_str()))
        .collect();
    excluded.sort_unstable();
    jcs_sha256_hex(&json!({"members": members, "excluded": excluded}))
        .map_err(|_| "ERR_CONSOL_HASH")
}

fn sign_cursor(payload: &CursorPayload, key: &[u8; 32]) -> Result<String, &'static str> {
    let bytes = canonicalize_jcs_bytes(payload).map_err(|_| "ERR_CURSOR_ENCODE")?;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| "ERR_CURSOR_ENCODE")?;
    mac.update(&bytes);
    let sig = BASE64.encode(mac.finalize().into_bytes());
    Ok(format!("{CURSOR_PREFIX}{}&s={sig}", BASE64.encode(bytes)))
}

fn verify_cursor(
    token: &str,
    ctx: &SnapshotContext,
    period: DateRange,
) -> Result<PrefixedUlid, &'static str> {
    if token.is_empty() {
        return Err("ERR_CURSOR_EMPTY");
    }
    let (p_b64, s_b64) = token
        .strip_prefix(CURSOR_PREFIX)
        .and_then(|rest| rest.split_once("&s="))
        .ok_or("ERR_CURSOR_INVALID")?;
    let bytes = BASE64.decode(p_b64).map_err(|_| "ERR_CURSOR_INVALID")?;
    let sig = BASE64.decode(s_b64).map_err(|_| "ERR_CURSOR_INVALID")?;
    let mut mac =
        Hmac::<Sha256>::new_from_slice(&ctx.hmac_key).map_err(|_| "ERR_CURSOR_INVALID")?;
    mac.update(&bytes);
    mac.verify_slice(&sig).map_err(|_| "ERR_CURSOR_INVALID")?;
    let decoded: CursorPayload =
        serde_json::from_slice(&bytes).map_err(|_| "ERR_CURSOR_INVALID")?;
    if canonicalize_jcs_bytes(&decoded).map_err(|_| "ERR_CURSOR_INVALID")? != bytes {
        return Err("ERR_CURSOR_INVALID");
    }
    if decoded.policy_epoch != ctx.policy_epoch {
        return Err("ERR_CURSOR_EPOCH_CHANGED");
    }
    let dirs: Vec<String> = ctx.direction_ids.iter().cloned().collect();
    if decoded.snapshot_id != ctx.snapshot_id
        || decoded.period_start != period.start().to_string()
        || decoded.period_end != period.end().to_string()
        || decoded.book != ctx.book.as_str()
        || decoded.direction_ids != dirs
        || decoded.perimeter_hash != perimeter_hash(ctx)?
    {
        return Err("ERR_CURSOR_SCOPE_CHANGED");
    }
    Ok(decoded.last_line_id)
}

fn to_money(v: i128, currency: CurrencyCode) -> Result<Money, &'static str> {
    Money::new(
        i64::try_from(v).map_err(|_| "ERR_QUERY_OVERFLOW")?,
        currency,
    )
    .map_err(|_| "ERR_QUERY_OVERFLOW")
}

type GroupInputRow = (TaxId, OrgId, AccountId, BookScope, i64);

fn build_groups(
    currency: CurrencyCode,
    grouping: ConsolidationGrouping,
    rows: &[GroupInputRow],
    complete: bool,
) -> Result<Vec<CurrencyGroupRow>, &'static str> {
    let masks: &[u8] = match grouping {
        ConsolidationGrouping::Rollup => &[0, 1, 3, 7],
        ConsolidationGrouping::Cube => &[0, 1, 2, 3, 4, 5, 6, 7],
    };
    type GKey = (u8, Option<TaxId>, Option<OrgId>, Option<AccountId>);
    let mut buckets: BTreeMap<GKey, (i128, i128)> = BTreeMap::new();
    for (fu, org, acc, book, minor) in rows {
        for &mask in masks {
            let key = (
                mask,
                (mask & 4 == 0).then(|| fu.clone()),
                (mask & 2 == 0).then(|| org.clone()),
                (mask & 1 == 0).then(|| acc.clone()),
            );
            let b = buckets.entry(key).or_insert((0, 0));
            let target = if *book == BookScope::MgmtElim {
                &mut b.1
            } else {
                &mut b.0
            };
            *target = target
                .checked_add(i128::from(*minor))
                .ok_or("ERR_QUERY_OVERFLOW")?;
        }
    }
    buckets
        .into_iter()
        .map(|((grp_mask, filing_unit_id, org_id, account), (m, e))| {
            let (mgmt_total, elim_total) = (to_money(m, currency)?, to_money(e, currency)?);
            let consolidated_total = complete
                .then(|| mgmt_total.checked_add(elim_total))
                .transpose()
                .map_err(|_| "ERR_QUERY_OVERFLOW")?;
            Ok(CurrencyGroupRow {
                grp_mask,
                filing_unit_id,
                org_id,
                account,
                mgmt_total,
                elim_total,
                consolidated_total,
            })
        })
        .collect()
}

fn direction_allowed(ctx: &SnapshotContext, direction: &str) -> bool {
    ctx.direction_ids.contains("*") || ctx.direction_ids.contains(direction)
}

type SeenPairKey = (OrgId, OrgId, CurrencyCode, i64, TaxId, OrgId, AccountId);

/// Evaluates one page of a pinned consolidation snapshot, reconciling currencies,
/// ignoring subtotals, deduplicating confirmed elimination pairs, checking `ROLLUP == CUBE`,
/// and preventing leakage of revoked/unauthorized entities.
pub fn evaluate_snapshot_page(
    request: &QueryRequest,
    guard: &QueryCostGuard,
    ctx: &SnapshotContext,
    entries: &[ConsolidationEntry],
) -> Result<SnapshotReconciliation, &'static str> {
    let plan_req = QueryRequest {
        view_key: request.view_key.clone(),
        filters: request.filters.clone(),
        cursor: None,
        limit: request.limit,
    };
    let plan = SemanticQueryPlan::compile(
        &plan_req,
        Metric::Simple,
        AccountingLayer::Bu,
        PeriodAccess::Scoped,
    )?;
    let period = plan.period.ok_or("ERR_QUERY_PERIOD_SCOPE_REQUIRED")?;
    let scan = u64::try_from(entries.len()).map_err(|_| "ERR_QUERY_OVERFLOW")?;
    guard.assess(scan.max(1), 8, scan)?;
    let page_size = usize::try_from(request.limit).map_err(|_| "ERR_QUERY_PAGE_LIMIT")?;
    let after_line_id = request
        .cursor
        .as_deref()
        .map(|tok| verify_cursor(tok, ctx, period))
        .transpose()?;

    let members: BTreeMap<&OrgId, &PerimeterMember> =
        ctx.perimeter.iter().map(|m| (&m.org_id, m)).collect();
    let excluded: BTreeMap<&OrgId, &ExcludedEntity> = ctx
        .excluded_entities
        .iter()
        .map(|e| (&e.org_id, e))
        .collect();

    let mut ignored_subtotal_count = 0usize;
    let mut pair_dedup_counts: BTreeMap<PrefixedUlid, usize> = BTreeMap::new();
    let mut saw_unauthorized = false;
    let mut unauthorized_orgs: BTreeSet<OrgId> = BTreeSet::new();
    let mut global_incomplete: Option<IncompleteReason> =
        (!ctx.read_complete).then_some(IncompleteReason::IncompleteRead);
    let mut explained_map: BTreeMap<OrgId, ExcludedEntity> = BTreeMap::new();
    let mut currency_incomplete: BTreeMap<CurrencyCode, IncompleteReason> = BTreeMap::new();
    let mut seen_pairs: BTreeMap<PrefixedUlid, (SeenPairKey, EliminationPairRef)> = BTreeMap::new();
    let mut mgmt_rows: Vec<(CurrencyCode, &ConsolidationEntry)> = Vec::new();
    let mut authorized_lines: Vec<(CurrencyCode, &ConsolidationEntry)> = Vec::new();

    for entry in entries {
        if plan.classify_date(entry.line.occurred_on).is_none() {
            continue;
        }
        if !entry.authorized {
            saw_unauthorized = true;
            unauthorized_orgs.insert(entry.line.org.clone());
            global_incomplete.get_or_insert(IncompleteReason::PermissionRevoked);
            continue;
        }
        if !direction_allowed(ctx, &entry.direction_id) {
            continue;
        }
        if entry.level == DetailLevel::Subtotal {
            ignored_subtotal_count += 1;
            continue;
        }
        if let Some(ex) = excluded.get(&entry.line.org) {
            explained_map
                .entry(ex.org_id.clone())
                .or_insert_with(|| (*ex).clone());
            continue;
        }
        let Some(member) = members.get(&entry.line.org) else {
            global_incomplete.get_or_insert(IncompleteReason::OutOfPerimeter);
            continue;
        };
        if member.filing_unit_id != entry.filing_unit_id {
            global_incomplete.get_or_insert(IncompleteReason::ScopeChanged);
            continue;
        }
        let Some(ccy) = entry.currency else {
            global_incomplete.get_or_insert(IncompleteReason::UnknownCurrency);
            continue;
        };
        if entry.line.bu.currency != ccy {
            currency_incomplete
                .entry(ccy)
                .or_insert(IncompleteReason::UnknownCurrency);
            global_incomplete.get_or_insert(IncompleteReason::UnknownCurrency);
            continue;
        }
        if entry.line.book == BookScope::MgmtElim {
            let Some(pair) = &entry.elimination_pair else {
                currency_incomplete
                    .entry(ccy)
                    .or_insert(IncompleteReason::EliminationBroken);
                global_incomplete.get_or_insert(IncompleteReason::EliminationBroken);
                continue;
            };
            let endpoints_valid = members.contains_key(&pair.member_a)
                && members.contains_key(&pair.member_b)
                && pair.member_a != pair.member_b;
            let status_reason = match pair.status {
                EliminationPairStatus::Confirmed if endpoints_valid => None,
                EliminationPairStatus::Confirmed | EliminationPairStatus::Broken => {
                    Some(IncompleteReason::EliminationBroken)
                }
                EliminationPairStatus::Disputed => Some(IncompleteReason::EliminationDisputed),
                EliminationPairStatus::Unconfirmed => {
                    Some(IncompleteReason::EliminationUnconfirmed)
                }
            };
            if let Some(r) = status_reason {
                currency_incomplete.entry(ccy).or_insert(r);
                global_incomplete.get_or_insert(r);
                continue;
            }
            let sig = (
                pair.member_a.clone(),
                pair.member_b.clone(),
                ccy,
                entry.line.bu.minor,
                entry.filing_unit_id.clone(),
                entry.line.org.clone(),
                entry.line.account.clone(),
            );
            match seen_pairs.get(&pair.pair_id) {
                Some((existing, _)) if existing == &sig => {
                    *pair_dedup_counts.entry(pair.pair_id.clone()).or_insert(0) += 1;
                    continue;
                }
                Some(_) => {
                    currency_incomplete
                        .entry(ccy)
                        .or_insert(IncompleteReason::EliminationDisputed);
                    global_incomplete.get_or_insert(IncompleteReason::EliminationDisputed);
                    continue;
                }
                None => {
                    seen_pairs.insert(pair.pair_id.clone(), (sig, pair.clone()));
                }
            }
            authorized_lines.push((ccy, entry));
        } else if entry.line.book == ctx.book {
            mgmt_rows.push((ccy, entry));
            authorized_lines.push((ccy, entry));
        } else {
            global_incomplete.get_or_insert(IncompleteReason::ScopeChanged);
        }
    }

    // Zero leakage: drop every elimination pair and MGMT_ELIM row referencing any revoked org
    // after the full scan so entry ordering never leaks hidden amounts, rows, or dedup counts.
    if !unauthorized_orgs.is_empty() {
        let hidden_pair_ids: BTreeSet<PrefixedUlid> = seen_pairs
            .iter()
            .filter(|(_, (_, pref))| {
                unauthorized_orgs.contains(&pref.member_a)
                    || unauthorized_orgs.contains(&pref.member_b)
            })
            .map(|(id, _)| id.clone())
            .collect();
        seen_pairs.retain(|id, _| !hidden_pair_ids.contains(id));
        authorized_lines.retain(|(_, e)| {
            if e.line.book != BookScope::MgmtElim {
                return true;
            }
            e.elimination_pair.as_ref().is_none_or(|p| {
                !hidden_pair_ids.contains(&p.pair_id)
                    && !unauthorized_orgs.contains(&p.member_a)
                    && !unauthorized_orgs.contains(&p.member_b)
            })
        });
    }
    let deduplicated_pair_count: usize = seen_pairs
        .keys()
        .filter_map(|id| pair_dedup_counts.get(id))
        .sum();

    authorized_lines.sort_by(|(ca, a), (cb, b)| {
        (
            *ca,
            a.line.book == BookScope::MgmtElim,
            &a.filing_unit_id,
            &a.line.org,
            &a.line.account,
            a.line.occurred_on,
            a.line.entry_seq,
            &a.line.line_id,
        )
            .cmp(&(
                *cb,
                b.line.book == BookScope::MgmtElim,
                &b.filing_unit_id,
                &b.line.org,
                &b.line.account,
                b.line.occurred_on,
                b.line.entry_seq,
                &b.line.line_id,
            ))
    });

    let line_positions: BTreeMap<PrefixedUlid, (usize, usize)> = authorized_lines
        .iter()
        .enumerate()
        .map(|(i, (_, e))| (e.line.line_id.clone(), (i + 1, i / page_size + 1)))
        .collect();
    let mut line_to_pairs: BTreeMap<PrefixedUlid, Vec<PrefixedUlid>> = BTreeMap::new();
    let mut pairs = BTreeMap::new();
    for (pair_id, ((_, _, ccy, minor, _, _, _), pref)) in &seen_pairs {
        let mut source_bookmarks = Vec::new();
        for sid in &pref.source_line_ids {
            if let Some(&(position, page_number)) = line_positions.get(sid) {
                line_to_pairs
                    .entry(sid.clone())
                    .or_default()
                    .push(pair_id.clone());
                source_bookmarks.push(LineBookmark {
                    line_id: sid.clone(),
                    snapshot_id: ctx.snapshot_id.clone(),
                    policy_epoch: ctx.policy_epoch,
                    position,
                    page_number,
                });
            }
        }
        pairs.insert(
            pair_id.clone(),
            PairSummary {
                pair_id: pair_id.clone(),
                member_a: pref.member_a.clone(),
                member_b: pref.member_b.clone(),
                currency: *ccy,
                adjustment: Money::new(*minor, *ccy).map_err(|_| "ERR_QUERY_OVERFLOW")?,
                status: pref.status,
                source_line_ids: pref.source_line_ids.clone(),
                source_bookmarks,
            },
        );
    }

    let mut per_ccy: BTreeMap<CurrencyCode, Vec<GroupInputRow>> = BTreeMap::new();
    let mut per_ccy_totals: BTreeMap<CurrencyCode, (i128, i128)> = BTreeMap::new();
    for (ccy, entry) in &mgmt_rows {
        per_ccy.entry(*ccy).or_default().push((
            entry.filing_unit_id.clone(),
            entry.line.org.clone(),
            entry.line.account.clone(),
            entry.line.book,
            entry.line.bu.minor,
        ));
        let t = per_ccy_totals.entry(*ccy).or_insert((0, 0));
        t.0 =
            t.0.checked_add(i128::from(entry.line.bu.minor))
                .ok_or("ERR_QUERY_OVERFLOW")?;
    }
    for ((_, _, ccy, minor, fu, org, acc), _) in seen_pairs.values() {
        per_ccy.entry(*ccy).or_default().push((
            fu.clone(),
            org.clone(),
            acc.clone(),
            BookScope::MgmtElim,
            *minor,
        ));
        let t = per_ccy_totals.entry(*ccy).or_insert((0, 0));
        t.1 =
            t.1.checked_add(i128::from(*minor))
                .ok_or("ERR_QUERY_OVERFLOW")?;
    }

    let empty_kind = if !authorized_lines.is_empty() {
        EmptyKind::NotEmpty
    } else if saw_unauthorized {
        EmptyKind::Forbidden
    } else {
        EmptyKind::ConfirmedEmpty
    };
    let overall_complete = global_incomplete.is_none() && currency_incomplete.is_empty();
    let mut currencies = BTreeMap::new();
    let mut digest_parts: BTreeMap<String, WireMoney> = BTreeMap::new();
    for (ccy, rows) in per_ccy {
        let local_reason = currency_incomplete.get(&ccy).copied().or(global_incomplete);
        let ccy_complete = local_reason.is_none();
        let rollup_rows = build_groups(ccy, ConsolidationGrouping::Rollup, &rows, ccy_complete)?;
        let cube_rows = build_groups(ccy, ConsolidationGrouping::Cube, &rows, ccy_complete)?;
        let (pre_sum, elim_sum) = per_ccy_totals.get(&ccy).copied().unwrap_or((0, 0));
        let grand = |gs: &[CurrencyGroupRow]| {
            gs.iter()
                .find(|r| r.grp_mask == 7)
                .and_then(|r| r.consolidated_total)
        };
        let expected_consol = if ccy_complete {
            Some(
                to_money(pre_sum, ccy)?
                    .checked_add(to_money(elim_sum, ccy)?)
                    .map_err(|_| "ERR_QUERY_OVERFLOW")?,
            )
        } else {
            None
        };
        let matched = ccy_complete
            && grand(&rollup_rows) == grand(&cube_rows)
            && grand(&rollup_rows) == expected_consol;
        if matched && let Some(c) = expected_consol {
            digest_parts.insert(ccy.as_str().to_owned(), WireMoney::from(c));
        }
        currencies.insert(
            ccy,
            CurrencyReconciliation {
                currency: ccy,
                pre_elim_total: ccy_complete.then(|| to_money(pre_sum, ccy)).transpose()?,
                elim_total: ccy_complete.then(|| to_money(elim_sum, ccy)).transpose()?,
                consolidated_total: matched.then_some(expected_consol).flatten(),
                complete: matched,
                incomplete_reason: local_reason,
                rollup_rows,
                cube_rows,
                rollup_cube_matched: matched,
            },
        );
    }

    let start_idx = match after_line_id {
        Some(last_id) => {
            authorized_lines
                .iter()
                .position(|(_, e)| e.line.line_id == last_id)
                .ok_or("ERR_CURSOR_SCOPE_CHANGED")?
                + 1
        }
        None => 0,
    };
    let slice_end = (start_idx + page_size).min(authorized_lines.len());
    let has_more = slice_end < authorized_lines.len();
    let mut page_rows = Vec::with_capacity(slice_end.saturating_sub(start_idx));
    for (idx, (ccy, entry)) in authorized_lines[start_idx..slice_end].iter().enumerate() {
        let scope = DrilldownScope {
            org: entry.line.org.clone(),
            actor: ctx.actor.clone(),
            book: entry.line.book,
            account: entry.line.account.clone(),
            currency: *ccy,
            period,
        };
        let drilldown_token =
            DrilldownToken::issue(scope, ctx.watermark, &[(&entry.line, true)], &ctx.hmac_key)?;
        page_rows.push(DetailRowView {
            line_id: entry.line.line_id.clone(),
            org_id: entry.line.org.clone(),
            filing_unit_id: entry.filing_unit_id.clone(),
            account: entry.line.account.clone(),
            occurred_on: entry.line.occurred_on,
            book: entry.line.book,
            direction_id: entry.direction_id.clone(),
            amount: entry.line.bu,
            position: start_idx + idx + 1,
            linked_pair_ids: line_to_pairs
                .get(&entry.line.line_id)
                .cloned()
                .unwrap_or_default(),
            drilldown_token,
        });
    }
    let next_cursor = if has_more && let Some(last) = page_rows.last() {
        Some(sign_cursor(
            &CursorPayload {
                snapshot_id: ctx.snapshot_id.clone(),
                policy_epoch: ctx.policy_epoch,
                period_start: period.start().to_string(),
                period_end: period.end().to_string(),
                book: ctx.book.as_str().to_owned(),
                direction_ids: ctx.direction_ids.iter().cloned().collect(),
                perimeter_hash: perimeter_hash(ctx)?,
                last_line_id: last.line_id.clone(),
            },
            &ctx.hmac_key,
        )?)
    } else {
        None
    };

    let reconciliation_digest = overall_complete
        .then(|| jcs_sha256_hex(&digest_parts).map_err(|_| "ERR_CONSOL_HASH"))
        .transpose()?;
    Ok(SnapshotReconciliation {
        snapshot_id: ctx.snapshot_id.clone(),
        attempt_key: ctx.attempt_key.clone(),
        last_confirmed_version: ctx.last_confirmed_version.clone(),
        policy_epoch: ctx.policy_epoch,
        period,
        book: ctx.book,
        direction_ids: ctx.direction_ids.clone(),
        complete: overall_complete,
        restricted_scope: saw_unauthorized,
        empty_kind,
        incomplete_reason: global_incomplete
            .or_else(|| currency_incomplete.values().next().copied()),
        cursor_valid: true,
        ignored_subtotal_count,
        deduplicated_pair_count,
        explained_exclusions: explained_map.into_values().collect(),
        currencies,
        pairs,
        page_rows,
        next_cursor,
        reconciliation_digest,
    })
}

impl SnapshotReconciliation {
    /// Safe rollback path: closes all full consolidated totals while keeping authorized details.
    pub fn close_grand_total(&self) -> Self {
        let mut closed = self.clone();
        closed.complete = false;
        closed.incomplete_reason = Some(IncompleteReason::GrandTotalClosed);
        closed.reconciliation_digest = None;
        for ccy in closed.currencies.values_mut() {
            ccy.complete = false;
            ccy.pre_elim_total = None;
            ccy.elim_total = None;
            ccy.consolidated_total = None;
            ccy.rollup_cube_matched = false;
            ccy.incomplete_reason = Some(IncompleteReason::GrandTotalClosed);
            for r in ccy.rollup_rows.iter_mut().chain(ccy.cube_rows.iter_mut()) {
                r.consolidated_total = None;
            }
        }
        closed
    }

    /// Emits a `financial-action-result` v1-aligned `read_group_result` envelope with strict
    /// `WireMoney` strings (zero floats) and zero disclosure of unauthorized entities.
    pub fn to_wire_envelope(
        &self,
        org_id: &OrgId,
        actor_id: &ActorId,
        role: &str,
    ) -> Result<Value, &'static str> {
        let totals: BTreeMap<&str, Value> = self
            .currencies
            .iter()
            .map(|(ccy, rec)| {
                (
                    ccy.as_str(),
                    json!({
                        "complete": rec.complete,
                        "preElimTotal": rec.pre_elim_total.map(WireMoney::from),
                        "elimTotal": rec.elim_total.map(WireMoney::from),
                        "consolidatedTotal": rec.consolidated_total.map(WireMoney::from),
                        "rollupCubeMatched": rec.rollup_cube_matched,
                        "incompleteReason": rec.incomplete_reason,
                    }),
                )
            })
            .collect();
        let details: Vec<Value> = self
            .page_rows
            .iter()
            .map(|r| {
                json!({
                    "lineId": r.line_id,
                    "orgId": r.org_id,
                    "filingUnitId": r.filing_unit_id,
                    "account": r.account,
                    "occurredOn": r.occurred_on.to_string(),
                    "book": r.book,
                    "directionId": r.direction_id,
                    "amount": WireMoney::from(r.amount),
                    "position": r.position,
                    "linkedPairIds": r.linked_pair_ids,
                })
            })
            .collect();
        let start_str = self.period.start().to_string();
        let env = json!({
            "contractVersion": "1",
            "envelopeKind": "read_group_result",
            "orgId": org_id,
            "placement": "local_sqlite3mc",
            "role": role,
            "policyEpoch": self.policy_epoch,
            "subjectId": actor_id,
            "action": "read_group",
            "attemptKey": self.attempt_key,
            "lastConfirmedVersion": self.last_confirmed_version,
            "scope": {
                "directionIds": self.direction_ids,
                "period": &start_str[..7],
                "snapshotId": self.snapshot_id,
                "cursor": self.next_cursor,
                "cursorValid": self.cursor_valid,
                "complete": self.complete,
                "restrictedScope": self.restricted_scope,
                "emptyKind": self.empty_kind,
                "reason": self.incomplete_reason,
            },
            "ignoredSubtotalCount": self.ignored_subtotal_count,
            "deduplicatedPairCount": self.deduplicated_pair_count,
            "explainedExclusions": self.explained_exclusions,
            "currencies": totals,
            "rows": details,
            "reconciliationDigest": self.reconciliation_digest,
        });
        let _ = canonicalize_jcs_bytes(&env).map_err(|_| "ERR_JCS_ENCODE")?;
        Ok(env)
    }
}
