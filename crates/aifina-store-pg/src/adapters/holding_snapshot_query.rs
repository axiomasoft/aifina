//! `SemanticQuery` adapter bridging `holding.consolidated` [`QueryRequest`] filters to
//! [`query_consolidated_snapshot_in_tx`] inside a `REPEATABLE READ READ ONLY` `TenantTx`.

use std::collections::{BTreeMap, BTreeSet};

use aifina_analytics::{
    consolidation_snapshot::ExcludedEntity, planner::query_cost_guard::QueryCostGuard,
};
use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::{QueryPage, QueryRequest};
use jiff::civil::Date;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{PgStoreError, PlacementRouter};

use super::{
    DEFAULT_MAX_SCAN_ROWS, PgConsolidatedSnapshotQuery, query_consolidated_snapshot_in_tx,
};

/// Canonical `SemanticQuery` view key for snapshot-pinned holding consolidation reads.
pub const VIEW_KEY: &str = "holding.consolidated";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeriodFilter {
    start: String,
    end: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HoldingSnapshotFilter {
    #[serde(default)]
    posting_period: Option<String>,
    #[serde(default)]
    period: Option<PeriodFilter>,
    #[serde(default)]
    virtual_org_id: Option<String>,
    #[serde(default)]
    book: Option<String>,
    #[serde(default)]
    direction_ids: Option<Vec<String>>,
    #[serde(default)]
    authorized_org_ids: Option<Vec<String>>,
    #[serde(default)]
    org_directions: BTreeMap<String, String>,
    #[serde(default)]
    excluded_entities: Vec<ExcludedEntity>,
    #[serde(default)]
    subtotal_entry_ids: Vec<String>,
    #[serde(default)]
    unknown_currency_line_ids: Vec<String>,
    #[serde(default)]
    pair_source_lines: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    account_codes: Option<Vec<String>>,
    #[serde(default)]
    snapshot_id: Option<String>,
    #[serde(default)]
    attempt_key: Option<String>,
    #[serde(default)]
    last_confirmed_version: Option<String>,
    #[serde(default)]
    watermark: Option<u64>,
    #[serde(default)]
    max_scan_rows: Option<usize>,
    #[serde(default)]
    force_incomplete_read: Option<bool>,
    #[serde(default)]
    min_wal_lsn: Option<String>,
}

fn bad_req(code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(422)
}

fn resolve_period(
    filter: &HoldingSnapshotFilter,
) -> Result<(String, String, String), ProblemDetails> {
    if let Some(p) = &filter.period {
        let posting = filter
            .posting_period
            .clone()
            .or_else(|| (p.start.len() >= 7).then(|| p.start[..7].to_owned()))
            .ok_or_else(|| bad_req("ERR_QUERY_PERIOD_SCOPE_REQUIRED", "invalid period start"))?;
        return Ok((posting, p.start.clone(), p.end.clone()));
    }
    let posting = filter.posting_period.as_deref().ok_or_else(|| {
        bad_req(
            "ERR_QUERY_PERIOD_SCOPE_REQUIRED",
            "holding.consolidated requires postingPeriod or period",
        )
    })?;
    let (year_s, month_s) = posting.split_once('-').ok_or_else(|| {
        bad_req(
            "ERR_QUERY_PERIOD_SCOPE_REQUIRED",
            "postingPeriod must be YYYY-MM",
        )
    })?;
    if year_s.len() != 4 || month_s.len() != 2 {
        return Err(bad_req(
            "ERR_QUERY_PERIOD_SCOPE_REQUIRED",
            "postingPeriod must be YYYY-MM",
        ));
    }
    let year: i16 = year_s.parse().map_err(|_| {
        bad_req(
            "ERR_QUERY_PERIOD_SCOPE_REQUIRED",
            "invalid postingPeriod year",
        )
    })?;
    let month: i8 = month_s.parse().map_err(|_| {
        bad_req(
            "ERR_QUERY_PERIOD_SCOPE_REQUIRED",
            "invalid postingPeriod month",
        )
    })?;
    let first = Date::new(year, month, 1).map_err(|e| {
        bad_req(
            "ERR_QUERY_PERIOD_SCOPE_REQUIRED",
            format!("invalid postingPeriod: {e}"),
        )
    })?;
    let last_day = first.days_in_month();
    Ok((
        posting.to_owned(),
        format!("{year:04}-{month:02}-01"),
        format!("{year:04}-{month:02}-{last_day:02}"),
    ))
}

fn parse_book(raw: Option<&str>) -> Result<BookScope, ProblemDetails> {
    match raw.unwrap_or("MGMT") {
        "MGMT" => Ok(BookScope::Mgmt),
        other => Err(bad_req(
            "aifina.holding.invalid_request",
            format!("unsupported consolidation book '{other}'"),
        )),
    }
}

fn intersect_directions(
    ctx: &TenantCtx,
    requested: Option<&[String]>,
) -> Result<BTreeSet<String>, ProblemDetails> {
    let ctx_dirs: BTreeSet<String> = ctx
        .visible_direction_ids
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if ctx_dirs.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "caller has no visible directions for holding.consolidated",
        )
        .with_status(403));
    }
    let Some(req) = requested else {
        return Ok(ctx_dirs);
    };
    let req_set: BTreeSet<String> = req
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if req_set.is_empty() {
        return Ok(ctx_dirs);
    }
    if ctx_dirs.contains("*") {
        return Ok(req_set);
    }
    if req_set.contains("*") {
        return Ok(ctx_dirs);
    }
    let inter: BTreeSet<String> = ctx_dirs.intersection(&req_set).cloned().collect();
    if inter.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "requested directions are outside caller visibility",
        )
        .with_status(403));
    }
    Ok(inter)
}

