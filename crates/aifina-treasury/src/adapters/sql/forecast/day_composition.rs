//! Snapshot-pinned, paginated day composition read and reconciled export.
use super::super::helpers::{field, invalid, optional_row, scope};
use super::cockpit::DAY_COMPOSITION_VIEW;
use super::{authorized, number, read};
use aifina_core::{BusinessDate, CurrencyCode, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::{DualDbSqlTx, QueryRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const PURPOSE_DAY_COMPOSITION: &str = "cash_day_composition";
const SCENARIO_P50: &str = "p50";

/// Explicit reader profile allowing rollback from pinned day composition to legacy latest read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ForecastReadProfile {
    /// Legacy latest-snapshot read (`forecast::read`).
    LegacyLatest,
    /// Pinned, scope/epoch-checked day composition read (`read_day_composition`).
    PinnedDayComposition,
}

/// Dispatch forecast read through the selected profile while preserving `read()` compatibility.
pub async fn read_for_profile(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
    profile: ForecastReadProfile,
) -> Result<String, ProblemDetails> {
    match profile {
        ForecastReadProfile::LegacyLatest => read(db, ctx, raw).await,
        ForecastReadProfile::PinnedDayComposition => read_day_composition(db, ctx, raw).await,
    }
}

/// Request for a snapshot-pinned, paginated day composition read.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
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
    /// Pinned snapshot ID. Mandatory for continuation (`offset > 0`) and export.
    #[serde(default)]
    pub snapshot_id: Option<String>,
    /// Optional expected visibility scope token (must match `ctx.visible_direction_ids`).
    #[serde(default)]
    pub expected_scope: Option<String>,
    /// Optional expected policy epoch (must match `ctx.policy_epoch`).
    #[serde(default)]
    pub expected_policy_epoch: Option<u64>,
    /// Optional expected organization identifier (must match `ctx.org_id`).
    #[serde(default)]
    pub expected_org_id: Option<String>,
    /// Optional expected read purpose (`cash_day_composition`).
    #[serde(default)]
    pub expected_purpose: Option<String>,
    /// Optional expected scenario (`p50`).
    #[serde(default)]
    pub expected_scenario: Option<String>,
    /// Zero-based pagination offset for matching day trace entries.
    #[serde(default)]
    pub offset: usize,
    /// Maximum trace entries to return in one page (`1..=500`).
    #[serde(default = "default_page_limit")]
    pub limit: usize,
}

impl TryFrom<&DayCompositionQuery> for QueryRequest {
    type Error = ProblemDetails;

    fn try_from(query: &DayCompositionQuery) -> Result<Self, Self::Error> {
        if !matches!(query.horizon_days, 30 | 90) {
            return Err(invalid("Expected a 30 or 90 day forecast"));
        }
        if query.limit == 0 || query.limit > 500 {
            return Err(invalid("Expected page limit between 1 and 500"));
        }
        Ok(Self {
            view_key: DAY_COMPOSITION_VIEW.into(),
            filters: serde_json::to_value(query).map_err(invalid)?,
            cursor: None,
            limit: query.limit.min(u32::MAX as usize) as u32,
        })
    }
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

fn validate_context_guards(ctx: &TenantCtx, q: &DayCompositionQuery) -> Result<(), ProblemDetails> {
    if !matches!(q.horizon_days, 30 | 90) {
        return Err(invalid("Expected a 30 or 90 day forecast"));
    }
    if q.limit == 0 || q.limit > 500 {
        return Err(invalid("Expected page limit between 1 and 500"));
    }
    if let Some(expected_org) = q.expected_org_id.as_deref()
        && expected_org != ctx.org_id.as_str()
    {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Requested organization does not match authorized tenant context",
        )
        .with_status(403));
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
    if let Some(expected_epoch) = q.expected_policy_epoch
        && expected_epoch != ctx.policy_epoch
    {
        return Err(ProblemDetails::from_code(
            "aifina.authz.policy_epoch_mismatch",
            format!(
                "Policy epoch changed (expected {expected_epoch}, current {}); refresh the full forecast",
                ctx.policy_epoch
            ),
        )
        .with_status(403));
    }
    if let Some(purpose) = q.expected_purpose.as_deref()
        && purpose != PURPOSE_DAY_COMPOSITION
    {
        return Err(invalid(format!(
            "Unsupported purpose {purpose}; expected {PURPOSE_DAY_COMPOSITION}"
        )));
    }
    if let Some(scenario) = q.expected_scenario.as_deref()
        && scenario != SCENARIO_P50
    {
        return Err(invalid(format!(
            "Unsupported scenario {scenario}; expected {SCENARIO_P50}"
        )));
    }
    let pinned = q.snapshot_id.as_deref().map(str::trim);
    if matches!(pinned, Some("")) {
        return Err(invalid("snapshotId must not be empty"));
    }
    if q.offset > 0 && pinned.is_none() {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.snapshot_pin_required",
            "snapshotId is required when continuing pagination (offset > 0)",
        )
        .with_status(422));
    }
    Ok(())
}

