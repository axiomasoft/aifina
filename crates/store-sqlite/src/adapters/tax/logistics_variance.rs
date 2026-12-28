//! Direction-scoped Z188 logistics variance source query (`analytics.logistics_variance.rows`).
//!
//! Shared across SQLite and PostgreSQL via [`TaxStorePort`].
//! Enforces strict server-side row-level filtering by `ctx.visible_direction_ids` using bound
//! SQL parameters so rows from hidden directions are never returned, summed, or leaked.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use serde_json::{Value, json};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};

/// Canonical `SemanticQuery` view key for server-sourced logistics variance period rows.
pub const VIEW: &str = "analytics.logistics_variance.rows";

/// Required ability protecting [`VIEW`].
pub const ABILITY: &str = "report.mgmt.read";

fn invalid(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", msg).with_status(422)
}

fn parse_allowed_directions(raw: &str) -> Result<Option<Vec<String>>, ProblemDetails> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "Caller has no visible directions for logistics variance",
        )
        .with_status(403));
    }
    if trimmed == "*" {
        return Ok(None);
    }
    let dirs: Vec<String> = trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if dirs.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "Caller has no visible directions for logistics variance",
        )
        .with_status(403));
    }
    Ok(Some(dirs))
}

struct PeriodTotals {
    expense_minor: i128,
    revenue_minor: Option<i128>,
    rows: Vec<Value>,
}

struct PeriodSpec<'a> {
    start_day: &'a str,
    end_day: &'a str,
    currency: &'a str,
    article_id: &'a str,
    revenue_article_id: &'a str,
    book_code: &'a str,
    allowed_dirs: &'a Option<Vec<String>>,
}

async fn load_period(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    spec: &PeriodSpec<'_>,
) -> Result<PeriodTotals, ProblemDetails> {
    let mut params: Vec<aifina_ports::sql::SqlParam> = vec![
        ctx.org_id.as_str().into(),
        spec.start_day.into(),
        spec.end_day.into(),
        spec.currency.into(),
        spec.article_id.into(),
        spec.revenue_article_id.into(),
        spec.book_code.into(),
        i64::from(ctx.read_sensitive).into(),
    ];
    let dir_clause = if let Some(dirs) = spec.allowed_dirs {
        let mut placeholders = Vec::with_capacity(dirs.len());
        for dir in dirs {
            params.push(dir.clone().into());
            placeholders.push(format!("${}", params.len()));
        }
        format!(
            " AND l.direction_id IS NOT NULL AND l.direction_id IN ({})",
            placeholders.join(", ")
        )
    } else {
        String::new()
    };

    let sql = format!(
        "SELECT l.id, e.economic_date AS day, l.side, l.article_id,
                COALESCE(l.direction_id, '') AS direction_id,
                COALESCE(e.description, l.id) AS label,
                CAST(l.base_amount_minor AS TEXT) AS amount_minor
         FROM fin_journal_entry e
         JOIN fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id
         JOIN fin_journal_line l ON l.org_id = e.org_id AND l.entry_id = e.id
         WHERE e.org_id = $1
           AND e.economic_date >= $2
           AND e.economic_date <= $3
           AND l.currency = $4
           AND l.article_id IN ($5, $6)
           AND e.book_code = $7
           AND (NOT e.is_sensitive_entry OR $8 = 1)
           {dir_clause}
         ORDER BY e.economic_date ASC, l.id ASC"
    );

    let db_rows = tx.rows(&sql, params).await?;
    let mut expense_minor: i128 = 0;
    let mut revenue_sum: i128 = 0;
    let mut has_revenue = false;
    let mut rows = Vec::new();

    for r in db_rows {
        let art = r.get("article_id").map(String::as_str).unwrap_or("");
        let side = r.get("side").map(String::as_str).unwrap_or("");
        let amount = r
            .get("amount_minor")
            .and_then(|s| s.trim().parse::<i128>().ok())
            .unwrap_or(0);
        if art == spec.article_id {
            let signed = if side == "debit" { amount } else { -amount };
            expense_minor = expense_minor.saturating_add(signed);
            let dir_id = r
                .get("direction_id")
                .map(String::as_str)
                .filter(|s| !s.is_empty());
            let mut item = json!({
                "id": r.get("id").map(String::as_str).unwrap_or(""),
                "counterparty": r.get("label").map(String::as_str).unwrap_or("Логистика"),
                "day": r.get("day").map(String::as_str).unwrap_or(spec.start_day),
                "amount": { "minor": signed.to_string(), "currency": spec.currency },
            });
            if let (Some(obj), Some(d)) = (item.as_object_mut(), dir_id) {
                obj.insert("directionId".into(), json!(d));
            }
            rows.push(item);
        } else if art == spec.revenue_article_id {
            has_revenue = true;
            let signed = if side == "credit" { amount } else { -amount };
            revenue_sum = revenue_sum.saturating_add(signed);
        }
    }

    Ok(PeriodTotals {
        expense_minor,
        revenue_minor: has_revenue.then_some(revenue_sum),
        rows,
    })
}

/// Query base and current period logistics expense & revenue rows strictly within the caller's
/// visible directions.
pub(super) async fn query(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(tx, ctx).await?;
    let allowed_dirs = parse_allowed_directions(&ctx.visible_direction_ids)?;

    let req_str = |key: &str| -> Result<&str, ProblemDetails> {
        filters
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid(format!("missing filter `{key}`")))
    };

    let base_start = req_str("baseStart")?;
    let base_end = req_str("baseEnd")?;
    let current_start = req_str("currentStart")?;
    let current_end = req_str("currentEnd")?;
    let currency = filters
        .get("currency")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("RUB");
    let article_id = filters
        .get("categoryKey")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("logistics");
    let revenue_article_id = filters
        .get("revenueCategoryKey")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("revenue");
    let book_code = filters
        .get("bookCode")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("MGMT");

    let base = load_period(
        tx,
        ctx,
        &PeriodSpec {
            start_day: base_start,
            end_day: base_end,
            currency,
            article_id,
            revenue_article_id,
            book_code,
            allowed_dirs: &allowed_dirs,
        },
    )
    .await?;
    let current = load_period(
        tx,
        ctx,
        &PeriodSpec {
            start_day: current_start,
            end_day: current_end,
            currency,
            article_id,
            revenue_article_id,
            book_code,
            allowed_dirs: &allowed_dirs,
        },
    )
    .await?;

    let to_period_json = |id: &str, label: &str, start: &str, end: &str, t: PeriodTotals| {
        let mut obj = json!({
            "id": id,
            "label": label,
            "startDay": start,
            "endDay": end,
            "expense": { "minor": t.expense_minor.to_string(), "currency": currency },
            "rows": t.rows,
        });
        if let (Some(map), Some(rev)) = (obj.as_object_mut(), t.revenue_minor) {
            map.insert(
                "revenue".into(),
                json!({ "minor": rev.to_string(), "currency": currency }),
            );
        }
        obj
    };

    Ok(QueryPage {
        data: json!({
            "orgId": ctx.org_id,
            "currency": currency,
            "categoryKey": article_id,
            "directionScoped": allowed_dirs.is_some(),
            "basePeriod": to_period_json("base", "Базовая неделя", base_start, base_end, base),
            "currentPeriod": to_period_json("current", "Текущая неделя", current_start, current_end, current),
        }),
        next_cursor: None,
    })
}
