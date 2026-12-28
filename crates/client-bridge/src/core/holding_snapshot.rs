//! B52b: Local snapshot-pinned `holding.consolidated` reader over SQLite3MC (`B51b`).
//!
//! Enforces:
//! - Role authorization before opening and on continuation cursor reads (zero leakage).
//! - Client contract compatibility (`action_recovery::evaluate_compatibility`); incompatible or
//!   completeness-blind consumers are rejected with `426`, never given a false total.
//! - Explicit refusal (`501 aifina.holding.perimeter_unavailable`) with supported multi-org server
//!   entry when the local standalone profile lacks a consolidation perimeter (never an empty 200).
//! - Restart-stable HMAC cursor key derived from the encrypted DB key (`dek`) via HMAC-SHA256.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use aifina_analytics::{
    consolidation_snapshot::ExcludedEntity, planner::query_cost_guard::QueryCostGuard,
};
use hmac::{Hmac, Mac};
use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ledger::domain::coa::BookScope;
use aifina_ports::cqrs::QueryRequest;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use aifina_store_sqlite::{
    adapters::holding_snapshot::{
        ConsolidatedSnapshotQuery, DEFAULT_MAX_SCAN_ROWS, query_consolidated_snapshot_in_tx,
    },
    rusqlite::Connection,
    standalone_db_opener::SqliteLifecycleHost,
};

use super::action_recovery;

#[cfg(test)]
#[path = "holding_snapshot_tests.rs"]
mod tests;

/// View key exposed through `query_metadata` for B51b/B52b local consolidation reads.
pub(crate) const VIEW_KEY: &str = "holding.consolidated";
/// Envelope view key matching `ResponseShape::Page`.
pub(crate) const PAGE_VIEW_KEY: &str = "holding.consolidated#page";
/// Supported server endpoint suggested when standalone profile lacks a group perimeter.
pub(crate) const SUPPORTED_SERVER_ENTRY: &str = "POST /api/v1/reports/holding/consolidated";
const PERIMETER_UNAVAILABLE_HINT: &str = "standalone profile does not provide a holding consolidation perimeter; use supported multi-org entry POST /api/v1/reports/holding/consolidated with conf:holding_vgo";
const MISSING_COMPLETENESS_HINT: &str = "upgrade client to support completeness envelope (contractVersion 1) before reading consolidated totals";
const MULTICURRENCY_HINT: &str = "client does not support multi-currency consolidated envelopes; upgrade or query a single-currency scope";
const NEW_SNAPSHOT_HINT: &str =
    "stop reading this stream and request a new snapshot with current authorization";

const ALLOWED_HOLDING_ROLES: &[&str] = &[
    "standalone_owner",
    "owner",
    "cfo",
    "chief_accountant",
    "external_auditor",
];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HoldingSnapshotFilter {
    posting_period: String,
    #[serde(default)]
    virtual_org_id: Option<String>,
    #[serde(default)]
    book: Option<String>,
    #[serde(default)]
    direction_ids: Option<Vec<String>>,
    #[serde(default)]
    authorized_org_ids: Option<Vec<String>>,
    #[serde(default)]
    excluded_entities: Vec<ExcludedEntity>,
    #[serde(default)]
    subtotal_entry_ids: Vec<String>,
    #[serde(default)]
    unknown_currency_line_ids: Vec<String>,
    #[serde(default)]
    snapshot_id: Option<String>,
    #[serde(default)]
    attempt_key: Option<String>,
    #[serde(default)]
    last_confirmed_version: Option<String>,
    #[serde(default)]
    expected_policy_epoch: Option<u64>,
    #[serde(default)]
    watermark: Option<u64>,
    #[serde(default)]
    page_size: Option<u32>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    client_version: Option<String>,
    #[serde(default)]
    supports_completeness: Option<bool>,
    #[serde(default)]
    supports_multi_currency: Option<bool>,
    #[serde(default)]
    force_incomplete_read: Option<bool>,
    #[serde(default)]
    unconfirmed_route: Option<bool>,
    #[serde(default)]
    max_scan_rows: Option<usize>,
    #[serde(default)]
    account_codes: Option<Vec<String>>,
}

