//! Owner-safe Z187 tax deadline and coverage read query (`tax.deadline.nearest`).
//!
//! Shared across SQLite and PostgreSQL via [`TaxStorePort`].
//! Never uses floating point arithmetic, never promises coverage when the company
//! production calendar does not confirm the due date (returning `scheduledDays: [5, 25, 28]`
//! strictly as non-binding reference hints), and never emits chief-accountant tax calculation keys.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use serde_json::{Value, json};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};

/// Canonical `SemanticQuery` view key for the nearest unpaid tax obligation and coverage.
pub const VIEW: &str = "tax.deadline.nearest";

/// Required ability protecting [`VIEW`].
pub const ABILITY: &str = "tax.register.read";

/// Non-binding legacy reference calendar days shown when no confirmed due date exists.
const LEGACY_SCHEDULED_DAYS: [u8; 3] = [5, 25, 28];

fn is_chief_calc_key(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower == "tax.calculation.run"
        || lower == "tax.declaration.sign_submit"
        || lower == "tax.ens_notification.prepare"
        || lower.contains("chief_accountant")
        || lower.contains("tax_calculation")
}

fn parse_minor(raw: Option<&String>) -> i128 {
    raw.and_then(|s| s.trim().parse::<i128>().ok()).unwrap_or(0)
}

/// Format an exact non-negative RUB minor amount as `"10000 ₽"` or `"10000,50 ₽"`.
fn format_rub_minor(minor: i128) -> String {
    let abs = minor.unsigned_abs();
    let whole = abs / 100;
    let kop = abs % 100;
    let sign = if minor < 0 { "−" } else { "" };
    if kop == 0 {
        format!("{sign}{whole} ₽")
    } else {
        format!("{sign}{whole},{kop:02} ₽")
    }
}

