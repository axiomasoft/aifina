//! Snapshot-pinned multi-currency consolidation detail reader over SQLite `STRICT`.
//!
//! Reads `grp_perimeter`, sealed `fin_journal_entry` / `fin_journal_line` / `fin_account_version`,
//! `grp_vgo_elimination`, and `grp_intercompany_pair` inside a single SQLite read transaction and
//! delegates aggregation, subtotal exclusion, pair deduplication, `ROLLUP`/`CUBE` cross-checking,
//! HMAC continuation cursors, and anti-leakage suppression to
//! [`aifina_analytics::consolidation_snapshot::evaluate_snapshot_page`].

use std::collections::{BTreeMap, BTreeSet};

use aifina_analytics::{
    consolidation::PerimeterMember,
    consolidation_snapshot::{
        ConsolidationEntry, DetailLevel, EliminationPairRef, EliminationPairStatus, ExcludedEntity,
        SnapshotContext, SnapshotReconciliation, evaluate_snapshot_page,
    },
    planner::query_cost_guard::QueryCostGuard,
    reports::ReportLine,
};
use aifina_core::{
    AccountId, ActorId, BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails,
    TaxId,
};
use aifina_ledger::domain::coa::{AccountKind, BookScope, LegSide};
use aifina_ports::cqrs::QueryRequest;
use rusqlite::{Connection, params};

use super::holding::ERR_HOLDING_STORE;

/// Default hard row scan cap marking truncated reads as incomplete rather than silently summing.
pub const DEFAULT_MAX_SCAN_ROWS: usize = 10_000;

/// Parameters scoping one snapshot-pinned `holding.consolidated` SQLite read.
#[derive(Debug, Clone)]
pub struct ConsolidatedSnapshotQuery {
    /// Virtual elimination/consolidation root organization (`grp_perimeter.org_id`).
    pub virtual_org_id: OrgId,
    /// Reporting book requested by the caller (normally `BookScope::Mgmt`).
    pub book: BookScope,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Caller actor ID bound into cursors and drill-down tokens.
    pub actor_id: ActorId,
    /// Authorization policy version (`policy_epoch`).
    pub policy_epoch: u64,
    /// Authorized direction codes (`"*"` for all directions).
    pub direction_ids: BTreeSet<String>,
    /// Optional explicit set of authorized member orgs (`None` means all perimeter orgs visible).
    pub authorized_org_ids: Option<BTreeSet<OrgId>>,
    /// Optional mapping from member org ID to business direction code (defaults to member org ID).
    pub org_directions: BTreeMap<OrgId, String>,
    /// Documented, authorized entity exclusions (e.g. company `C` outside perimeter).
    pub excluded_entities: Vec<ExcludedEntity>,
    /// Entry IDs known to be pre-aggregated subtotals (ignored during aggregation).
    pub subtotal_entry_ids: BTreeSet<PrefixedUlid>,
    /// Immutable snapshot identifier pinned across pages.
    pub snapshot_id: String,
    /// Unique read/reconciliation attempt key.
    pub attempt_key: String,
    /// Previously confirmed version identifier for mismatch reporting.
    pub last_confirmed_version: Option<String>,
    /// Journal watermark pinned by the caller.
    pub watermark: u64,
    /// HMAC secret authenticating continuation cursors and drill-down tokens.
    pub hmac_key: [u8; 32],
    /// Maximum number of raw rows fetched before marking `read_complete = false`.
    pub max_scan_rows: usize,
    /// Optional override forcing `read_complete = false` (e.g. interrupted upstream stream).
    pub force_incomplete_read: bool,
    /// Optional line IDs whose source currency is treated as missing/unknown (`None`, never `RUB`).
    pub unknown_currency_line_ids: BTreeSet<PrefixedUlid>,
    /// Optional map of elimination pair IDs to contributing detail line IDs for return bookmarks.
    pub pair_source_lines: BTreeMap<PrefixedUlid, Vec<PrefixedUlid>>,
    /// Optional filter restricting the read to specific account codes (`fin_account_version.code`).
    pub account_codes: Option<BTreeSet<String>>,
}

