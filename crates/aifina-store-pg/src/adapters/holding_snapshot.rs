//! Snapshot-pinned multi-currency consolidation detail reader over PostgreSQL 19 `FORCE RLS`.
//!
//! Executes inside a single `REPEATABLE READ READ ONLY` [`TenantTx`] so `grp_perimeter`,
//! `grp_vgo_elimination`, `grp_intercompany_pair`, virtual-org `MGMT_ELIM` entries, and each
//! authorized same-tenant member org's sealed `MGMT` rows share one MVCC snapshot
//! (`pg_current_snapshot()`). Revoked member orgs are never switched into or queried.
//! Aggregation, subtotal exclusion, pair deduplication, `ROLLUP`/`CUBE` (`grp_mask`)
//! cross-checking, HMAC continuation cursors, and anti-leakage suppression are delegated to
//! [`aifina_analytics::consolidation_snapshot::evaluate_snapshot_page`].

use std::collections::{BTreeMap, BTreeSet};

use aifina_analytics::{
    consolidation::PerimeterMember,
    consolidation_snapshot::{
        ConsolidationEntry, DetailLevel, EliminationPairRef, EliminationPairStatus, EmptyKind,
        ExcludedEntity, IncompleteReason, SnapshotContext, SnapshotReconciliation,
        evaluate_snapshot_page,
    },
    planner::query_cost_guard::QueryCostGuard,
    reports::ReportLine,
};
use aifina_core::{
    AccountId, ActorId, BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails,
    TaxId,
};
use aifina_ledger::domain::coa::{AccountKind, BookScope, LegSide};
use aifina_org::tenancy_hierarchy::OrgKind;
use aifina_ports::cqrs::QueryRequest;
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::{PgStoreError, TenantPrologueCtx, TenantTx, begin_read_tx};

#[path = "holding_snapshot_query.rs"]
mod query;
pub use query::VIEW_KEY;
pub(crate) use query::execute_semantic_query;

/// Error code for PostgreSQL holding consolidation snapshot failures.
pub const ERR_HOLDING_SNAPSHOT_PG: &str = "aifina.holding.snapshot_pg";
/// Error code returned when the virtual elimination org is not visible under RLS.
pub const ERR_VIRTUAL_ORG_NOT_VISIBLE: &str = "ERR_VIRTUAL_ORG_NOT_VISIBLE";
/// Error code returned when the MVCC snapshot changes mid-read.
pub const ERR_SNAPSHOT_CHANGED: &str = "ERR_SNAPSHOT_CHANGED";
/// Default hard row scan cap marking truncated reads as incomplete rather than silently summing.
pub const DEFAULT_MAX_SCAN_ROWS: usize = 10_000;

/// Parameters scoping one snapshot-pinned `holding.consolidated` PostgreSQL 19 read.
#[derive(Debug, Clone)]
pub struct PgConsolidatedSnapshotQuery {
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

/// PostgreSQL 19 snapshot-pinned consolidation outcome with MVCC snapshot metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgConsolidatedSnapshot {
    /// PG `pg_current_snapshot()::TEXT` verified unchanged across all reads in the transaction.
    pub snapshot_txid: String,
    /// Confirmed visibility of `virtual_org_id` (`org_kind = 'VIRTUAL_ELIMINATION'`) under RLS.
    pub virtual_org_visible: bool,
    /// Full reconciliation envelope produced by [`evaluate_snapshot_page`].
    pub reconciliation: SnapshotReconciliation,
}