fn parse_ulids(raw: Vec<String>) -> Result<BTreeSet<PrefixedUlid>, ProblemDetails> {
    raw.into_iter()
        .map(|s| PrefixedUlid::parse(&s).map_err(|e| bad_req("aifina.holding.invalid_request", e)))
        .collect()
}

fn build_snapshot_query(
    ctx: &TenantCtx,
    query: &QueryRequest,
    hmac_key: [u8; 32],
) -> Result<(PgConsolidatedSnapshotQuery, QueryRequest, Option<String>), ProblemDetails> {
    let filter: HoldingSnapshotFilter = serde_json::from_value(query.filters.clone())
        .map_err(|e| bad_req("aifina.holding.invalid_request", e))?;
    let (posting_period, start, end) = resolve_period(&filter)?;
    let virtual_org_id = match filter.virtual_org_id.as_deref() {
        Some(raw) => raw
            .parse::<OrgId>()
            .map_err(|e| bad_req("aifina.holding.invalid_request", e))?,
        None => ctx.org_id.clone(),
    };
    let book = parse_book(filter.book.as_deref())?;
    let direction_ids = intersect_directions(ctx, filter.direction_ids.as_deref())?;
    let authorized_org_ids = filter
        .authorized_org_ids
        .map(|ids| {
            ids.into_iter()
                .map(|raw| {
                    raw.parse::<OrgId>()
                        .map_err(|e| bad_req("aifina.holding.invalid_request", e))
                })
                .collect::<Result<BTreeSet<OrgId>, ProblemDetails>>()
        })
        .transpose()?;
    let org_directions = filter
        .org_directions
        .into_iter()
        .map(|(k, v)| {
            let org = k
                .parse::<OrgId>()
                .map_err(|e| bad_req("aifina.holding.invalid_request", e))?;
            Ok((org, v))
        })
        .collect::<Result<BTreeMap<OrgId, String>, ProblemDetails>>()?;
    let subtotal_entry_ids = parse_ulids(filter.subtotal_entry_ids)?;
    let unknown_currency_line_ids = parse_ulids(filter.unknown_currency_line_ids)?;
    let pair_source_lines = filter
        .pair_source_lines
        .into_iter()
        .map(|(k, vs)| {
            let pair_id = PrefixedUlid::parse(&k)
                .map_err(|e| bad_req("aifina.holding.invalid_request", e))?;
            let line_ids = vs
                .into_iter()
                .map(|s| {
                    PrefixedUlid::parse(&s)
                        .map_err(|e| bad_req("aifina.holding.invalid_request", e))
                })
                .collect::<Result<Vec<_>, ProblemDetails>>()?;
            Ok((pair_id, line_ids))
        })
        .collect::<Result<BTreeMap<PrefixedUlid, Vec<PrefixedUlid>>, ProblemDetails>>()?;
    let account_codes = filter
        .account_codes
        .map(|codes| codes.into_iter().collect::<BTreeSet<String>>());
    let snapshot_id = filter
        .snapshot_id
        .unwrap_or_else(|| format!("snp_{posting_period}"));
    let attempt_key = filter
        .attempt_key
        .unwrap_or_else(|| format!("read_{posting_period}"));
    let max_scan_rows = filter
        .max_scan_rows
        .unwrap_or(DEFAULT_MAX_SCAN_ROWS)
        .clamp(1, DEFAULT_MAX_SCAN_ROWS);
    let min_wal_lsn = filter.min_wal_lsn;

    let snap_query = PgConsolidatedSnapshotQuery {
        virtual_org_id,
        book,
        posting_period,
        actor_id: ctx.actor_id.clone(),
        policy_epoch: ctx.policy_epoch,
        direction_ids,
        authorized_org_ids,
        org_directions,
        excluded_entities: filter.excluded_entities,
        subtotal_entry_ids,
        snapshot_id,
        attempt_key,
        last_confirmed_version: filter.last_confirmed_version,
        watermark: filter
            .watermark
            .unwrap_or_else(|| u64::try_from(max_scan_rows).unwrap_or(10_000).max(1)),
        hmac_key,
        max_scan_rows,
        force_incomplete_read: filter.force_incomplete_read.unwrap_or(false),
        unknown_currency_line_ids,
        pair_source_lines,
        account_codes,
    };
    let page_req = QueryRequest {
        view_key: query.view_key.clone(),
        filters: json!({"period": {"start": start, "end": end}}),
        cursor: query.cursor.clone(),
        limit: query.limit,
    };
    Ok((snap_query, page_req, min_wal_lsn))
}

