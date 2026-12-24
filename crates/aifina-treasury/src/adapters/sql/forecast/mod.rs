//! Persist a calculated organization-wide snapshot and serve its immutable wire projection.
pub mod cockpit;
pub mod completeness;
mod inputs;
mod terms;

use super::helpers::{
    Row, encode, encode_value, field, full_scope, invalid, optional_row, parsed, scope,
};
use crate::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, query::WorkCalendar,
    tax_piggy_bank::ScheduledOutflow,
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PaymentId, ProblemDetails, TenantCtx, WireMoney,
};
use aifina_ports::{DualDbSqlTx, QueryRequest};
use serde::Deserialize;
use serde_json::{Value, json};

/// Command generating a new immutable treasury snapshot.
pub const GENERATE: &str = "treasury.cash_gap_forecast.generate";
/// Read the most recent snapshot for an exact date, currency and horizon.
pub const VIEW: &str = "treasury.cash_gap_forecast";

/// Jurisdiction-specific calendar and tax-obligation adjustments for cash-gap forecasting.
pub trait ForecastTaxRules: Sync {
    /// Jurisdiction code these rules and the forecast inputs are written for.
    fn jurisdiction(&self) -> &'static str;
    /// Classify a production calendar day kind (`WORKING` vs non-working).
    fn is_working(&self, day_kind: &str) -> Result<bool, ProblemDetails>;
    /// Compute remaining unpaid tax obligation after reserved credits.
    fn outstanding_tax(
        &self,
        obligation: Money,
        reserved_minor: i64,
    ) -> Result<Money, ProblemDetails>;
    /// Verify that a scheduled tax outflow falls on a valid payment workday within the horizon.
    fn verify_due(
        &self,
        calendar: &WorkCalendar,
        first: BusinessDate,
        end: BusinessDate,
        row: &ScheduledOutflow,
    ) -> Result<(), ProblemDetails>;
}

fn validate(raw: &str) -> Result<CashGapForecastQuery, ProblemDetails> {
    let query = serde_json::from_str(raw).map_err(invalid)?;
    QueryRequest::try_from(&query)?;
    Ok(query)
}

fn authorized(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    full_scope(ctx)?;
    if !ctx.read_sensitive {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Forecast includes sensitive organization-wide cash flows",
        )
        .with_status(403));
    }
    Ok(())
}

fn number(row: &Row, key: &str) -> Result<i64, ProblemDetails> {
    parsed(row, key)
}

/// Generate and persist an immutable cash-gap forecast snapshot.
pub async fn generate(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    let q = validate(raw)?;
    let inputs = inputs::load(db, ctx, &q, bank_ledger_account, rules).await?;
    let result = CashGapForecastEngine::project(&ctx.org_id, &q, &inputs)?;
    let id = PaymentId::generate();
    let [low, median, high] = result
        .first_gap_days
        .map(|day| day.map(|d| d.to_string()).unwrap_or_default());
    let saved = db
        .execute(
            "INSERT INTO trs_cash_forecast_snap
            (org_id,id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,
             min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,first_gap_p10_day,
             first_gap_p50_day,first_gap_p90_day,daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NULLIF($11,''),NULLIF($12,''),NULLIF($13,''),$14,$15,$16,$17)",
            vec![
                ctx.org_id.as_str().into(),
                id.as_str().into(),
                q.as_of_day.to_string().into(),
                i64::from(q.horizon_days).into(),
                q.currency.as_str().into(),
                result.free_cash_b0.minor.into(),
                result.ens_upcoming_reserve.minor.into(),
                result.min_balance.p10.minor.into(),
                result.min_balance.p50.minor.into(),
                result.min_balance.p90.minor.into(),
                low.into(),
                median.into(),
                high.into(),
                encode(&result.daily_series)?.into(),
                result.narrative_summary_ru.into(),
                encode(&result.drilldown_trace)?.into(),
                encode(&result.gap_cover_plan)?.into(),
            ],
        )
        .await?;
    if saved != 1 {
        return Err(invalid("Forecast snapshot not stored"));
    }
    encode_value(&json!({"aggregateId":id}))
}