/// Read a single day's authorized composition from a forecast snapshot without mixing versions.
///
/// Guarantees:
/// - Verifies `read_sensitive`, full org scope, `expected_org_id`, `expected_scope`,
///   `expected_policy_epoch`, `expected_purpose`, and `expected_scenario` before reading rows.
/// - Requires non-empty `snapshot_id` for continuation (`offset > 0`).
/// - Returns `409` (`aifina.treasury.snapshot_version_changed`) if a different snapshot is returned.
/// - Returns `404` (`aifina.treasury.forecast_missing` / `forecast_day_missing`) on absence.
/// - Rejects out-of-range offsets (`422`) rather than reporting `complete: true` on an empty slice.
/// - Never creates or modifies snapshots.
pub async fn read_day_composition(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    let q: DayCompositionQuery = serde_json::from_str(raw).map_err(invalid)?;
    validate_context_guards(ctx, &q)?;
    scope(db, ctx).await?;

    let (sql, args) = if let Some(pinned) = q.snapshot_id.as_deref().map(str::trim) {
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
                pinned.into(),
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

    let snapshot_start_minor = number(&row, "opening")?;
    let money =
        |key| -> Result<_, ProblemDetails> { Ok(WireMoney::new(number(&row, key)?, q.currency)) };
    let parse_json = |key| serde_json::from_str::<Value>(field(&row, key)?).map_err(invalid);
    let series_val = parse_json("daily_series_jcs")?;
    let trace_val = parse_json("drilldown_trace_jcs")?;
    let target_day_str = q.day.to_string();

    let series = series_val
        .as_array()
        .ok_or_else(|| invalid("daily_series_jcs must be an array"))?;

    let mut target_idx: Option<usize> = None;
    let mut minimum_day: Option<&str> = None;
    let mut minimum_minor: Option<i64> = None;
    for (idx, item) in series.iter().enumerate() {
        let day_str = item["day"].as_str().unwrap_or("");
        let p50 = validate_money_currency(&item["p50"], q.currency, &format!("series[{idx}].p50"))?;
        if minimum_minor.is_none_or(|best| p50 < best)
            || (minimum_minor == Some(p50) && minimum_day.is_some_and(|d| day_str < d))
        {
            minimum_minor = Some(p50);
            minimum_day = Some(day_str);
        }
        if day_str == target_day_str.as_str() {
            target_idx = Some(idx);
        }
    }

    let idx = target_idx.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.treasury.forecast_day_missing",
            format!("Day {target_day_str} is not present in snapshot {returned_id}"),
        )
        .with_status(404)
    })?;
    let day_point = &series[idx];
    let day_opening_minor = if idx > 0 {
        validate_money_currency(
            &series[idx - 1]["p50"],
            q.currency,
            &format!("series[{}].p50", idx - 1),
        )?
    } else {
        snapshot_start_minor
    };
    let close_p10 = validate_money_currency(&day_point["p10"], q.currency, "dayClose.p10")?;
    let close_p50 = validate_money_currency(&day_point["p50"], q.currency, "dayClose.p50")?;
    let close_p90 = validate_money_currency(&day_point["p90"], q.currency, "dayClose.p90")?;

    let mut matching_rows: Vec<(i64, Value)> = Vec::new();
    let mut day_net_flow_minor: i64 = 0;
    for (trace_idx, item) in trace_val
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
            &format!("trace[{trace_idx}].p10"),
        )?;
        let p50 = validate_money_currency(
            &item["contribution"]["p50"],
            q.currency,
            &format!("trace[{trace_idx}].p50"),
        )?;
        let _ = validate_money_currency(
            &item["contribution"]["p90"],
            q.currency,
            &format!("trace[{trace_idx}].p90"),
        )?;
        day_net_flow_minor = day_net_flow_minor
            .checked_add(p50)
            .ok_or_else(|| invalid("day flow overflow"))?;
        matching_rows.push((p50, item.clone()));
    }

    let total_count = matching_rows.len();
    if (total_count == 0 && q.offset > 0) || (total_count > 0 && q.offset >= total_count) {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.invalid_pagination_offset",
            format!(
                "Pagination offset {} is out of bounds for {total_count} rows",
                q.offset
            ),
        )
        .with_status(422));
    }
    let start = q.offset;
    let end = start.saturating_add(q.limit).min(total_count);
    let mut page_net_flow_minor: i64 = 0;
    let mut page_items: Vec<Value> = Vec::with_capacity(end.saturating_sub(start));
    for (p50, item) in &matching_rows[start..end] {
        page_net_flow_minor = page_net_flow_minor
            .checked_add(*p50)
            .ok_or_else(|| invalid("page flow overflow"))?;
        page_items.push(item.clone());
    }
    let has_more = end < total_count;
    let snapshot_start = WireMoney::new(snapshot_start_minor, q.currency);

    super::super::helpers::encode_value(&json!({
        "snapshotId": returned_id,
        "orgId": ctx.org_id,
        "permissionsVersion": format!("p{}", ctx.policy_epoch),
        "asOfDay": q.as_of_day,
        "horizonDays": q.horizon_days,
        "currency": q.currency,
        "day": q.day,
        "policyEpoch": ctx.policy_epoch,
        "scope": ctx.visible_direction_ids,
        "purpose": PURPOSE_DAY_COMPOSITION,
        "scenario": SCENARIO_P50,
        "openingBalance": snapshot_start,
        "snapshotStartBalance": snapshot_start,
        "dayOpeningBalance": WireMoney::new(day_opening_minor, q.currency),
        "ensUpcomingReserve": money("reserve")?,
        "minBalance": {"p10": money("low")?, "p50": money("median")?, "p90": money("high")?},
        "firstGapDays": [row.get("first_gap_p10_day"), row.get("first_gap_p50_day"), row.get("first_gap_p90_day")],
        "firstGapDay": row.get("first_gap_p50_day"),
        "minimumDay": minimum_day,
        "minimumAmount": minimum_minor.map(|m| WireMoney::new(m, q.currency)),
        "dayClose": {
            "p10": WireMoney::new(close_p10, q.currency),
            "p50": WireMoney::new(close_p50, q.currency),
            "p90": WireMoney::new(close_p90, q.currency),
        },
        "dayNetFlow": WireMoney::new(day_net_flow_minor, q.currency),
        "pageNetFlow": WireMoney::new(page_net_flow_minor, q.currency),
        "totalCount": total_count,
        "offset": start,
        "endOffset": end,
        "limit": q.limit,
        "hasMore": has_more,
        "complete": !has_more,
        "items": page_items,
    }))
}