/// Executes `holding.consolidated` through [`PlacementRouter::execute_consistent_read`]
/// (`BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY`) and returns a `read_group_result` page.
pub(crate) async fn execute_semantic_query(
    router: &PlacementRouter,
    ctx: &TenantCtx,
    query: QueryRequest,
    wait_timeout_ms: u32,
    hmac_key: [u8; 32],
) -> Result<QueryPage, ProblemDetails> {
    let (snap_query, page_req, explicit_lsn) = build_snapshot_query(ctx, &query, hmac_key)?;
    let max_scan = u64::try_from(snap_query.max_scan_rows).unwrap_or(10_000);
    let guard = QueryCostGuard {
        max_scan_rows: max_scan.max(10_000),
        max_cells: max_scan.saturating_mul(8).max(50_000),
    };
    let (snap, _target) = router
        .execute_consistent_read(
            ctx,
            ctx.visible_direction_ids.as_str(),
            ctx.read_sensitive,
            explicit_lsn.as_deref(),
            wait_timeout_ms,
            move |tx| {
                Box::pin(async move {
                    query_consolidated_snapshot_in_tx(tx, &snap_query, &page_req, &guard)
                        .await
                        .map_err(PgStoreError::Metadata)
                })
            },
        )
        .await
        .map_err(|e| e.to_problem_details())?;

    let data: Value = snap
        .to_wire_envelope(&ctx.org_id, &ctx.actor_id, &ctx.active_role_id)
        .map_err(|code| ProblemDetails::from_code(code, code).with_status(500))?;
    Ok(QueryPage {
        data,
        next_cursor: snap.reconciliation.next_cursor,
    })
}