fn require_tx(c: &Connection) -> Result<(), ProblemDetails> {
    if c.is_autocommit() {
        return Err(ProblemDetails::from_code(
            ERR_HOLDING_STORE,
            "active read transaction required",
        )
        .with_status(500));
    }
    Ok(())
}

fn err_422(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(ERR_HOLDING_STORE, e.to_string()).with_status(422)
}

fn map_analytics_err(code: &'static str) -> ProblemDetails {
    let status = match code {
        "ERR_CURSOR_EPOCH_CHANGED" | "ERR_CURSOR_SCOPE_CHANGED" => 409,
        _ => 422,
    };
    ProblemDetails::from_code(code, code).with_status(status)
}

fn parse_account_kind(raw: &str) -> AccountKind {
    match raw {
        "active" => AccountKind::Active,
        "passive" => AccountKind::Passive,
        "suspense" => AccountKind::Suspense,
        "off_balance" => AccountKind::OffBalance,
        _ => AccountKind::ActivePassive,
    }
}

fn parse_pair_status(raw: Option<&str>) -> EliminationPairStatus {
    match raw {
        Some(
            "MATCHED_EXACT"
            | "MATCHED_ASYMMETRIC_NON_RECOVERABLE_TAX"
            | "MATCHED_PARTIAL_TAX_CREDIT",
        ) => EliminationPairStatus::Confirmed,
        Some("UNRESOLVED_DIFF") => EliminationPairStatus::Disputed,
        Some("TIMING_CASH_TRANSIT" | "TIMING_GOODS_TRANSIT") => EliminationPairStatus::Unconfirmed,
        _ => EliminationPairStatus::Broken,
    }
}