/// Export the full authorized composition of a single day across pages under one pinned snapshot.
///
/// Aborts with `409` (`aifina.treasury.snapshot_version_changed`) and returns zero partial payload
/// if the snapshot id, total count, day totals, or policy epoch drift between pages.
pub async fn export_day_composition(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    authorized(ctx)?;
    let mut q: DayCompositionQuery = serde_json::from_str(raw).map_err(invalid)?;
    let pinned_id = q
        .snapshot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.treasury.snapshot_pin_required",
                "snapshotId is required to export day composition without mixing versions",
            )
            .with_status(422)
        })?
        .to_owned();
    q.expected_policy_epoch = Some(q.expected_policy_epoch.unwrap_or(ctx.policy_epoch));
    q.expected_scope
        .get_or_insert_with(|| ctx.visible_direction_ids.clone());
    q.expected_org_id
        .get_or_insert_with(|| ctx.org_id.as_str().to_owned());
    q.expected_purpose
        .get_or_insert_with(|| PURPOSE_DAY_COMPOSITION.to_owned());
    q.expected_scenario
        .get_or_insert_with(|| SCENARIO_P50.to_owned());
    validate_context_guards(ctx, &q)?;

    let page_limit = q.limit;
    let mut offset = 0usize;
    let mut all_items: Vec<Value> = Vec::new();
    let mut reconciled_minor: i64 = 0;
    let mut header: Option<(usize, i64, Value, Value)> = None;

    loop {
        let req_json = json!({
            "asOfDay": q.as_of_day,
            "horizonDays": q.horizon_days,
            "currency": q.currency,
            "day": q.day,
            "snapshotId": pinned_id,
            "expectedScope": q.expected_scope,
            "expectedPolicyEpoch": q.expected_policy_epoch,
            "expectedOrgId": q.expected_org_id,
            "expectedPurpose": q.expected_purpose,
            "expectedScenario": q.expected_scenario,
            "offset": offset,
            "limit": page_limit,
        })
        .to_string();
        let page_str = read_day_composition(db, ctx, &req_json).await?;
        let page: Value = serde_json::from_str(&page_str).map_err(invalid)?;

        if page["snapshotId"].as_str() != Some(pinned_id.as_str()) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.snapshot_version_changed",
                "Snapshot version changed during export; partial file discarded",
            )
            .with_status(409));
        }
        let total = page["totalCount"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| invalid("invalid totalCount in day composition page"))?;
        let day_net_minor = validate_money_currency(&page["dayNetFlow"], q.currency, "dayNetFlow")?;
        let day_open = page["dayOpeningBalance"].clone();
        let day_close = page["dayClose"]["p50"].clone();

        if let Some((exp_total, exp_net, exp_open, exp_close)) = &header {
            if total != *exp_total
                || day_net_minor != *exp_net
                || day_open != *exp_open
                || day_close != *exp_close
            {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.snapshot_version_changed",
                    "Snapshot totals drifted between export pages; partial file discarded",
                )
                .with_status(409));
            }
        } else {
            header = Some((total, day_net_minor, day_open, day_close));
        }

        let items = page["items"]
            .as_array()
            .ok_or_else(|| invalid("items must be an array"))?;
        for item in items {
            let p50 = validate_money_currency(
                &item["contribution"]["p50"],
                q.currency,
                "export.item.p50",
            )?;
            reconciled_minor = reconciled_minor
                .checked_add(p50)
                .ok_or_else(|| invalid("export total overflow"))?;
            all_items.push(item.clone());
        }

        if page["hasMore"].as_bool() != Some(true) {
            let (exp_total, exp_net, exp_open, exp_close) =
                header.ok_or_else(|| invalid("missing export header"))?;
            if page["complete"].as_bool() != Some(true)
                || all_items.len() != exp_total
                || reconciled_minor != exp_net
            {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.export_incomplete",
                    "Day composition export failed completeness reconciliation",
                )
                .with_status(409));
            }
            return super::super::helpers::encode_value(&json!({
                "snapshotId": pinned_id,
                "asOfDay": q.as_of_day,
                "horizonDays": q.horizon_days,
                "currency": q.currency,
                "day": q.day,
                "policyEpoch": ctx.policy_epoch,
                "scope": ctx.visible_direction_ids,
                "purpose": PURPOSE_DAY_COMPOSITION,
                "scenario": SCENARIO_P50,
                "dayOpeningBalance": exp_open,
                "dayNetFlow": WireMoney::new(reconciled_minor, q.currency),
                "dayClose": exp_close,
                "totalCount": exp_total,
                "complete": true,
                "items": all_items,
            }));
        }
        offset = offset.saturating_add(items.len());
    }
}
