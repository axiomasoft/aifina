//! Deal-scoped read-only F1 invoice grid window (`C18b`) and form preview (`C18c`).
//!
//! Both handlers execute strictly through `SemanticQuery`, depend on zero `session_id` or
//! `FormSession` draft state, and never emit commands or accounting side effects.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use aifina_bridges::sibling::{
    deal::{
        ALLOWED_GRID_FILTER_KEYS, ALLOWED_GRID_SORT_FIELDS, ALLOWED_INVOICE_FIELDS, CursorScopeV1,
        F1_CONTRACT_VERSION, InvoiceGridWindowV1, InvoiceRowV1, decode_grid_cursor_v1,
        encode_grid_cursor_v1, grid_filter_sort_digest, invalid, snapshot_stale,
    },
    uuid_v7,
};
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::QueryPage;
use aifina_tax::{adapters::storage::failure, ports::TaxStorePort};
use serde_json::Value;

use super::deals_v1::{
    compute_snapshot, get_v1, load_snapshot_rows, parse_limit, require_binding_versions,
};

const SCOPE_PREVIEW_KEYS: &[&str] = &[
    "dealUuid",
    "orgId",
    "role",
    "snapshot",
    "invoiceId",
    "revision",
    "version",
];

fn normalize_request_filters(filters: &Value) -> Value {
    let Some(req) = filters.get("request").and_then(Value::as_object) else {
        return filters.clone();
    };
    let mut merged = req.clone();
    for key in ["mappingVersion", "assignmentEpoch"] {
        if let Some(val) = filters.get(key) {
            merged.insert(key.to_owned(), val.clone());
        }
    }
    Value::Object(merged)
}

fn parse_grid_filter(filters: &Value) -> Result<BTreeMap<String, String>, ProblemDetails> {
    let mut out = BTreeMap::new();
    let Some(raw) = filters.get("filter") else {
        return Ok(out);
    };
    if raw.is_null() {
        return Ok(out);
    }
    let obj = raw
        .as_object()
        .ok_or_else(|| invalid("grid filter must be a JSON object"))?;
    for (k, v) in obj {
        if !ALLOWED_GRID_FILTER_KEYS.contains(&k.as_str()) {
            return Err(invalid(format!("grid filter field '{k}' is not allowed")));
        }
        if v.is_null() {
            continue;
        }
        let s = v
            .as_str()
            .ok_or_else(|| invalid(format!("grid filter '{k}' must be a string or null")))?;
        if s.len() > 128 || s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(invalid(format!("invalid grid filter value for '{k}'")));
        }
        out.insert(k.clone(), s.to_owned());
    }
    Ok(out)
}

fn parse_grid_sort(filters: &Value) -> Result<(String, String), ProblemDetails> {
    let Some(raw) = filters.get("sort") else {
        return Ok(("date".to_owned(), "asc".to_owned()));
    };
    if raw.is_null() {
        return Ok(("date".to_owned(), "asc".to_owned()));
    }
    let obj = raw
        .as_object()
        .ok_or_else(|| invalid("grid sort must be a JSON object with field and dir"))?;
    if obj.len() != 2 {
        return Err(invalid("grid sort must contain exactly field and dir"));
    }
    let field = obj
        .get("field")
        .and_then(Value::as_str)
        .filter(|f| ALLOWED_GRID_SORT_FIELDS.contains(f))
        .ok_or_else(|| invalid("grid sort field is not allowed"))?;
    let dir = obj
        .get("dir")
        .and_then(Value::as_str)
        .filter(|d| matches!(*d, "asc" | "desc"))
        .ok_or_else(|| invalid("grid sort dir must be 'asc' or 'desc'"))?;
    Ok((field.to_owned(), dir.to_owned()))
}