/// Read the nearest unpaid tax obligation and exact coverage against the latest reserve snapshot.
pub(super) async fn query(
    tx: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(tx, ctx).await?;

    let obligations = tx
        .rows(
            "SELECT id, tax_code, period_key, due_on, CAST(amount_minor AS TEXT) AS amount_minor,
                    status, COALESCE(deadline_rule_version_id, '') AS basis_id
             FROM tax_obligation
             WHERE org_id = $1
               AND status NOT IN ('PAID', 'CANCELLED', 'CANCELED', 'SETTLED')
             ORDER BY due_on ASC, id ASC
             LIMIT 1",
            vec![ctx.org_id.as_str().into()],
        )
        .await?;

    let snap_rows = tx
        .rows(
            "SELECT CAST(ens_upcoming_reserve_minor AS TEXT) AS reserve_minor,
                    CAST(free_cash_b0_minor AS TEXT) AS free_cash_minor,
                    currency_code
             FROM trs_cash_forecast_snap
             WHERE org_id = $1
             ORDER BY as_of_day DESC, id DESC
             LIMIT 1",
            vec![ctx.org_id.as_str().into()],
        )
        .await?;

    let currency = snap_rows
        .first()
        .and_then(|r| r.get("currency_code"))
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("RUB")
        .to_owned();

    let mut reserve_minor = snap_rows
        .first()
        .map(|r| parse_minor(r.get("reserve_minor")))
        .unwrap_or(0);

    let forecast_total: Option<Value> = snap_rows.first().map(|r| {
        let free = parse_minor(r.get("free_cash_minor"));
        let total = free.saturating_add(reserve_minor);
        json!({ "minor": total.to_string(), "currency": currency })
    });

    let Some(ob) = obligations.first() else {
        return Ok(QueryPage {
            data: json!({
                "id": "tax_deadline_unconfirmed",
                "orgId": ctx.org_id,
                "label": "Ближайшее налоговое обязательство (ЕНС)",
                "dueDay": Value::Null,
                "calendarConfirmed": false,
                "scheduledDays": LEGACY_SCHEDULED_DAYS,
                "obligation": { "minor": "0", "currency": currency },
                "reserve": { "minor": reserve_minor.to_string(), "currency": currency },
                "forecastTotal": forecast_total,
                "taxIncludedInForecast": true,
                "deductedOnce": true,
                "permissionsVersion": format!("p{}", ctx.policy_epoch),
                "coverage": {
                    "status": "calendar_unconfirmed",
                    "promiseAllowed": false,
                    "display": "Срок не подтверждён",
                    "detail": "Подтверждённое обязательство и календарь компании не найдены. Обещание покрытия недоступно."
                }
            }),
            next_cursor: None,
        });
    };

    let ob_id = ob.get("id").map(String::as_str).unwrap_or("tax_deadline");
    let tax_code = ob.get("tax_code").map(String::as_str).unwrap_or("TAX");
    let period_key = ob.get("period_key").map(String::as_str).unwrap_or("");
    let due_on = ob.get("due_on").map(String::as_str).unwrap_or("");
    let obligation_minor = parse_minor(ob.get("amount_minor"));
    let raw_basis = ob.get("basis_id").map(String::as_str).unwrap_or("");
    let safe_basis = (!raw_basis.is_empty() && !is_chief_calc_key(raw_basis))
        .then_some(raw_basis)
        .or_else(|| (!is_chief_calc_key(ob_id)).then_some(ob_id));

    // When no forecast snapshot exists yet, fall back to sealed 68.90.R reserve balance if present.
    if snap_rows.is_empty() {
        let ens_rows = tx
            .rows(
                "SELECT CAST(COALESCE(SUM(CASE WHEN l.side = 'credit' THEN l.base_amount_minor ELSE -l.base_amount_minor END), 0) AS TEXT) AS bal
                 FROM fin_journal_line l
                 JOIN fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
                 JOIN fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id
                 JOIN fin_account_version v ON v.org_id = l.org_id AND v.id = l.account_version_id
                 WHERE l.org_id = $1 AND v.code IN ('68.90.R', '68.90')",
                vec![ctx.org_id.as_str().into()],
            )
            .await
            .unwrap_or_default();
        if let Some(first) = ens_rows.first() {
            reserve_minor = parse_minor(first.get("bal")).max(0);
        }
    }

    let cal_rows = tx
        .rows(
            "SELECT c.cal_date, c.day_kind
             FROM ref_production_calendar c
             JOIN ref_jurisdiction j ON j.id = c.jurisdiction_id
             JOIN core_organization o ON o.id = $1 AND o.country_jurisdiction_id IN (j.code, j.id)
             WHERE c.superseded_by_id IS NULL
               AND j.superseded_by_id IS NULL
               AND c.cal_date = $2
             LIMIT 1",
            vec![ctx.org_id.as_str().into(), due_on.into()],
        )
        .await?;
    let calendar_confirmed = !cal_rows.is_empty() && !due_on.is_empty();

    let (coverage, scheduled_days, wire_due_day) = if !calendar_confirmed {
        (
            json!({
                "status": "calendar_unconfirmed",
                "promiseAllowed": false,
                "display": "Срок не подтверждён",
                "detail": "Календарь компании не подтверждён (справочные дни: 5 / 25 / 28). Обещание покрытия недоступно."
            }),
            json!(LEGACY_SCHEDULED_DAYS),
            Value::Null,
        )
    } else if reserve_minor >= obligation_minor {
        let surplus = reserve_minor - obligation_minor;
        (
            json!({
                "status": "covered",
                "promiseAllowed": true,
                "difference": { "minor": surplus.to_string(), "currency": currency },
                "display": "Покрыто",
                "detail": format!("Резерв покрывает обязательство на {due_on}. Налог учтён в прогнозе один раз.")
            }),
            json!([]),
            json!(due_on),
        )
    } else {
        let shortfall = obligation_minor - reserve_minor;
        let shortfall_text = format_rub_minor(shortfall);
        (
            json!({
                "status": "shortfall",
                "promiseAllowed": false,
                "difference": { "minor": shortfall.to_string(), "currency": currency },
                "display": format!("Недостаёт {shortfall_text}"),
                "detail": format!("Для срока {due_on} недостаёт {shortfall_text}. Повторное вычитание из прогноза не выполняется.")
            }),
            json!([]),
            json!(due_on),
        )
    };

    let label = if period_key.is_empty() {
        format!("Налоговое обязательство ({tax_code})")
    } else {
        format!("Налоговое обязательство ({tax_code}, {period_key})")
    };

    Ok(QueryPage {
        data: json!({
            "id": ob_id,
            "orgId": ctx.org_id,
            "label": label,
            "dueDay": wire_due_day,
            "calendarConfirmed": calendar_confirmed,
            "scheduledDays": scheduled_days,
            "obligation": { "minor": obligation_minor.to_string(), "currency": currency },
            "reserve": { "minor": reserve_minor.to_string(), "currency": currency },
            "forecastTotal": forecast_total,
            "basisId": safe_basis,
            "basisLabel": safe_basis.map(|_| "Основание обязательства (только чтение)"),
            "taxIncludedInForecast": true,
            "deductedOnce": true,
            "permissionsVersion": format!("p{}", ctx.policy_epoch),
            "coverage": coverage,
        }),
        next_cursor: None,
    })
}
