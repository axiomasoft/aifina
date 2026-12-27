//! Dual-DB read-only warehouse balances, lot movements, and asset-balance explain views.
//!
//! Serves `L50a` (`Z216`: `inventory.balances`, `inventory.lot.moves`) and `L34a` (`Z200`:
//! `assets.explain_balance`) identically on SQLite and PostgreSQL 19 via [`TaxStorePort`].
//! All quantities and monetary values are serialized strictly as canonical decimal strings.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde_json::{Value, json};

/// Semantic view listing warehouse stock balances by lot inside the active scope.
pub const BALANCES: &str = "inventory.balances";
/// Semantic view listing confirmed movements for a single lot (with basis gating).
pub const LOT_MOVES: &str = "inventory.lot.moves";
/// Semantic view explaining confirmed warehouse position vs separated pending outflows.
pub const ASSETS_EXPLAIN: &str = "assets.explain_balance";

type Row = BTreeMap<String, String>;

fn denied(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail)
        .with_status(403)
        .with_retryable(false)
}

fn dir_allowed(ctx: &TenantCtx, dir: Option<&str>) -> bool {
    let scope = ctx.visible_direction_ids.trim();
    if scope == "*" {
        return true;
    }
    if scope.is_empty() {
        return false;
    }
    dir.map(str::trim)
        .filter(|d| !d.is_empty())
        .is_some_and(|d| scope.split(',').any(|s| s.trim() == d))
}

fn parse_limit(filters: &Value) -> usize {
    filters
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(50)
        .clamp(1, 100) as usize
}

fn opt_str<'a>(filters: &'a Value, key: &str) -> Option<&'a str> {
    filters
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn text<'a>(row: &'a Row, key: &str) -> &'a str {
    row.get(key).map(String::as_str).unwrap_or("")
}

fn parse_i64(row: &Row, key: &str) -> Result<i64, ProblemDetails> {
    text(row, key).parse::<i64>().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.infra.corrupt_row",
            format!("invalid integer `{key}`"),
        )
        .with_status(500)
    })
}