fn row_matches_filter(row: &InvoiceRowV1, filter: &BTreeMap<String, String>) -> bool {
    for (k, v) in filter {
        let ok = match k.as_str() {
            "status" => row.status == *v,
            "number" => row.number == *v,
            "dateFrom" => row.date.as_str() >= v.as_str(),
            "dateTo" => row.date.as_str() <= v.as_str(),
            "currency" => row.currency.as_str() == v.as_str(),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn compare_rows(a: &InvoiceRowV1, b: &InvoiceRowV1, field: &str, dir: &str) -> Ordering {
    let primary = match field {
        "number" => a.number.cmp(&b.number),
        "totalGross" => a.total_gross.minor.cmp(&b.total_gross.minor),
        "paid" => a.paid.minor.cmp(&b.paid.minor),
        "balance" => a.balance.minor.cmp(&b.balance.minor),
        "status" => a.status.cmp(&b.status),
        _ => a.date.cmp(&b.date),
    };
    let directed = if dir == "desc" {
        primary.reverse()
    } else {
        primary
    };
    // Stable composite tie-break on invoiceId ascending prevents duplicates or skips across pages.
    directed.then_with(|| a.invoice_id.as_str().cmp(b.invoice_id.as_str()))
}

fn parse_preview_fields(filters: &Value) -> Result<Option<Vec<String>>, ProblemDetails> {
    let Some(raw) = filters.get("fields") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let arr = raw
        .as_array()
        .ok_or_else(|| invalid("fields must be an array of allowlisted invoice field names"))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let name = item
            .as_str()
            .filter(|s| ALLOWED_INVOICE_FIELDS.contains(s))
            .ok_or_else(|| invalid("preview requested a forbidden or unknown field"))?;
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    Ok(Some(out))
}

/// Snapshot-bound, deal-scoped read-only window over visible F1 v1 invoice rows (`<= 50`).
pub async fn grid_window_v1(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    let normalized = normalize_request_filters(filters);
    let deal = super::deals::uuid(&normalized)?;
    super::deals::require_deal(db, ctx, &deal, now).await?;
    let limit = parse_limit(&normalized)?;
    let (mapping_version, assignment_epoch) = require_binding_versions(&normalized)?;
    let filter_map = parse_grid_filter(&normalized)?;
    let (sort_field, sort_dir) = parse_grid_sort(&normalized)?;
    let external_system = super::external_system();

    let snapshot = compute_snapshot(
        db,
        ctx,
        &deal,
        now,
        mapping_version,
        assignment_epoch,
        &external_system,
    )
    .await?;
    if let Some(expected_snap) = normalized.get("snapshot").and_then(Value::as_str)
        && !expected_snap.is_empty()
        && expected_snap != snapshot
    {
        return Err(snapshot_stale("deal snapshot changed; reload window"));
    }

    let filter_jcs = canonicalize_jcs_string(&filter_map).map_err(failure)?;
    let query_hash = grid_filter_sort_digest(&filter_jcs, &sort_field, &sort_dir);
    let scope = CursorScopeV1 {
        org_id: ctx.org_id.as_str(),
        deal_uuid: &deal,
        role: ctx.active_role_id.as_str(),
        direction_scope: ctx.visible_direction_ids.as_str(),
        external_system: &external_system,
        policy_epoch: ctx.policy_epoch,
        mapping_version,
        assignment_epoch,
        limit,
        snapshot: &snapshot,
    };
    let cursor = normalized
        .get("cursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|tok| decode_grid_cursor_v1(tok, &scope, &query_hash))
        .transpose()?;

    let mut all_rows: Vec<InvoiceRowV1> = load_snapshot_rows(db, ctx, &deal, now, &external_system)
        .await?
        .into_iter()
        .filter(|r| row_matches_filter(r, &filter_map))
        .collect();
    all_rows.sort_by(|a, b| compare_rows(a, b, &sort_field, &sort_dir));

    let start = if let Some(last_id) = cursor {
        let pos = all_rows
            .iter()
            .position(|r| r.invoice_id == last_id)
            .ok_or_else(|| snapshot_stale("cursor row no longer present in snapshot"))?;
        pos + 1
    } else {
        0
    };
    let limit_usize = usize::try_from(limit).unwrap_or(50);
    let slice: Vec<InvoiceRowV1> = all_rows
        .iter()
        .skip(start)
        .take(limit_usize)
        .cloned()
        .collect();
    let more = start + slice.len() < all_rows.len();
    let next_cursor = slice
        .last()
        .filter(|_| more)
        .map(|r| encode_grid_cursor_v1(&scope, &query_hash, &r.invoice_id));

    let data = InvoiceGridWindowV1 {
        deal_uuid: uuid_v7(&deal)?,
        org_id: ctx.org_id.clone(),
        role: ctx.active_role_id.clone(),
        snapshot,
        version: F1_CONTRACT_VERSION.to_owned(),
        rows: slice,
        next_cursor: next_cursor.clone(),
    };
    Ok(QueryPage {
        data: serde_json::to_value(data).map_err(failure)?,
        next_cursor,
    })
}

/// Snapshot-bound read-only preview of one deal-linked invoice without touching `FormSession`.
pub async fn form_preview_v1(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    let normalized = normalize_request_filters(filters);
    let requested_fields = parse_preview_fields(&normalized)?;
    let mut page = get_v1(db, ctx, &normalized, now).await?;
    if let Some(fields) = requested_fields
        && let Value::Object(map) = page.data
    {
        let mut projected = serde_json::Map::new();
        for (k, v) in map {
            if SCOPE_PREVIEW_KEYS.contains(&k.as_str()) || fields.iter().any(|f| f == &k) {
                projected.insert(k, v);
            }
        }
        page.data = Value::Object(projected);
    }
    Ok(page)
}