/// Read the latest persisted forecast snapshot matching `raw`.
pub async fn read(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    let q = validate(raw)?;
    let row = optional_row(
        db,
        "SELECT id, CAST(free_cash_b0_minor AS TEXT) AS opening, CAST(ens_upcoming_reserve_minor AS TEXT) AS reserve,
         CAST(min_balance_p10_minor AS TEXT) AS low,CAST(min_balance_p50_minor AS TEXT) AS median,
         CAST(min_balance_p90_minor AS TEXT) AS high,first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,
         daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs
         FROM trs_cash_forecast_snap WHERE org_id=$1 AND currency_code=$2 AND as_of_day=$3 AND horizon_days=$4
         ORDER BY id DESC LIMIT 1",
        vec![
            ctx.org_id.as_str().into(),
            q.currency.as_str().into(),
            q.as_of_day.to_string().into(),
            i64::from(q.horizon_days).into(),
        ],
    )
    .await?
    .map(|r| r.to_text_map())
    .ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.treasury.forecast_missing",
            "No forecast for these filters",
        )
        .with_status(404)
    })?;
    let money =
        |key| -> Result<_, ProblemDetails> { Ok(WireMoney::new(number(&row, key)?, q.currency)) };
    let json = |key| serde_json::from_str::<Value>(field(&row, key)?).map_err(invalid);
    encode_value(&json!({
        "id": field(&row, "id")?,
        "asOfDay": q.as_of_day,
        "horizonDays": q.horizon_days,
        "currency": q.currency,
        "freeCashB0": money("opening")?,
        "ensUpcomingReserve": money("reserve")?,
        "minBalance": {"p10": money("low")?, "p50": money("median")?, "p90": money("high")?},
        "firstGapDays": [row.get("first_gap_p10_day"), row.get("first_gap_p50_day"), row.get("first_gap_p90_day")],
        "dailySeries": json("daily_series_jcs")?,
        "narrativeSummaryRu": field(&row, "narrative_summary_ru")?,
        "drilldownTrace": json("drilldown_trace_jcs")?,
        "gapCoverPlan": json("gap_cover_plan_jcs")?
    }))
}

/// Request for a snapshot-pinned, paginated day composition read.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DayCompositionQuery {
    /// Last actual value date of the target forecast snapshot.
    pub as_of_day: BusinessDate,
    /// Number of projected calendar days, either 30 or 90.
    pub horizon_days: u8,
    /// Reporting currency shared by every fact.
    pub currency: CurrencyCode,
    /// Exact calendar day to expand from the snapshot.
    pub day: BusinessDate,
    /// Pinned snapshot ID. When set, mismatch or absence halts the read instead of falling back.
    #[serde(default)]
    pub snapshot_id: Option<String>,
    /// Optional expected visibility scope token (must match `ctx.visible_direction_ids`).
    #[serde(default)]
    pub expected_scope: Option<String>,
    /// Zero-based pagination offset for matching day trace entries.
    #[serde(default)]
    pub offset: usize,
    /// Maximum trace entries to return in one page (`1..=500`).
    #[serde(default = "default_page_limit")]
    pub limit: usize,
}

const fn default_page_limit() -> usize {
    50
}

fn validate_money_currency(
    value: &Value,
    expected: CurrencyCode,
    label: &str,
) -> Result<i64, ProblemDetails> {
    let parsed_money: WireMoney = serde_json::from_value(value.clone())
        .map_err(|e| invalid(format!("invalid money at {label}: {e}")))?;
    parsed_money.minor_in(expected).map_err(invalid)
}