fn label_from_cst_json(raw: &str, fallback: &str) -> String {
    if raw.is_empty() {
        return fallback.to_owned();
    }
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| {
            v.get("name")
                .or_else(|| v.get("title"))
                .or_else(|| v.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| fallback.to_owned())
}

fn money_json(minor: i64, currency: &str) -> Value {
    json!({
        "minor": minor.to_string(),
        "currency": currency,
    })
}

fn check_requested_direction(
    ctx: &TenantCtx,
    requested: Option<&str>,
) -> Result<(), ProblemDetails> {
    if let Some(dir) = requested
        && !dir_allowed(ctx, Some(dir))
    {
        return Err(denied("Requested direction is outside active scope"));
    }
    Ok(())
}

/// Lists lot-level warehouse stock balances strictly scoped by org, direction, and optional warehouse.
pub(super) async fn balances(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(tx, ctx).await?;
    let org = ctx.org_id.as_str();
    let req_dir = opt_str(filters, "directionId");
    let req_wh = opt_str(filters, "warehouseId");
    let cursor = opt_str(filters, "cursor");
    let limit = parse_limit(filters);
    check_requested_direction(ctx, req_dir)?;

    let sql = "SELECT l.id AS lot_id, l.item_id, l.item_variant_id, l.warehouse_id, l.currency, \
               CAST(l.remaining_qty_micro AS TEXT) AS remaining_qty_micro, \
               CAST(l.remaining_cost_minor AS TEXT) AS remaining_cost_minor, \
               CAST(l.orig_qty_micro AS TEXT) AS orig_qty_micro, \
               COALESCE(d.direction_id, '') AS direction_id, \
               COALESCE(wi.data_json, '') AS warehouse_json, \
               COALESCE(it.data_json, '') AS item_json \
               FROM inv_cost_lot_state l \
               LEFT JOIN inv_stock_movement m ON m.org_id = l.org_id AND m.id = l.movement_id \
               LEFT JOIN doc_header d ON d.org_id = m.org_id AND d.id = m.basis_id \
               LEFT JOIN cst_record wi ON wi.org_id = l.org_id AND wi.id = l.warehouse_id \
               LEFT JOIN cst_record it ON it.org_id = l.org_id AND it.id = l.item_variant_id \
               WHERE l.org_id = $1 \
                 AND ($2 = '' OR l.warehouse_id = $2) \
                 AND ($3 = '' OR l.id > $3) \
               ORDER BY l.id ASC";
    let rows = tx
        .rows(
            sql,
            vec![
                org.into(),
                req_wh.unwrap_or("").into(),
                cursor.unwrap_or("").into(),
            ],
        )
        .await?;

    let mut allowed_warehouses = BTreeSet::new();
    let mut items = Vec::new();
    let mut has_more = false;
    let mut next_cursor: Option<String> = None;

    for r in rows {
        let row_dir = text(&r, "direction_id");
        let row_dir_opt = (!row_dir.is_empty()).then_some(row_dir);
        if !dir_allowed(ctx, row_dir_opt) {
            continue;
        }
        if let Some(d) = req_dir
            && row_dir != d
        {
            continue;
        }
        let wh_id = text(&r, "warehouse_id").to_owned();
        allowed_warehouses.insert(wh_id.clone());
        if items.len() == limit {
            has_more = true;
            break;
        }
        let lot_id = text(&r, "lot_id").to_owned();
        let item_id = text(&r, "item_variant_id").to_owned();
        let currency = text(&r, "currency").to_owned();
        let qty = parse_i64(&r, "remaining_qty_micro")?;
        let cost = parse_i64(&r, "remaining_cost_minor")?;
        let wh_label = label_from_cst_json(text(&r, "warehouse_json"), &wh_id);
        let item_name = label_from_cst_json(text(&r, "item_json"), &item_id);
        next_cursor = Some(lot_id.clone());
        items.push(json!({
            "lotId": lot_id,
            "itemId": item_id,
            "itemName": item_name,
            "warehouseId": wh_id,
            "warehouseLabel": wh_label,
            "directionId": row_dir,
            "orgId": org,
            "qtyMicro": qty.to_string(),
            "cost": money_json(cost, &currency),
            "discrepancyQtyMicro": "0",
        }));
    }

    let complete = !has_more;
    let returned_cursor = if has_more { next_cursor } else { None };
    Ok(QueryPage {
        data: json!({
            "orgId": org,
            "directionId": req_dir.unwrap_or(""),
            "warehouseId": req_wh.unwrap_or(""),
            "canReadStock": true,
            "complete": complete,
            "permissionsVersion": format!("p{}", ctx.policy_epoch),
            "allowedWarehouses": allowed_warehouses.into_iter().collect::<Vec<_>>(),
            "items": items,
            "nextCursor": returned_cursor,
        }),
        next_cursor: returned_cursor,
    })
}

async fn load_pending_outflows(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    warehouse_id: &str,
    item_variant_id: &str,
    req_dir: Option<&str>,
    can_read_basis: bool,
) -> Result<Vec<Value>, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let sql = "SELECT p.id, p.basis_id, p.currency, \
               CAST(p.open_qty_micro AS TEXT) AS open_qty_micro, \
               CAST(p.open_provisional_minor AS TEXT) AS open_provisional_minor, \
               p.sale_economic_date, p.status, \
               COALESCE(d.direction_id, '') AS direction_id \
               FROM inv_short_position p \
               LEFT JOIN doc_header d ON d.org_id = p.org_id AND d.id = p.basis_id \
               WHERE p.org_id = $1 AND p.status = 'OPEN' \
                 AND ($2 = '' OR p.warehouse_id = $2) \
                 AND ($3 = '' OR p.item_variant_id = $3) \
               ORDER BY p.id ASC";
    let rows = tx
        .rows(
            sql,
            vec![org.into(), warehouse_id.into(), item_variant_id.into()],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let row_dir = text(&r, "direction_id");
        let row_dir_opt = (!row_dir.is_empty()).then_some(row_dir);
        if !dir_allowed(ctx, row_dir_opt) {
            continue;
        }
        if let Some(d) = req_dir
            && row_dir != d
        {
            continue;
        }
        let qty = parse_i64(&r, "open_qty_micro")?;
        let prov = parse_i64(&r, "open_provisional_minor")?;
        let currency = text(&r, "currency").to_owned();
        let basis_id = if can_read_basis {
            text(&r, "basis_id")
        } else {
            ""
        };
        out.push(json!({
            "id": text(&r, "id"),
            "basisId": basis_id,
            "qtyMicro": qty.to_string(),
            "provisionalAmount": money_json(prov, &currency),
            "economicDate": text(&r, "sale_economic_date"),
            "status": "PENDING_UNCONFIRMED",
            "confirmed": false,
        }));
    }
    Ok(out)
}