fn bad_req(code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(422)
}

fn authorize_holding_read(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ALLOWED_HOLDING_ROLES
        .iter()
        .any(|role| *role == ctx.active_role_id)
    {
        return Ok(());
    }
    Err(ProblemDetails::from_code(
        "aifina.auth.permission_denied",
        format!(
            "role '{}' is not authorized to read holding consolidation",
            ctx.active_role_id
        ),
    )
    .with_status(403))
}

fn derive_cursor_hmac_key(dek: &[u8; 32]) -> Result<[u8; 32], ProblemDetails> {
    let mut mac = Hmac::<Sha256>::new_from_slice(dek)
        .map_err(|e| bad_req("aifina.holding.hmac_key_error", e))?;
    mac.update(b"aifina.holding.cursor.v1");
    let out = mac.finalize().into_bytes();
    let mut key = [0u8; 32];
    key.copy_from_slice(&out);
    Ok(key)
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
            "caller has no visible directions for holding consolidation",
        )
        .with_status(403));
    }
    let Some(req_dirs) = requested else {
        return Ok(ctx_dirs);
    };
    if ctx_dirs.contains("*") {
        return Ok(req_dirs
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect());
    }
    let mut out = BTreeSet::new();
    for dir in req_dirs.iter().map(String::as_str).map(str::trim) {
        if dir == "*" || !ctx_dirs.contains(dir) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "requested direction exceeds caller scope",
            )
            .with_status(403));
        }
        out.insert(dir.to_owned());
    }
    Ok(out)
}

fn parse_ulid_set(raw: &[String], label: &str) -> Result<BTreeSet<PrefixedUlid>, ProblemDetails> {
    raw.iter()
        .map(|s| {
            s.parse::<PrefixedUlid>()
                .map_err(|e| bad_req("aifina.holding.invalid_request", format!("{label}: {e}")))
        })
        .collect()
}

fn ensure_perimeter_available(
    conn: &Connection,
    virtual_org_id: &OrgId,
) -> Result<BTreeSet<OrgId>, ProblemDetails> {
    let table_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='grp_perimeter')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                .with_status(500)
        })?;
    if !table_exists {
        return Err(ProblemDetails::from_code(
            "aifina.holding.perimeter_unavailable",
            "local schema does not contain grp_perimeter",
        )
        .with_status(501)
        .with_hint(PERIMETER_UNAVAILABLE_HINT));
    }
    let mut stmt = conn
        .prepare("SELECT member_org_id FROM grp_perimeter WHERE org_id = ?1")
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                .with_status(500)
        })?;
    let rows = stmt
        .query_map([virtual_org_id.as_str()], |r| r.get::<_, String>(0))
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                .with_status(500)
        })?;
    let mut members = BTreeSet::new();
    for row in rows {
        let raw = row.map_err(|e| {
            ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                .with_status(500)
        })?;
        let org = raw
            .parse::<OrgId>()
            .map_err(|e| bad_req("aifina.holding.invalid_request", e))?;
        members.insert(org);
    }
    if members.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.holding.perimeter_unavailable",
            format!(
                "no consolidation perimeter configured for org '{}'",
                virtual_org_id
            ),
        )
        .with_status(501)
        .with_hint(PERIMETER_UNAVAILABLE_HINT));
    }
    Ok(members)
}

fn bound_authorized_orgs(
    ctx: &TenantCtx,
    virtual_org_id: &OrgId,
    perimeter_members: &BTreeSet<OrgId>,
    requested: Option<&BTreeSet<OrgId>>,
) -> Result<Option<BTreeSet<OrgId>>, ProblemDetails> {
    let is_group_root = ctx.org_id == *virtual_org_id;
    if !is_group_root && !perimeter_members.contains(&ctx.org_id) {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "caller org is not part of the requested consolidation perimeter",
        )
        .with_status(403));
    }
    let Some(req_orgs) = requested else {
        if is_group_root {
            return Ok(None);
        }
        return Ok(Some(BTreeSet::from([ctx.org_id.clone()])));
    };
    let mut allowed = BTreeSet::new();
    if is_group_root {
        allowed.insert(virtual_org_id.clone());
        allowed.extend(perimeter_members.iter().cloned());
    } else {
        allowed.insert(ctx.org_id.clone());
    }
    for org in req_orgs {
        if !allowed.contains(org) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "requested authorizedOrgIds exceeds caller perimeter scope",
            )
            .with_status(403));
        }
    }
    Ok(Some(req_orgs.clone()))
}