/// Read a single day's authorized composition from a forecast snapshot without mixing versions.
///
/// Guarantees:
/// - Verifies `read_sensitive`, full org scope, and optional `expected_scope` before reading or emitting rows.
/// - Filters by `snapshot_id` when supplied and verifies `returned_id == requested_id` before emitting any row.
/// - Returns `409` (`aifina.treasury.snapshot_version_changed`) if a different snapshot version is returned.
/// - Returns `404` (`aifina.treasury.forecast_missing` / `aifina.treasury.forecast_day_missing`) instead of silently substituting a snapshot or date.
/// - Never creates or modifies snapshots.
pub async fn read_day_composition(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    let q: DayCompositionQuery = serde_json::from_str(raw).map_err(invalid)?;
    if !matches!(q.horizon_days, 30 | 90) {
        return Err(invalid("Expected a 30 or 90 day forecast"));
    }
    if q.limit == 0 || q.limit > 500 {
        return Err(invalid("Expected page limit between 1 and 500"));
    }
    if let Some(expected_scope) = q.expected_scope.as_deref()
        && expected_scope != ctx.visible_direction_ids
    {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Requested scope does not match authorized visibility scope",
        )
        .with_status(403));
    }
    scope(db, ctx).await?;

    let (sql, args) = if let Some(pinned) = q.snapshot_id.as_deref() {
        let trimmed = pinned.trim();
        if trimmed.is_empty() {
            return Err(invalid("snapshotId must not be empty"));
        }
        (
            "SELECT id, CAST(free_cash_b0_minor AS TEXT) AS opening, CAST(ens_upcoming_reserve_minor AS TEXT) AS reserve,
             CAST(min_balance_p10_minor AS TEXT) AS low,CAST(min_balance_p50_minor AS TEXT) AS median,
             CAST(min_balance_p90_minor AS TEXT) AS high,first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,
             daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs
             FROM trs_cash_forecast_snap WHERE org_id=$1 AND currency_code=$2 AND as_of_day=$3 AND horizon_days=$4 AND id=$5",
            vec![
                ctx.org_id.as_str().into(),
                q.currency.as_str().into(),
                q.as_of_day.to_string().into(),
                i64::from(q.horizon_days).into(),
                trimmed.into(),
            ],
        )
    } else {
        (
            "SELECT id, CAST(free_cash_b0_minor AS TEXT) AS opening, CAST(ens_upcoming_reserve_minor AS TEXT) AS reserve,
             CAST(min_balance_p10_minor AS TEXT) AS low,CAST(min_balance_p50_minor AS TEXT) AS median,
             CAST(min_balance_p90_minor AS TEXT) AS high,first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,
             daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs
             FROM trs_cash_forecast_snap WHERE org_id=$1 AND currency_code=$2 AND as_of_day=$3 AND horizon_days=$4
             ORDER BY id DESC LIMIT 1",
            vec![
                ctx.org_id.as_str().into(),
                q.currency.as_str().into(),
                q.as_of_day.to_string().into(),
                i64::from(q.horizon_days).into(),
            ],
        )
    };

    let row = optional_row(db, sql, args)
        .await?
        .map(|r| r.to_text_map())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.forecast_missing",
                if q.snapshot_id.is_some() {
                    "Pinned forecast snapshot is unavailable; refresh the full forecast before expanding"
                } else {
                    "No forecast for these filters"
                },
            )
            .with_status(404)
        })?;

    let returned_id = field(&row, "id")?;
    if let Some(expected_id) = q.snapshot_id.as_deref().map(str::trim)
        && returned_id != expected_id
    {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.snapshot_version_changed",
            format!(
                "Snapshot version changed (requested {expected_id}, received {returned_id}); refresh the full forecast"
            ),
        )
        .with_status(409));
    }

    let money =
        |key| -> Result<_, ProblemDetails> { Ok(WireMoney::new(number(&row, key)?, q.currency)) };
    let parse_json = |key| serde_json::from_str::<Value>(field(&row, key)?).map_err(invalid);
    let series_val = parse_json("daily_series_jcs")?;
    let trace_val = parse_json("drilldown_trace_jcs")?;
    let target_day_str = q.day.to_string();

    let day_point = series_val
        .as_array()
        .ok_or_else(|| invalid("daily_series_jcs must be an array"))?
        .iter()
        .find(|item| item["day"].as_str() == Some(target_day_str.as_str()))
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.forecast_day_missing",
                format!("Day {target_day_str} is not present in snapshot {returned_id}"),
            )
            .with_status(404)
        })?;

    let close_p10 = validate_money_currency(&day_point["p10"], q.currency, "dayClose.p10")?;
    let close_p50 = validate_money_currency(&day_point["p50"], q.currency, "dayClose.p50")?;
    let close_p90 = validate_money_currency(&day_point["p90"], q.currency, "dayClose.p90")?;

    let mut matching_rows: Vec<Value> = Vec::new();
    let mut day_net_flow_minor: i64 = 0;
    for (idx, item) in trace_val
        .as_array()
        .ok_or_else(|| invalid("drilldown_trace_jcs must be an array"))?
        .iter()
        .enumerate()
    {
        if item["day"].as_str() != Some(target_day_str.as_str()) {
            continue;
        }
        let _ = validate_money_currency(
            &item["contribution"]["p10"],
            q.currency,
            &format!("trace[{idx}].p10"),
        )?;
        let p50 = validate_money_currency(
            &item["contribution"]["p50"],
            q.currency,
            &format!("trace[{idx}].p50"),
        )?;
        let _ = validate_money_currency(
            &item["contribution"]["p90"],
            q.currency,
            &format!("trace[{idx}].p90"),
        )?;
        day_net_flow_minor = day_net_flow_minor
            .checked_add(p50)
            .ok_or_else(|| invalid("day flow overflow"))?;
        matching_rows.push(item.clone());
    }

    let total_count = matching_rows.len();
    let start = q.offset.min(total_count);
    let end = start.saturating_add(q.limit).min(total_count);
    let page_items: Vec<Value> = matching_rows[start..end].to_vec();
    let has_more = end < total_count;

    encode_value(&json!({
        "snapshotId": returned_id,
        "asOfDay": q.as_of_day,
        "horizonDays": q.horizon_days,
        "currency": q.currency,
        "day": q.day,
        "openingBalance": money("opening")?,
        "ensUpcomingReserve": money("reserve")?,
        "minBalance": {"p10": money("low")?, "p50": money("median")?, "p90": money("high")?},
        "firstGapDays": [row.get("first_gap_p10_day"), row.get("first_gap_p50_day"), row.get("first_gap_p90_day")],
        "dayClose": {
            "p10": WireMoney::new(close_p10, q.currency),
            "p50": WireMoney::new(close_p50, q.currency),
            "p90": WireMoney::new(close_p90, q.currency),
        },
        "dayNetFlow": WireMoney::new(day_net_flow_minor, q.currency),
        "totalCount": total_count,
        "offset": start,
        "limit": q.limit,
        "hasMore": has_more,
        "complete": !has_more,
        "items": page_items,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
    use aifina_ports::{SqlCell, SqlParam, SqlRow};
    use std::collections::BTreeMap;

    struct FakeSnapTx {
        rows: Vec<SqlRow>,
        ignore_id_filter: bool,
        executed: usize,
        queried: usize,
    }

    impl DualDbSqlTx for FakeSnapTx {
        async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
            Ok(())
        }

        async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
            Ok(())
        }

        async fn execute(
            &mut self,
            _sql: &str,
            _params: Vec<SqlParam>,
        ) -> Result<u64, ProblemDetails> {
            self.executed += 1;
            Err(invalid("read-only test"))
        }

        async fn query_rows(
            &mut self,
            sql: &str,
            params: Vec<SqlParam>,
        ) -> Result<Vec<SqlRow>, ProblemDetails> {
            self.queried += 1;
            let want_id = if !self.ignore_id_filter && sql.contains("AND id=$5") {
                params.get(4).and_then(|p| match p {
                    SqlParam::Text(s) => Some(s.as_str()),
                    _ => None,
                })
            } else {
                None
            };
            let out: Vec<SqlRow> = if let Some(id) = want_id {
                self.rows
                    .iter()
                    .filter(|r| r.to_text_map().get("id").map(String::as_str) == Some(id))
                    .cloned()
                    .collect()
            } else {
                // Return latest row by id descending, matching legacy ORDER BY id DESC LIMIT 1.
                self.rows.iter().last().cloned().into_iter().collect()
            };
            Ok(out)
        }
    }

    fn owner_ctx(visible: &str, read_sensitive: bool) -> TenantCtx {
        TenantCtx {
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::generate(),
            session_id: SessionId::generate(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: visible.to_owned(),
            read_sensitive,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn snap_row(id: &str, first_gap: &str, series: Value, trace: Value) -> SqlRow {
        let mut map = BTreeMap::new();
        map.insert("id".to_owned(), SqlCell::Text(id.to_owned()));
        map.insert("opening".to_owned(), SqlCell::Text("42000000".to_owned()));
        map.insert("reserve".to_owned(), SqlCell::Text("18000000".to_owned()));
        map.insert("low".to_owned(), SqlCell::Text("-12000000".to_owned()));
        map.insert("median".to_owned(), SqlCell::Text("-12000000".to_owned()));
        map.insert("high".to_owned(), SqlCell::Text("-12000000".to_owned()));
        map.insert(
            "first_gap_p10_day".to_owned(),
            SqlCell::Text(first_gap.to_owned()),
        );
        map.insert(
            "first_gap_p50_day".to_owned(),
            SqlCell::Text(first_gap.to_owned()),
        );
        map.insert(
            "first_gap_p90_day".to_owned(),
            SqlCell::Text(first_gap.to_owned()),
        );
        map.insert(
            "daily_series_jcs".to_owned(),
            SqlCell::Text(series.to_string()),
        );
        map.insert(
            "narrative_summary_ru".to_owned(),
            SqlCell::Text("summary".to_owned()),
        );
        map.insert(
            "drilldown_trace_jcs".to_owned(),
            SqlCell::Text(trace.to_string()),
        );
        map.insert(
            "gap_cover_plan_jcs".to_owned(),
            SqlCell::Text("[]".to_owned()),
        );
        SqlRow(map)
    }

    fn rub(minor: i64) -> Value {
        json!({"minor": minor.to_string(), "currency": "RUB"})
    }

    fn q_rub(minor: i64) -> Value {
        json!({"p10": rub(minor), "p50": rub(minor), "p90": rub(minor)})
    }

    fn snap_s7() -> SqlRow {
        snap_row(
            "s7",
            "2026-12-26",
            json!([
                {"day": "2026-12-26", "p10": rub(-2_000_000), "p50": rub(-2_000_000), "p90": rub(-2_000_000)},
                {"day": "2026-12-28", "p10": rub(-12_000_000), "p50": rub(-12_000_000), "p90": rub(-12_000_000)},
                {"day": "2026-12-29", "p10": rub(11_000_000), "p50": rub(11_000_000), "p90": rub(11_000_000)}
            ]),
            json!([
                {"day": "2026-12-26", "sourceId": "pay_26", "reason": "payments_26", "contribution": q_rub(-44_000_000)},
                {"day": "2026-12-28", "sourceId": "pay_28", "reason": "payments_28", "contribution": q_rub(-10_000_000)},
                {"day": "2026-12-29", "sourceId": "rec_29", "reason": "inflow_29", "contribution": q_rub(23_000_000)}
            ]),
        )
    }

    fn snap_s8() -> SqlRow {
        snap_row(
            "s8",
            "2026-12-28",
            json!([
                {"day": "2026-12-28", "p10": rub(-12_000_000), "p50": rub(-12_000_000), "p90": rub(-12_000_000)}
            ]),
            json!([
                {"day": "2026-12-28", "sourceId": "pay_rent", "reason": "rent", "contribution": q_rub(-18_000_000)},
                {"day": "2026-12-28", "sourceId": "pay_sup", "reason": "supplier", "contribution": q_rub(-36_000_000)}
            ]),
        )
    }

    #[tokio::test]
    async fn e12_and_e21_pinned_day_composition_stops_version_mixing_and_preserves_legacy_read() {
        let ctx = owner_ctx("*", true);
        let mut db = FakeSnapTx {
            rows: vec![snap_s7(), snap_s8()],
            ignore_id_filter: false,
            executed: 0,
            queried: 0,
        };

        // E12: s8 rent 180 000 + supplier 360 000 = 540 000 across 2 pages on the exact same snapshot.
        let p1: Value = serde_json::from_str(
            &read_day_composition(
                &mut db,
                &ctx,
                &json!({
                    "asOfDay": "2026-12-21",
                    "horizonDays": 30,
                    "currency": "RUB",
                    "day": "2026-12-28",
                    "snapshotId": "s8",
                    "offset": 0,
                    "limit": 1
                })
                .to_string(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(p1["snapshotId"], "s8");
        assert_eq!(p1["dayNetFlow"]["minor"], "-54000000");
        assert_eq!(p1["totalCount"], 2);
        assert_eq!(p1["hasMore"], true);
        assert_eq!(p1["complete"], false);
        assert_eq!(p1["items"][0]["contribution"]["p50"]["minor"], "-18000000");

        let p2: Value = serde_json::from_str(
            &read_day_composition(
                &mut db,
                &ctx,
                &json!({
                    "asOfDay": "2026-12-21",
                    "horizonDays": 30,
                    "currency": "RUB",
                    "day": "2026-12-28",
                    "snapshotId": "s8",
                    "offset": 1,
                    "limit": 1
                })
                .to_string(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(p2["snapshotId"], "s8");
        assert_eq!(p2["hasMore"], false);
        assert_eq!(p2["complete"], true);
        assert_eq!(p2["items"][0]["contribution"]["p50"]["minor"], "-36000000");

        // E21: s7 separates 26th (-440 000, close -20 000) and 28th (-100 000, close -120 000).
        let s7_26: Value = serde_json::from_str(
            &read_day_composition(
                &mut db,
                &ctx,
                &json!({
                    "asOfDay": "2026-12-21",
                    "horizonDays": 30,
                    "currency": "RUB",
                    "day": "2026-12-26",
                    "snapshotId": "s7"
                })
                .to_string(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(s7_26["snapshotId"], "s7");
        assert_eq!(s7_26["dayClose"]["p50"]["minor"], "-2000000");
        assert_eq!(s7_26["dayNetFlow"]["minor"], "-44000000");
        assert_eq!(s7_26["firstGapDays"][1], "2026-12-26");

        let s7_28: Value = serde_json::from_str(
            &read_day_composition(
                &mut db,
                &ctx,
                &json!({
                    "asOfDay": "2026-12-21",
                    "horizonDays": 30,
                    "currency": "RUB",
                    "day": "2026-12-28",
                    "snapshotId": "s7"
                })
                .to_string(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(s7_28["snapshotId"], "s7");
        assert_eq!(s7_28["dayClose"]["p50"]["minor"], "-12000000");
        assert_eq!(s7_28["dayNetFlow"]["minor"], "-10000000");

        // Legacy read() remains compatible and returns the latest snapshot (s8).
        let legacy: Value = serde_json::from_str(
            &read(
                &mut db,
                &ctx,
                &json!({"asOfDay": "2026-12-21", "horizonDays": 30, "currency": "RUB"}).to_string(),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(legacy["id"], "s8");
        assert_eq!(db.executed, 0);

        // If backend only returns latest snapshot (s8) when s7 is requested -> 409 halt before emitting rows!
        let mut stale_db = FakeSnapTx {
            rows: vec![snap_s8()],
            ignore_id_filter: true,
            executed: 0,
            queried: 0,
        };
        let err = read_day_composition(
            &mut stale_db,
            &ctx,
            &json!({
                "asOfDay": "2026-12-21",
                "horizonDays": 30,
                "currency": "RUB",
                "day": "2026-12-28",
                "snapshotId": "s7"
            })
            .to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.treasury.snapshot_version_changed");
        assert_eq!(stale_db.executed, 0);

        // If pinned s7 is unavailable -> 404 (no silent fallback to s8).
        let mut only_s8 = FakeSnapTx {
            rows: vec![snap_s8()],
            ignore_id_filter: false,
            executed: 0,
            queried: 0,
        };
        let missing = read_day_composition(
            &mut only_s8,
            &ctx,
            &json!({
                "asOfDay": "2026-12-21",
                "horizonDays": 30,
                "currency": "RUB",
                "day": "2026-12-28",
                "snapshotId": "s7"
            })
            .to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(missing.status, 404);
        assert_eq!(missing.code, "aifina.treasury.forecast_missing");
    }

    #[tokio::test]
    async fn day_composition_rejects_unauthorized_scope_missing_day_and_mixed_currency() {
        let mut db = FakeSnapTx {
            rows: vec![snap_s8()],
            ignore_id_filter: false,
            executed: 0,
            queried: 0,
        };

        // Restricted scope -> 403 with zero DB queries.
        let restricted = owner_ctx("dir_a", true);
        let err = read_day_composition(
            &mut db,
            &restricted,
            &json!({
                "asOfDay": "2026-12-21",
                "horizonDays": 30,
                "currency": "RUB",
                "day": "2026-12-28",
                "snapshotId": "s8"
            })
            .to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(db.queried, 0);

        // Mismatched expectedScope -> 403 with zero DB queries.
        let ctx = owner_ctx("*", true);
        let err_scope = read_day_composition(
            &mut db,
            &ctx,
            &json!({
                "asOfDay": "2026-12-21",
                "horizonDays": 30,
                "currency": "RUB",
                "day": "2026-12-28",
                "expectedScope": "dir_other"
            })
            .to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(err_scope.status, 403);
        assert_eq!(db.queried, 0);

        // Missing day in snapshot s8 (2026-12-26 absent) -> 404, no silent date substitution.
        let missing_day = read_day_composition(
            &mut db,
            &ctx,
            &json!({
                "asOfDay": "2026-12-21",
                "horizonDays": 30,
                "currency": "RUB",
                "day": "2026-12-26",
                "snapshotId": "s8"
            })
            .to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(missing_day.status, 404);
        assert_eq!(missing_day.code, "aifina.treasury.forecast_day_missing");

        // Mixed currency in trace -> 422 fail-closed.
        let mut mixed_db = FakeSnapTx {
            rows: vec![snap_row(
                "s_mix",
                "2026-12-28",
                json!([{"day": "2026-12-28", "p10": rub(-100), "p50": rub(-100), "p90": rub(-100)}]),
                json!([{
                    "day": "2026-12-28",
                    "reason": "fx_bad",
                    "contribution": {
                        "p10": {"minor": "-100", "currency": "EUR"},
                        "p50": {"minor": "-100", "currency": "EUR"},
                        "p90": {"minor": "-100", "currency": "EUR"}
                    }
                }]),
            )],
            ignore_id_filter: false,
            executed: 0,
            queried: 0,
        };
        let bad_fx = read_day_composition(
            &mut mixed_db,
            &ctx,
            &json!({
                "asOfDay": "2026-12-21",
                "horizonDays": 30,
                "currency": "RUB",
                "day": "2026-12-28",
                "snapshotId": "s_mix"
            })
            .to_string(),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_fx.status, 422);
    }
}