impl PgConsolidatedSnapshot {
    /// Emits a `financial-action-result` v1 wire envelope stamped with `placement = "postgres_pg19"`.
    pub fn to_wire_envelope(
        &self,
        org_id: &OrgId,
        actor_id: &ActorId,
        role: &str,
    ) -> Result<Value, &'static str> {
        let mut env = self
            .reconciliation
            .to_wire_envelope(org_id, actor_id, role)?;
        if let Some(obj) = env.as_object_mut() {
            obj.insert("placement".into(), Value::String("postgres_pg19".into()));
            obj.insert(
                "pgSnapshotTxid".into(),
                Value::String(self.snapshot_txid.clone()),
            );
        }
        Ok(env)
    }

    /// Safe rollback path closing all grand totals while keeping authorized details.
    pub fn close_grand_total(&self) -> Self {
        Self {
            snapshot_txid: self.snapshot_txid.clone(),
            virtual_org_visible: self.virtual_org_visible,
            reconciliation: self.reconciliation.close_grand_total(),
        }
    }
}

fn pg_err(e: impl ToString) -> ProblemDetails {
    PgStoreError::Backend(e.to_string()).to_problem_details()
}

fn err_422(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(ERR_HOLDING_SNAPSHOT_PG, e.to_string()).with_status(422)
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

const ORG_LINES_SQL: &str = "\
SELECT e.id, l.id, e.org_id, e.book_code, e.occurred_on, l.line_no, \
       v.account_id, v.code, v.account_kind, l.side, l.base_amount_minor, l.currency, \
       e.functional_currency, g.ic_pair_id, ip.seller_org_id, ip.buyer_org_id, \
       ip.match_status \
FROM public.fin_journal_entry e \
JOIN public.fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id \
JOIN public.fin_journal_line l ON l.org_id = e.org_id AND l.entry_id = e.id \
JOIN public.fin_account_version v ON v.org_id = l.org_id AND v.id = l.account_version_id \
LEFT JOIN public.grp_vgo_elimination g ON g.org_id = e.org_id AND g.eliminated_entry_id = e.id \
LEFT JOIN public.grp_intercompany_pair ip ON ip.org_id = g.org_id AND ip.id = g.ic_pair_id \
WHERE e.org_id = $1 AND e.book_code = $2 AND e.posting_period = $3 \
ORDER BY e.occurred_on ASC, e.id ASC, l.line_no ASC \
LIMIT $4";

async fn require_repeatable_read_tx(tx: &mut TenantTx<'_>) -> Result<(), ProblemDetails> {
    let (iso, ro): (String, String) = sqlx::query_as(
        "SELECT current_setting('transaction_isolation'), current_setting('transaction_read_only')",
    )
    .fetch_one(tx.conn())
    .await
    .map_err(pg_err)?;
    if iso != "repeatable read" || ro != "on" {
        return Err(ProblemDetails::from_code(
            ERR_HOLDING_SNAPSHOT_PG,
            format!("repeatable read read-only transaction required (got iso={iso}, ro={ro})"),
        )
        .with_status(500));
    }
    Ok(())
}

async fn set_org_guc(tx: &mut TenantTx<'_>, org_id: &str) -> Result<(), ProblemDetails> {
    sqlx::query("SELECT set_config('axioma.org_id', $1, true)")
        .bind(org_id)
        .execute(tx.conn())
        .await
        .map_err(pg_err)?;
    Ok(())
}

async fn fetch_org_rows(
    tx: &mut TenantTx<'_>,
    org_id: &OrgId,
    book_code: &str,
    posting_period: &str,
    limit: usize,
) -> Result<Vec<RawDetailRow>, ProblemDetails> {
    let rows = sqlx::query(ORG_LINES_SQL)
        .bind(org_id.as_str())
        .bind(book_code)
        .bind(posting_period)
        .bind(i64::try_from(limit).map_err(err_422)?)
        .fetch_all(tx.conn())
        .await
        .map_err(pg_err)?;
    rows.into_iter()
        .map(|r| {
            Ok(RawDetailRow {
                entry_id: r.try_get(0).map_err(pg_err)?,
                line_id: r.try_get(1).map_err(pg_err)?,
                member_org_id: r.try_get(2).map_err(pg_err)?,
                book_code: r.try_get(3).map_err(pg_err)?,
                occurred_on: r.try_get(4).map_err(pg_err)?,
                line_no: r.try_get(5).map_err(pg_err)?,
                account_id: r.try_get(6).map_err(pg_err)?,
                account_code: r.try_get(7).map_err(pg_err)?,
                account_kind: r.try_get(8).map_err(pg_err)?,
                side: r.try_get(9).map_err(pg_err)?,
                base_amount_minor: r.try_get(10).map_err(pg_err)?,
                line_currency: r.try_get(11).map_err(pg_err)?,
                functional_currency: r.try_get(12).map_err(pg_err)?,
                pair_id: r.try_get(13).map_err(pg_err)?,
                seller_org_id: r.try_get(14).map_err(pg_err)?,
                buyer_org_id: r.try_get(15).map_err(pg_err)?,
                match_status: r.try_get(16).map_err(pg_err)?,
            })
        })
        .collect()
}

fn is_elim_row_allowed(
    row: &RawDetailRow,
    revoked_orgs: &BTreeSet<OrgId>,
    authorized_org_ids: Option<&BTreeSet<OrgId>>,
) -> bool {
    if row.book_code != "MGMT_ELIM" {
        return true;
    }
    if revoked_orgs.is_empty() && authorized_org_ids.is_none() {
        return true;
    }
    match (&row.seller_org_id, &row.buyer_org_id) {
        (Some(seller), Some(buyer)) => {
            let Ok(s) = seller.parse::<OrgId>() else {
                return false;
            };
            let Ok(b) = buyer.parse::<OrgId>() else {
                return false;
            };
            if revoked_orgs.contains(&s) || revoked_orgs.contains(&b) {
                return false;
            }
            authorized_org_ids.is_none_or(|allowed| allowed.contains(&s) && allowed.contains(&b))
        }
        // Under partial revocation, drop unlinked/broken MGMT_ELIM rows so hidden amounts cannot leak.
        _ => revoked_orgs.is_empty(),
    }
}

/// Suppresses totals, pairs, and digest whenever perimeter members were revoked and never read.
fn suppress_revoked_members(recon: &mut SnapshotReconciliation, revoked_orgs: &BTreeSet<OrgId>) {
    recon.complete = false;
    recon.restricted_scope = true;
    recon
        .incomplete_reason
        .get_or_insert(IncompleteReason::PermissionRevoked);
    recon.reconciliation_digest = None;
    if recon.page_rows.is_empty() && recon.empty_kind == EmptyKind::ConfirmedEmpty {
        recon.empty_kind = EmptyKind::Forbidden;
    }
    let hidden_pairs: BTreeSet<PrefixedUlid> = recon
        .pairs
        .iter()
        .filter(|(_, p)| revoked_orgs.contains(&p.member_a) || revoked_orgs.contains(&p.member_b))
        .map(|(id, _)| id.clone())
        .collect();
    for pid in &hidden_pairs {
        recon.pairs.remove(pid);
    }
    for row in &mut recon.page_rows {
        row.linked_pair_ids
            .retain(|pid| !hidden_pairs.contains(pid));
    }
    for rec in recon.currencies.values_mut() {
        rec.complete = false;
        rec.pre_elim_total = None;
        rec.elim_total = None;
        rec.consolidated_total = None;
        rec.rollup_cube_matched = false;
        rec.incomplete_reason
            .get_or_insert(IncompleteReason::PermissionRevoked);
        for g in rec.rollup_rows.iter_mut().chain(rec.cube_rows.iter_mut()) {
            g.consolidated_total = None;
        }
    }
}

fn to_consolidation_entry(
    row: RawDetailRow,
    seq: u64,
    member_units: &BTreeMap<OrgId, TaxId>,
    q: &PgConsolidatedSnapshotQuery,
) -> Result<ConsolidationEntry, ProblemDetails> {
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
    Ok(ConsolidationEntry {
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
        authorized: true,
    })
}

/// Evaluates `holding.consolidated` inside an active `REPEATABLE READ READ ONLY` [`TenantTx`].
///
/// The transaction must enter scoped to `q.virtual_org_id` and always exits scoped back to
/// `q.virtual_org_id`. Unauthorized member orgs are never switched into or read.
pub async fn query_consolidated_snapshot_in_tx(
    tx: &mut TenantTx<'_>,
    q: &PgConsolidatedSnapshotQuery,
    request: &QueryRequest,
    guard: &QueryCostGuard,
) -> Result<PgConsolidatedSnapshot, ProblemDetails> {
    require_repeatable_read_tx(tx).await?;
    let (snapshot_start, bound_org, bound_tenant): (String, Option<String>, Option<String>) =
        sqlx::query_as(
            "SELECT pg_current_snapshot()::TEXT, axioma.current_org_id(), axioma.current_tenant_id()",
        )
        .fetch_one(tx.conn())
        .await
        .map_err(pg_err)?;
    if bound_org.as_deref() != Some(q.virtual_org_id.as_str()) {
        return Err(ProblemDetails::from_code(
            ERR_VIRTUAL_ORG_NOT_VISIBLE,
            "transaction must be scoped to virtual elimination organization",
        )
        .with_status(403));
    }
    let tenant_id = bound_tenant.ok_or_else(|| {
        ProblemDetails::from_code(ERR_VIRTUAL_ORG_NOT_VISIBLE, "missing tenant context")
            .with_status(403)
    })?;
    let virt_kind: Option<String> = sqlx::query_scalar(
        "SELECT org_kind FROM public.core_organization WHERE id = $1 AND tenant_account_id = $2",
    )
    .bind(q.virtual_org_id.as_str())
    .bind(&tenant_id)
    .fetch_optional(tx.conn())
    .await
    .map_err(pg_err)?;
    if virt_kind.as_deref() != Some(OrgKind::VirtualElimination.as_sql_str()) {
        return Err(ProblemDetails::from_code(
            ERR_VIRTUAL_ORG_NOT_VISIBLE,
            "virtual elimination organization not visible under RLS",
        )
        .with_status(403));
    }

    let perim_rows: Vec<(String, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT member_org_id, root_filing_unit_id, parent_filing_unit_id, is_elimination_entity \
         FROM public.grp_perimeter WHERE org_id = $1 ORDER BY member_org_id ASC",
    )
    .bind(q.virtual_org_id.as_str())
    .fetch_all(tx.conn())
    .await
    .map_err(pg_err)?;
    let mut perimeter = Vec::with_capacity(perim_rows.len());
    let mut member_units = BTreeMap::new();
    for (mem_s, root_s, parent_s, is_elim) in perim_rows {
        let org_id: OrgId = mem_s.parse().map_err(err_422)?;
        let filing_unit_id: TaxId = root_s.parse().map_err(err_422)?;
        let parent_filing_unit_id: Option<TaxId> =
            parent_s.map(|s| s.parse()).transpose().map_err(err_422)?;
        member_units.insert(org_id.clone(), filing_unit_id.clone());
        perimeter.push(PerimeterMember {
            org_id,
            filing_unit_id,
            parent_filing_unit_id,
            is_elimination_entity: is_elim,
        });
    }

    let mut raw_rows = Vec::new();
    let mut truncated = false;
    let mut revoked_orgs = BTreeSet::new();

    for member in &perimeter {
        let remaining = q.max_scan_rows.saturating_sub(raw_rows.len());
        if remaining == 0 && !truncated {
            truncated = true;
        }
        let authorized = q
            .authorized_org_ids
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&member.org_id));
        if !authorized && !member.is_elimination_entity {
            revoked_orgs.insert(member.org_id.clone());
            continue;
        }
        if truncated {
            continue;
        }
        let fetch_limit = remaining.saturating_add(1);
        let chunk = if member.is_elimination_entity {
            fetch_org_rows(
                tx,
                &member.org_id,
                "MGMT_ELIM",
                &q.posting_period,
                fetch_limit,
            )
            .await?
        } else {
            set_org_guc(tx, member.org_id.as_str()).await?;
            let same_tenant: Result<bool, ProblemDetails> = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM public.core_organization WHERE id = $1 AND tenant_account_id = $2)",
            )
            .bind(member.org_id.as_str())
            .bind(&tenant_id)
            .fetch_one(tx.conn())
            .await
            .map_err(pg_err);
            let res = match same_tenant {
                Ok(true) => {
                    fetch_org_rows(tx, &member.org_id, "MGMT", &q.posting_period, fetch_limit).await
                }
                Ok(false) => {
                    revoked_orgs.insert(member.org_id.clone());
                    Ok(Vec::new())
                }
                Err(e) => Err(e),
            };
            set_org_guc(tx, q.virtual_org_id.as_str()).await?;
            res?
        };
        if chunk.len() > remaining {
            truncated = true;
            raw_rows.extend(chunk.into_iter().take(remaining));
        } else {
            raw_rows.extend(chunk);
        }
    }

    let snapshot_end: String = sqlx::query_scalar("SELECT pg_current_snapshot()::TEXT")
        .fetch_one(tx.conn())
        .await
        .map_err(pg_err)?;
    if snapshot_end != snapshot_start {
        return Err(ProblemDetails::from_code(
            ERR_SNAPSHOT_CHANGED,
            "snapshot changed while reading consolidation perimeter",
        )
        .with_status(409));
    }

    let mut entries = Vec::with_capacity(raw_rows.len());
    let mut emitted_seq = 0u64;
    for row in raw_rows {
        if !is_elim_row_allowed(&row, &revoked_orgs, q.authorized_org_ids.as_ref()) {
            continue;
        }
        if q.account_codes
            .as_ref()
            .is_some_and(|codes| !codes.contains(&row.account_code))
        {
            continue;
        }
        emitted_seq = emitted_seq
            .checked_add(1)
            .ok_or_else(|| err_422("row sequence overflow"))?;
        entries.push(to_consolidation_entry(row, emitted_seq, &member_units, q)?);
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
    let mut reconciliation =
        evaluate_snapshot_page(request, guard, &snap_ctx, &entries).map_err(map_analytics_err)?;
    if !revoked_orgs.is_empty() {
        suppress_revoked_members(&mut reconciliation, &revoked_orgs);
    }
    let mut seen_excl: BTreeSet<OrgId> = reconciliation
        .explained_exclusions
        .iter()
        .map(|e| e.org_id.clone())
        .collect();
    for ex in &q.excluded_entities {
        if !revoked_orgs.contains(&ex.org_id) && seen_excl.insert(ex.org_id.clone()) {
            reconciliation.explained_exclusions.push(ex.clone());
        }
    }
    Ok(PgConsolidatedSnapshot {
        snapshot_txid: snapshot_start,
        virtual_org_visible: true,
        reconciliation,
    })
}

/// Opens a `REPEATABLE READ READ ONLY` [`TenantTx`] scoped to `q.virtual_org_id` and delegates
/// to [`query_consolidated_snapshot_in_tx`].
pub async fn query_consolidated_snapshot(
    pool: &PgPool,
    prologue: &TenantPrologueCtx,
    q: &PgConsolidatedSnapshotQuery,
    request: &QueryRequest,
    guard: &QueryCostGuard,
) -> Result<PgConsolidatedSnapshot, ProblemDetails> {
    let mut tx = begin_read_tx(pool, prologue)
        .await
        .map_err(|e| e.to_problem_details())?;
    let res = query_consolidated_snapshot_in_tx(&mut tx, q, request, guard).await;
    let _ = tx.rollback().await;
    res
}