/// Reads a B51b snapshot-pinned `holding.consolidated` page inside a single SQLite read tx.
pub(crate) async fn read_holding_consolidated(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    raw_filters: &str,
    dek: &[u8; 32],
) -> Result<String, ProblemDetails> {
    let filter: HoldingSnapshotFilter = serde_json::from_str(raw_filters)
        .map_err(|e| bad_req("aifina.holding.invalid_request", e))?;
    if filter.supports_completeness == Some(false) {
        return Err(ProblemDetails::from_code(
            "aifina.holding.client_missing_completeness",
            "legacy consumer cannot process completeness and scope flags",
        )
        .with_status(426)
        .with_hint(MISSING_COMPLETENESS_HINT));
    }
    let explicit_version = filter
        .client_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(client_version) = explicit_version {
        let compat = action_recovery::evaluate_compatibility(client_version);
        if !compat.write_allowed {
            let prompt = compat
                .action_prompt
                .unwrap_or("use supported client entry for contract v1");
            return Err(ProblemDetails::from_code(
                "aifina.contract.incompatible_version",
                format!(
                    "clientVersion '{client_version}' is not permitted for {VIEW_KEY} (mode={})",
                    compat.mode
                ),
            )
            .with_status(426)
            .with_hint(format!("{prompt}; supportedEntry={SUPPORTED_SERVER_ENTRY}")));
        }
    } else if filter.supports_completeness != Some(true) {
        return Err(ProblemDetails::from_code(
            "aifina.holding.client_missing_completeness",
            format!("{VIEW_KEY} requires clientVersion '1'/'1.0' or supportsCompleteness: true"),
        )
        .with_status(426)
        .with_hint(MISSING_COMPLETENESS_HINT));
    }

    authorize_holding_read(ctx)?;

    if let Some(expected_epoch) = filter.expected_policy_epoch
        && expected_epoch != ctx.policy_epoch
    {
        return Err(ProblemDetails::from_code(
            "ERR_CURSOR_EPOCH_CHANGED",
            format!(
                "expected policyEpoch {expected_epoch} != active {}",
                ctx.policy_epoch
            ),
        )
        .with_status(409)
        .with_hint(NEW_SNAPSHOT_HINT));
    }
    if matches!(filter.cursor.as_deref(), Some("")) {
        return Err(bad_req(
            "ERR_CURSOR_EMPTY",
            "continuation cursor must not be empty",
        ));
    }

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
        .as_deref()
        .map(|list| {
            list.iter()
                .map(|s| {
                    s.parse::<OrgId>()
                        .map_err(|e| bad_req("aifina.holding.invalid_request", e))
                })
                .collect::<Result<BTreeSet<_>, _>>()
        })
        .transpose()?;
    let subtotal_entry_ids = parse_ulid_set(&filter.subtotal_entry_ids, "subtotalEntryIds")?;
    let unknown_currency_line_ids =
        parse_ulid_set(&filter.unknown_currency_line_ids, "unknownCurrencyLineIds")?;
    let hmac_key = derive_cursor_hmac_key(dek)?;
    let page_size = filter.page_size.unwrap_or(100).clamp(1, 500);
    let snapshot_id = filter
        .snapshot_id
        .unwrap_or_else(|| format!("snap_{}_{}", virtual_org_id, filter.posting_period));
    let attempt_key = filter
        .attempt_key
        .unwrap_or_else(|| format!("local_read_{}", filter.posting_period));
    let unconfirmed_route = filter.unconfirmed_route.unwrap_or(false);
    let supports_multi_currency = filter.supports_multi_currency;
    let query = ConsolidatedSnapshotQuery {
        virtual_org_id: virtual_org_id.clone(),
        book,
        posting_period: filter.posting_period.clone(),
        actor_id: ctx.actor_id.clone(),
        policy_epoch: ctx.policy_epoch,
        direction_ids,
        authorized_org_ids,
        org_directions: BTreeMap::new(),
        excluded_entities: filter.excluded_entities,
        subtotal_entry_ids,
        snapshot_id,
        attempt_key,
        last_confirmed_version: filter.last_confirmed_version,
        watermark: filter.watermark.unwrap_or(u64::MAX),
        hmac_key,
        max_scan_rows: filter.max_scan_rows.unwrap_or(DEFAULT_MAX_SCAN_ROWS),
        force_incomplete_read: filter.force_incomplete_read.unwrap_or(false),
        unknown_currency_line_ids,
        pair_source_lines: BTreeMap::new(),
        account_codes: filter
            .account_codes
            .map(|list| list.into_iter().collect::<BTreeSet<_>>()),
    };
    let req = QueryRequest {
        view_key: VIEW_KEY.into(),
        filters: json!({"period": period_bounds(&filter.posting_period)?}),
        cursor: filter.cursor,
        limit: page_size,
    };
    let guard = QueryCostGuard {
        max_scan_rows: 50_000,
        max_cells: 100_000,
    };
    let role = ctx.active_role_id.clone();
    let actor = ctx.actor_id.clone();
    let caller_ctx = ctx.clone();

    let mut reconciliation = host
        .with_tenant_reader(ctx, super::write_problem, move |conn, _| {
            let members = ensure_perimeter_available(conn, &virtual_org_id)?;
            let mut bounded_query = query;
            bounded_query.authorized_org_ids = bound_authorized_orgs(
                &caller_ctx,
                &virtual_org_id,
                &members,
                bounded_query.authorized_org_ids.as_ref(),
            )?;
            query_consolidated_snapshot_in_tx(conn, &bounded_query, &req, &guard)
        })
        .await?;

    if supports_multi_currency == Some(false) && reconciliation.currencies.len() > 1 {
        return Err(ProblemDetails::from_code(
            "aifina.holding.multicurrency_unsupported",
            format!(
                "result contains {} currencies but consumer opted out",
                reconciliation.currencies.len()
            ),
        )
        .with_status(426)
        .with_hint(MULTICURRENCY_HINT));
    }
    if unconfirmed_route {
        reconciliation = reconciliation.close_grand_total();
    }
    let mut env = reconciliation
        .to_wire_envelope(&query_org_fallback(ctx), &actor, &role)
        .map_err(|e| bad_req("aifina.holding.encode_failed", e))?;
    if let Some(obj) = env.as_object_mut() {
        obj.insert(
            "supportedServerEntry".into(),
            Value::String(SUPPORTED_SERVER_ENTRY.to_owned()),
        );
        let pairs_json: BTreeMap<&str, Value> = reconciliation
            .pairs
            .iter()
            .map(|(id, p)| {
                (
                    id.as_str(),
                    json!({
                        "pairId": p.pair_id,
                        "memberA": p.member_a,
                        "memberB": p.member_b,
                        "currency": p.currency.as_str(),
                        "adjustment": aifina_core::WireMoney::from(p.adjustment),
                        "status": p.status,
                        "sourceBookmarks": p.source_bookmarks,
                    }),
                )
            })
            .collect();
        obj.insert("pairs".into(), json!(pairs_json));
        if !reconciliation.complete {
            obj.insert("hint".into(), json!(NEW_SNAPSHOT_HINT));
        }
    }
    canonicalize_jcs_string(&env).map_err(|e| bad_req("aifina.holding.encode_failed", e))
}

fn query_org_fallback(ctx: &TenantCtx) -> OrgId {
    ctx.org_id.clone()
}

fn period_bounds(ym: &str) -> Result<Value, ProblemDetails> {
    let first = format!("{ym}-01")
        .parse::<jiff::civil::Date>()
        .map_err(|_| {
            bad_req(
                "aifina.holding.invalid_request",
                format!("postingPeriod must be YYYY-MM (got '{ym}')"),
            )
        })?;
    let last = first
        .with()
        .day(first.days_in_month())
        .build()
        .map_err(|e| bad_req("aifina.holding.invalid_request", e))?;
    Ok(json!({"start": first.to_string(), "end": last.to_string()}))
}