/// Loads lot header, confirmed consumption moves, totals, and basis-gated source references.
pub(super) async fn lot_moves(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(tx, ctx).await?;
    let org = ctx.org_id.as_str();
    let lot_id = opt_str(filters, "lotId").ok_or_else(|| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", "missing lotId")
            .with_status(422)
    })?;
    let req_dir = opt_str(filters, "directionId");
    let req_wh = opt_str(filters, "warehouseId");
    let cursor = opt_str(filters, "cursor");
    let limit = parse_limit(filters);
    let can_read_basis = filters
        .get("canReadSourceBasis")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    check_requested_direction(ctx, req_dir)?;

    let lot_sql = "SELECT l.id AS lot_id, l.warehouse_id, l.item_variant_id, l.currency, \
                   CAST(l.orig_qty_micro AS TEXT) AS orig_qty_micro, \
                   CAST(l.orig_cost_minor AS TEXT) AS orig_cost_minor, \
                   CAST(l.remaining_qty_micro AS TEXT) AS remaining_qty_micro, \
                   CAST(l.remaining_cost_minor AS TEXT) AS remaining_cost_minor, \
                   COALESCE(d.direction_id, '') AS direction_id \
                   FROM inv_cost_lot_state l \
                   LEFT JOIN inv_stock_movement m ON m.org_id = l.org_id AND m.id = l.movement_id \
                   LEFT JOIN doc_header d ON d.org_id = m.org_id AND d.id = m.basis_id \
                   WHERE l.org_id = $1 AND l.id = $2 \
                   LIMIT 1";
    let Some(lot) = tx
        .rows(lot_sql, vec![org.into(), lot_id.into()])
        .await?
        .pop()
    else {
        return Err(denied("Lot unavailable in active organization or scope"));
    };
    let lot_dir = text(&lot, "direction_id");
    let lot_dir_opt = (!lot_dir.is_empty()).then_some(lot_dir);
    let lot_wh = text(&lot, "warehouse_id").to_owned();
    let lot_variant = text(&lot, "item_variant_id").to_owned();
    if !dir_allowed(ctx, lot_dir_opt)
        || req_dir.is_some_and(|d| d != lot_dir)
        || req_wh.is_some_and(|w| w != lot_wh)
    {
        return Err(denied("Lot unavailable in active organization or scope"));
    }

    let currency = text(&lot, "currency").to_owned();
    let opening_qty = parse_i64(&lot, "orig_qty_micro")?;
    let opening_cost = parse_i64(&lot, "orig_cost_minor")?;
    let closing_qty = parse_i64(&lot, "remaining_qty_micro")?;
    let closing_cost = parse_i64(&lot, "remaining_cost_minor")?;

    let all_moves_sql = "SELECT c.movement_id AS move_id, m.basis_id, \
                         CAST(c.take_qty_micro AS TEXT) AS take_qty_micro, \
                         CAST(c.cost_minor AS TEXT) AS cost_minor, \
                         COALESCE(d.direction_id, '') AS direction_id, \
                         COALESCE(d.number, '') AS doc_number, \
                         COALESCE(d.status, 'POSTED') AS doc_status \
                         FROM inv_cost_consumption c \
                         JOIN inv_stock_movement m ON m.org_id = c.org_id AND m.id = c.movement_id \
                         LEFT JOIN doc_header d ON d.org_id = m.org_id AND d.id = m.basis_id \
                         WHERE c.org_id = $1 AND c.lot_id = $2 \
                         ORDER BY c.movement_id ASC";
    let all_rows = tx
        .rows(all_moves_sql, vec![org.into(), lot_id.into()])
        .await?;

    let mut total_issue_cost: i64 = 0;
    let mut visible_moves = Vec::new();
    let mut has_more = false;
    let mut next_cursor: Option<String> = None;

    for r in all_rows {
        let move_dir = text(&r, "direction_id");
        let move_dir_opt = (!move_dir.is_empty()).then_some(move_dir);
        if !move_dir.is_empty() && !dir_allowed(ctx, move_dir_opt) {
            continue;
        }
        let move_id = text(&r, "move_id").to_owned();
        let take_qty = parse_i64(&r, "take_qty_micro")?;
        let cost = parse_i64(&r, "cost_minor")?;
        let confirmed = text(&r, "doc_status") != "DRAFT";
        if confirmed {
            total_issue_cost = total_issue_cost.checked_add(cost).ok_or_else(|| {
                ProblemDetails::from_code("aifina.math.overflow", "lot issue total overflow")
                    .with_status(500)
            })?;
        }
        if let Some(cur) = cursor
            && move_id.as_str() <= cur
        {
            continue;
        }
        if visible_moves.len() == limit {
            has_more = true;
            break;
        }
        let source_doc_ref = if can_read_basis {
            let num = text(&r, "doc_number");
            if num.is_empty() {
                text(&r, "basis_id").to_owned()
            } else {
                num.to_owned()
            }
        } else {
            String::new()
        };
        let qty_delta = take_qty.checked_neg().ok_or_else(|| {
            ProblemDetails::from_code("aifina.math.overflow", "lot quantity overflow")
                .with_status(500)
        })?;
        next_cursor = Some(move_id.clone());
        visible_moves.push(json!({
            "moveId": move_id,
            "lotId": lot_id,
            "warehouseId": lot_wh,
            "directionId": lot_dir,
            "orgId": org,
            "qtyDeltaMicro": qty_delta.to_string(),
            "amount": money_json(cost, &currency),
            "confirmed": confirmed,
            "label": if confirmed { "Расход со склада" } else { "Неподтверждённое выбытие" },
            "sourceDocRef": source_doc_ref,
        }));
    }

    let pending =
        load_pending_outflows(tx, ctx, &lot_wh, &lot_variant, req_dir, can_read_basis).await?;
    let complete = !has_more;
    let returned_cursor = if has_more { next_cursor } else { None };
    Ok(QueryPage {
        data: json!({
            "orgId": org,
            "directionId": lot_dir,
            "warehouseId": lot_wh,
            "lotId": lot_id,
            "canReadStock": true,
            "canReadSourceBasis": can_read_basis,
            "complete": complete,
            "permissionsVersion": format!("p{}", ctx.policy_epoch),
            "openingQtyMicro": opening_qty.to_string(),
            "openingCost": money_json(opening_cost, &currency),
            "closingQtyMicro": closing_qty.to_string(),
            "closingCost": money_json(closing_cost, &currency),
            "totalIssueCost": money_json(total_issue_cost, &currency),
            "moves": visible_moves,
            "pendingOutflows": pending,
            "nextCursor": returned_cursor,
        }),
        next_cursor: returned_cursor,
    })
}

