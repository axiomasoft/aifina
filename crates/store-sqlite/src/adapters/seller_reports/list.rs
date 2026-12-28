//! Read-only, org-scoped listing of seller cabinets and settlement reports.
//!
//! Shared identically between SQLite and PostgreSQL 19 via [`TaxStorePort`].
//! All monetary amounts are returned strictly as canonical decimal strings.

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::QueryPage;
use serde_json::{Value, json};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};

use super::{Result, payout};

/// Semantic view key for listing seller cabinets and settlement reports.
pub(crate) const LIST: &str = "sellers.report.list";

type Row = BTreeMap<String, String>;

fn text<'a>(row: &'a Row, key: &str) -> &'a str {
    row.get(key).map(String::as_str).unwrap_or("")
}

fn opt_str<'a>(filters: &'a Value, key: &str) -> Option<&'a str> {
    filters
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_i64(row: &Row, key: &str) -> Result<i64> {
    text(row, key).parse::<i64>().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.infra.corrupt_row",
            format!("invalid integer `{key}`"),
        )
        .with_status(500)
    })
}

/// Lists allowed seller cabinets and paginated settlement reports for the active org.
pub(crate) async fn list(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    now: i64,
) -> Result<QueryPage> {
    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let req_cab = opt_str(filters, "cabinetId");
    let cursor = opt_str(filters, "cursor");
    let limit = filters
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(50)
        .clamp(1, 100) as usize;

    let cab_rows = db
        .rows(
            "SELECT id, profile, external_cabinet_id \
             FROM mkt_seller_account \
             WHERE org_id = $1 \
             ORDER BY id ASC",
            vec![org.into()],
        )
        .await?;
    let allowed_cabinets: Vec<Value> = cab_rows
        .iter()
        .map(|r| {
            let id = text(r, "id");
            let profile = text(r, "profile");
            let ext_id = text(r, "external_cabinet_id");
            json!({
                "id": id,
                "label": format!("{profile} ({ext_id})"),
            })
        })
        .collect();

    let report_rows = db
        .rows(
            "SELECT r.id AS aggregate_id, r.seller_cabinet_id AS cabinet_id, \
                    c.profile, c.external_cabinet_id, c.calendar_jcs, r.external_report_id, \
                    r.posting_status, r.period_start, r.period_end, r.payout_due_on, r.currency, \
                    CAST(r.bank_payout_minor AS TEXT) AS expected_minor, \
                    CAST(COALESCE((SELECT SUM(p.amount_minor) FROM mkt_payout_reconciliation p \
                        WHERE p.org_id = r.org_id AND p.report_id = r.id), 0) AS TEXT) AS settled_minor, \
                    CAST(COALESCE((SELECT COUNT(*) FROM mkt_payout_reconciliation p \
                        WHERE p.org_id = r.org_id AND p.report_id = r.id), 0) AS TEXT) AS link_count \
             FROM mkt_seller_report r \
             JOIN mkt_seller_account c ON c.org_id = r.org_id AND c.id = r.seller_cabinet_id \
             WHERE r.org_id = $1 \
               AND ($2 = '' OR r.seller_cabinet_id = $2) \
               AND ($3 = '' OR r.id > $3) \
             ORDER BY r.id ASC",
            vec![
                org.into(),
                req_cab.unwrap_or("").into(),
                cursor.unwrap_or("").into(),
            ],
        )
        .await?;

    let mut items = Vec::new();
    let mut has_more = false;
    let mut next_cursor: Option<String> = None;

    for r in report_rows {
        if items.len() == limit {
            has_more = true;
            break;
        }
        let aggregate_id = text(&r, "aggregate_id").to_owned();
        let cabinet_id = text(&r, "cabinet_id");
        let profile = text(&r, "profile");
        let ext_cab = text(&r, "external_cabinet_id");
        let expected = parse_i64(&r, "expected_minor")?;
        let settled = parse_i64(&r, "settled_minor")?;
        let link_count = parse_i64(&r, "link_count")?;
        let currency = CurrencyCode::parse(text(&r, "currency")).map_err(|_| {
            ProblemDetails::from_code("aifina.infra.corrupt_row", "invalid currency")
                .with_status(500)
        })?;
        let due_on = BusinessDate::parse(text(&r, "payout_due_on")).map_err(|_| {
            ProblemDetails::from_code("aifina.infra.corrupt_row", "invalid payout_due_on")
                .with_status(500)
        })?;
        let (payout_status, _) = payout::classify(
            WireMoney::new(expected, currency),
            settled,
            link_count,
            text(&r, "calendar_jcs"),
            due_on,
            now,
        )?;
        next_cursor = Some(aggregate_id.clone());
        items.push(json!({
            "aggregateId": aggregate_id,
            "orgId": org,
            "cabinetId": cabinet_id,
            "cabinetLabel": format!("{profile} ({ext_cab})"),
            "externalReportId": text(&r, "external_report_id"),
            "postingStatus": text(&r, "posting_status"),
            "payoutStatus": payout_status,
            "periodStart": text(&r, "period_start"),
            "periodEnd": text(&r, "period_end"),
        }));
    }

    let complete = !has_more;
    let returned_cursor = if has_more { next_cursor } else { None };
    Ok(QueryPage {
        data: json!({
            "orgId": org,
            "canRead": true,
            "canIngestStage": false,
            "canPost": false,
            "allowedCabinets": allowed_cabinets,
            "complete": complete,
            "nextCursor": returned_cursor,
            "items": items,
        }),
        next_cursor: returned_cursor,
    })
}