fn load_perimeter(
    c: &Connection,
    virt_org: &OrgId,
) -> Result<(Vec<PerimeterMember>, BTreeMap<OrgId, TaxId>), ProblemDetails> {
    let mut stmt = c
        .prepare(
            "SELECT member_org_id, root_filing_unit_id, parent_filing_unit_id, is_elimination_entity \
             FROM grp_perimeter WHERE org_id = ?1 ORDER BY member_org_id ASC",
        )
        .map_err(err_422)?;
    let rows = stmt
        .query_map([virt_org.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(err_422)?;
    let mut members = Vec::new();
    let mut units = BTreeMap::new();
    for row in rows {
        let (mem_s, root_s, parent_s, is_el) = row.map_err(err_422)?;
        let org_id: OrgId = mem_s.parse().map_err(err_422)?;
        let filing_unit_id: TaxId = root_s.parse().map_err(err_422)?;
        let parent_filing_unit_id: Option<TaxId> =
            parent_s.map(|s| s.parse()).transpose().map_err(err_422)?;
        units.insert(org_id.clone(), filing_unit_id.clone());
        members.push(PerimeterMember {
            org_id,
            filing_unit_id,
            parent_filing_unit_id,
            is_elimination_entity: is_el != 0,
        });
    }
    Ok((members, units))
}

struct RawDetailRow {
    entry_id: String,
    line_id: String,
    member_org_id: String,
    book_code: String,
    occurred_on: String,
    line_no: i64,
    account_id: String,
    account_code: String,
    account_kind: String,
    side: String,
    base_amount_minor: i64,
    line_currency: String,
    functional_currency: String,
    pair_id: Option<String>,
    seller_org_id: Option<String>,
    buyer_org_id: Option<String>,
    match_status: Option<String>,
}

/// Evaluates `holding.consolidated` inside an active SQLite read transaction so perimeter,
/// sealed journal lines, elimination snapshots, and ICMR statuses share one snapshot.
pub fn query_consolidated_snapshot_in_tx(
    c: &Connection,
    q: &ConsolidatedSnapshotQuery,
    request: &QueryRequest,
    guard: &QueryCostGuard,
) -> Result<SnapshotReconciliation, ProblemDetails> {
    require_tx(c)?;
    let (perimeter, member_units) = load_perimeter(c, &q.virtual_org_id)?;
    let cap = q.max_scan_rows.saturating_add(1);
    let mut stmt = c
        .prepare(
            "SELECT e.id, l.id, e.org_id, e.book_code, e.occurred_on, l.line_no, \
                    v.account_id, v.code, v.account_kind, l.side, l.base_amount_minor, l.currency, \
                    e.functional_currency, g.ic_pair_id, ip.seller_org_id, ip.buyer_org_id, \
                    ip.match_status \
             FROM grp_perimeter p \
             JOIN fin_journal_entry e ON e.org_id = p.member_org_id \
               AND e.book_code = (CASE WHEN p.is_elimination_entity = 1 THEN 'MGMT_ELIM' ELSE 'MGMT' END) \
             JOIN fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id \
             JOIN fin_journal_line l ON l.org_id = e.org_id AND l.entry_id = e.id \
             JOIN fin_account_version v ON v.org_id = l.org_id AND v.id = l.account_version_id \
             LEFT JOIN grp_vgo_elimination g ON g.org_id = p.org_id AND g.eliminated_entry_id = e.id \
             LEFT JOIN grp_intercompany_pair ip ON ip.org_id = g.org_id AND ip.id = g.ic_pair_id \
             WHERE p.org_id = ?1 AND e.posting_period = ?2 \
             ORDER BY e.book_code ASC, e.occurred_on ASC, e.id ASC, l.line_no ASC \
             LIMIT ?3",
        )
        .map_err(err_422)?;
    let raw_rows = stmt
        .query_map(
            params![
                q.virtual_org_id.as_str(),
                q.posting_period.as_str(),
                i64::try_from(cap).map_err(err_422)?
            ],
            |r| {
                Ok(RawDetailRow {
                    entry_id: r.get(0)?,
                    line_id: r.get(1)?,
                    member_org_id: r.get(2)?,
                    book_code: r.get(3)?,
                    occurred_on: r.get(4)?,
                    line_no: r.get(5)?,
                    account_id: r.get(6)?,
                    account_code: r.get(7)?,
                    account_kind: r.get(8)?,
                    side: r.get(9)?,
                    base_amount_minor: r.get(10)?,
                    line_currency: r.get(11)?,
                    functional_currency: r.get(12)?,
                    pair_id: r.get(13)?,
                    seller_org_id: r.get(14)?,
                    buyer_org_id: r.get(15)?,
                    match_status: r.get(16)?,
                })
            },
        )
        .map_err(err_422)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err_422)?;

    let truncated = raw_rows.len() > q.max_scan_rows;
    let take_len = raw_rows.len().min(q.max_scan_rows);
    let mut entries = Vec::with_capacity(take_len);
    let mut emitted_seq = 0u64;
    for row in raw_rows.into_iter().take(take_len) {
        if q.account_codes
            .as_ref()
            .is_some_and(|codes| !codes.contains(&row.account_code))
        {
            continue;
        }
        emitted_seq = emitted_seq
            .checked_add(1)
            .ok_or_else(|| err_422("row sequence overflow"))?;
        let seq = emitted_seq;
        let entry_id = PrefixedUlid::parse(&row.entry_id).map_err(err_422)?;
        let line_id = PrefixedUlid::parse(&row.line_id).map_err(err_422)?;
        let org_id: OrgId = row.member_org_id.parse().map_err(err_422)?;
        let filing_unit_id = member_units
            .get(&org_id)
            .cloned()
            .ok_or_else(|| err_422("missing filing unit for perimeter member"))?;
        let book = if row.book_code == "MGMT_ELIM" {
            BookScope::MgmtElim
        } else {
            BookScope::Mgmt
        };
        let occurred_on = BusinessDate::parse(&row.occurred_on).map_err(err_422)?;
        let account: AccountId = row.account_id.parse().map_err(err_422)?;
        let side = if row.side == "credit" {
            LegSide::Credit
        } else {
            LegSide::Debit
        };
        let signed_minor = if side == LegSide::Credit {
            row.base_amount_minor
                .checked_neg()
                .ok_or_else(|| err_422("amount overflow"))?
        } else {
            row.base_amount_minor
        };
        let parsed_ccy = (!q.unknown_currency_line_ids.contains(&line_id)
            && row.line_currency == row.functional_currency)
            .then(|| CurrencyCode::parse(&row.line_currency).ok())
            .flatten();
        let money_ccy = parsed_ccy.unwrap_or(CurrencyCode::RUB);
        let bu = Money::new(signed_minor, money_ccy).map_err(err_422)?;
        let zero = Money::zero(money_ccy);
        let elimination_pair = if book == BookScope::MgmtElim {
            match (&row.pair_id, &row.seller_org_id, &row.buyer_org_id) {
                (Some(pid), Some(seller), Some(buyer)) => {
                    let pair_id = PrefixedUlid::parse(pid).map_err(err_422)?;
                    let source_line_ids = q
                        .pair_source_lines
                        .get(&pair_id)
                        .cloned()
                        .unwrap_or_default();
                    Some(EliminationPairRef {
                        pair_id,
                        member_a: seller.parse().map_err(err_422)?,
                        member_b: buyer.parse().map_err(err_422)?,
                        status: parse_pair_status(row.match_status.as_deref()),
                        source_line_ids,
                    })
                }
                _ => None,
            }
        } else {
            None
        };
        let authorized = q
            .authorized_org_ids
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&org_id));
        let direction_id = q
            .org_directions
            .get(&org_id)
            .cloned()
            .unwrap_or_else(|| org_id.to_string());
        let level = if q.subtotal_entry_ids.contains(&entry_id) {
            DetailLevel::Subtotal
        } else {
            DetailLevel::Detail
        };
        let entry_seq = u64::try_from(row.line_no.max(1)).map_err(err_422)?;
        entries.push(ConsolidationEntry {
            filing_unit_id,
            direction_id,
            line: ReportLine {
                org: org_id,
                book,
                committed_seq: seq,
                occurred_on,
                entry_seq,
                line_id,
                account,
                kind: parse_account_kind(&row.account_kind),
                side,
                party: None,
                contract: None,
                bu,
                nu: zero,
                pr: zero,
                vr: zero,
                transaction: bu,
                quantity: None,
            },
            currency: parsed_ccy,
            level,
            elimination_pair,
            authorized,
        });
    }

    let snap_ctx = SnapshotContext {
        org_id: q.virtual_org_id.clone(),
        book: q.book,
        direction_ids: q.direction_ids.clone(),
        perimeter,
        excluded_entities: q.excluded_entities.clone(),
        policy_epoch: q.policy_epoch,
        snapshot_id: q.snapshot_id.clone(),
        attempt_key: q.attempt_key.clone(),
        last_confirmed_version: q.last_confirmed_version.clone(),
        actor: q.actor_id.clone(),
        watermark: q.watermark,
        hmac_key: q.hmac_key,
        read_complete: !truncated && !q.force_incomplete_read,
    };
    evaluate_snapshot_page(request, guard, &snap_ctx, &entries).map_err(map_analytics_err)
}

/// Opens a deferred SQLite read snapshot if needed and delegates to [`query_consolidated_snapshot_in_tx`].
pub fn query_consolidated_snapshot(
    c: &Connection,
    q: &ConsolidatedSnapshotQuery,
    request: &QueryRequest,
    guard: &QueryCostGuard,
) -> Result<SnapshotReconciliation, ProblemDetails> {
    if !c.is_autocommit() {
        return query_consolidated_snapshot_in_tx(c, q, request, guard);
    }
    c.execute_batch("BEGIN").map_err(err_422)?;
    let res = query_consolidated_snapshot_in_tx(c, q, request, guard);
    let _ = c.execute_batch("COMMIT");
    res
}

#[cfg(test)]
#[path = "holding_snapshot_tests.rs"]
mod tests;