/// Combines confirmed warehouse positions with strictly separated pending outflows (`L34a` / `Z200`).
pub(super) async fn assets_explain(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    let bal_page = balances(tx, ctx, filters).await?;
    let org = ctx.org_id.as_str();
    let req_dir = opt_str(filters, "directionId");
    let req_wh = opt_str(filters, "warehouseId").unwrap_or("");
    let req_asset = opt_str(filters, "assetId");
    let can_read_basis = filters
        .get("canReadSourceBasis")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let asset = if let Some(asset_id) = req_asset {
        tx.rows(
            "SELECT id, asset_class, currency_code, disposed_on FROM fa_asset WHERE org_id = $1 AND id = $2 LIMIT 1",
            vec![org.into(), asset_id.into()],
        )
        .await?
        .pop()
        .map(|r| {
            json!({
                "assetId": text(&r, "id"),
                "assetClass": text(&r, "asset_class"),
                "currency": text(&r, "currency_code"),
                "disposedOn": r.get("disposed_on"),
            })
        })
    } else {
        None
    };
    let pending = load_pending_outflows(tx, ctx, req_wh, "", req_dir, can_read_basis).await?;
    let mut data = bal_page.data;
    if let Some(obj) = data.as_object_mut() {
        obj.insert("canReadSourceBasis".into(), json!(can_read_basis));
        obj.insert("asset".into(), asset.unwrap_or(Value::Null));
        obj.insert(
            "confirmedPositions".into(),
            obj.get("items").cloned().unwrap_or_else(|| json!([])),
        );
        obj.insert("pendingOutflows".into(), json!(pending));
    }
    Ok(QueryPage {
        data,
        next_cursor: bal_page.next_cursor,
    })
}
