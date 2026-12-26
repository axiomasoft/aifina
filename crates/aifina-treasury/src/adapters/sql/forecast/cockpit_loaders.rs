//! Verified persisted-snapshot and live unlinked cockpit loaders.
use super::super::super::helpers::{field, optional_row};
use super::super::{ForecastTaxRules, inputs, number};
use super::verify::{
    base_evidence, current_analytics_from_inputs, excluded_currencies, incomplete_reasons,
    latest_source_date, parse_daily_series, parse_optional_day, resolve_prior_comparison,
    restricted_minor_in_currency, snapshot_free_cash, unlinked_preliminary_narrative,
    verify_trace_reconciliation,
};
use super::{
    ComparisonState, DAY_COMPOSITION_VIEW, DrilldownLink, SnapshotProvenance,
    SnapshotVerificationEvidence, VerifiedCockpitData,
};
use crate::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, OwnerLiquidity, owner_liquidity::liquidity,
};
use aifina_core::{Money, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::DualDbSqlTx;

pub(super) fn unavailable_cockpit(
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    confirmation: bool,
    requested_snapshot_id: String,
    reason_code: &'static str,
    message: impl Into<String>,
) -> VerifiedCockpitData {
    VerifiedCockpitData {
        org_id: ctx.org_id.clone(),
        as_of_day: q.as_of_day,
        horizon_days: q.horizon_days,
        currency: q.currency,
        scope_token: ctx.visible_direction_ids.clone(),
        profit_mtd: None,
        overdue_receivables: None,
        comparison: ComparisonState::Unavailable {
            reason: "snapshot_unavailable",
        },
        accounting_red: None,
        liquidity: None,
        restricted_minor: None,
        provenance: SnapshotProvenance::VersionUnavailable {
            requested_snapshot_id,
            reason_code,
            message: message.into(),
            retry_allowed: true,
        },
        confirmation,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "single transaction binds snapshot verification, completeness, analytics and comparison"
)]
pub(super) async fn load_verified_snapshot(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    requested_id: String,
    include_comparison: bool,
    confirmation: bool,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
    has_abnormal_balance_sql: &str,
) -> Result<(VerifiedCockpitData, SnapshotVerificationEvidence), ProblemDetails> {
    let mut evidence = base_evidence(ctx, q, rules);
    let fail = |mut ev: SnapshotVerificationEvidence, code: &'static str, msg: String| {
        ev.confident_conclusion_allowed = false;
        ev.drilldown_allowed = false;
        (
            unavailable_cockpit(ctx, q, confirmation, requested_id.clone(), code, msg),
            ev,
        )
    };
    let maybe_row = optional_row(
        db,
        "SELECT id, CAST(free_cash_b0_minor AS TEXT) AS opening, CAST(ens_upcoming_reserve_minor AS TEXT) AS reserve,
         CAST(min_balance_p50_minor AS TEXT) AS median, first_gap_p50_day,
         daily_series_jcs, narrative_summary_ru, drilldown_trace_jcs
         FROM trs_cash_forecast_snap
         WHERE org_id=$1 AND currency_code=$2 AND as_of_day=$3 AND horizon_days=$4 AND id=$5",
        vec![
            ctx.org_id.as_str().into(),
            q.currency.as_str().into(),
            q.as_of_day.to_string().into(),
            i64::from(q.horizon_days).into(),
            requested_id.clone().into(),
        ],
    )
    .await?
    .map(|r| r.to_text_map());

    let Some(row) = maybe_row else {
        return Ok(fail(
            evidence,
            "aifina.treasury.forecast_missing",
            "Requested snapshot version is unavailable; refresh the full forecast before expanding"
                .into(),
        ));
    };
    let returned_id = field(&row, "id")?;
    if returned_id != requested_id {
        return Ok(fail(
            evidence,
            "aifina.treasury.snapshot_version_changed",
            format!(
                "Snapshot version changed (requested {requested_id}, received {returned_id}); refresh the full forecast"
            ),
        ));
    }

    let opening_minor = number(&row, "opening")?;
    let reserve_minor = number(&row, "reserve")?;
    let header_min = WireMoney::new(number(&row, "median")?, q.currency);
    let header_first_gap = parse_optional_day(&row, "first_gap_p50_day")?;
    let series = match parse_daily_series(field(&row, "daily_series_jcs")?) {
        Ok(s) => s,
        Err(err) => {
            return Ok(fail(
                evidence,
                "aifina.treasury.series_header_mismatch",
                err.detail,
            ));
        }
    };
    let keys = match CashGapForecastEngine::verify_series_header_for_horizon(
        &series,
        q.as_of_day,
        q.horizon_days,
        q.currency,
        WireMoney::new(opening_minor, q.currency),
        header_min,
        header_first_gap,
    ) {
        Ok(k) => k,
        Err(err) => {
            return Ok(fail(
                evidence,
                "aifina.treasury.series_header_mismatch",
                err.detail,
            ));
        }
    };
    evidence.series_verified = true;

    let trace = match verify_trace_reconciliation(
        q.as_of_day,
        q.currency,
        opening_minor,
        &series,
        field(&row, "drilldown_trace_jcs")?,
    ) {
        Ok(t) => t,
        Err(err) => {
            return Ok(fail(
                evidence,
                "aifina.treasury.series_trace_mismatch",
                err.detail,
            ));
        }
    };
    evidence.trace_reconciled = true;

    let (live_inputs, report) = match inputs::load_with_completeness(
        db,
        ctx,
        q,
        bank_ledger_account,
        rules,
        true,
        &[],
        &[],
    )
    .await
    {
        Ok(v) => v,
        Err(err) if err.status == 403 => return Err(err),
        Err(err) => {
            evidence
                .completeness_reasons
                .push("aifina.treasury.source_incomplete");
            return Ok(fail(
                evidence,
                "aifina.treasury.source_incomplete",
                format!(
                    "Cannot confirm snapshot completeness ({}); refresh after source confirmation",
                    err.detail
                ),
            ));
        }
    };
    evidence.source_as_of = latest_source_date(&report);
    evidence.excluded_currencies = excluded_currencies(&report);
    if !report.confident_conclusion_allowed {
        evidence.completeness_reasons = incomplete_reasons(&report);
        let msg = format!(
            "Snapshot completeness is unconfirmed (reasons: {})",
            evidence.completeness_reasons.join(", ")
        );
        return Ok(fail(evidence, "aifina.treasury.source_incomplete", msg));
    }
    evidence.completeness_confident = true;
    evidence.snapshot_id = Some(returned_id.to_owned());
    evidence.confident_conclusion_allowed = true;
    evidence.drilldown_allowed = true;

    let (free_cash, tax_reserve_short) = snapshot_free_cash(
        q.as_of_day,
        q.currency,
        opening_minor,
        reserve_minor,
        &trace,
    )?;
    let (profit_mtd, overdue_receivables) =
        current_analytics_from_inputs(db, ctx, q, &live_inputs, month_to_date_profit_sql)
            .await
            .map(|(p, o)| (Some(p), Some(o)))
            .unwrap_or((None, None));
    let restricted_minor = restricted_minor_in_currency(&live_inputs, q.currency).ok();
    let accounting_red = db
        .query_rows(
            has_abnormal_balance_sql,
            vec![
                ctx.org_id.as_str().into(),
                q.currency.as_str().into(),
                q.as_of_day.to_string().into(),
            ],
        )
        .await
        .ok()
        .map(|rows| !rows.is_empty());
    let comparison = if include_comparison {
        resolve_prior_comparison(
            db,
            ctx,
            q,
            free_cash,
            bank_ledger_account,
            rules,
            month_to_date_profit_sql,
        )
        .await?
    } else {
        ComparisonState::Disabled {
            reason: "comparison_disabled",
        }
    };
    let link = DrilldownLink {
        view_key: DAY_COMPOSITION_VIEW,
        org_id: ctx.org_id.clone(),
        snapshot_id: returned_id.to_owned(),
        as_of_day: q.as_of_day,
        horizon_days: q.horizon_days,
        currency: q.currency,
        scenario: "p50",
        expected_scope: ctx.visible_direction_ids.clone(),
        first_deficit: keys.first_deficit,
        minimum: keys.minimum,
    };
    let data = VerifiedCockpitData {
        org_id: ctx.org_id.clone(),
        as_of_day: q.as_of_day,
        horizon_days: q.horizon_days,
        currency: q.currency,
        scope_token: ctx.visible_direction_ids.clone(),
        profit_mtd,
        overdue_receivables,
        comparison,
        accounting_red,
        liquidity: Some(OwnerLiquidity {
            as_of_day: q.as_of_day,
            currency: q.currency,
            free_cash,
            tax_reserve: WireMoney::new(reserve_minor, q.currency),
            tax_reserve_short,
            forecast_minimum: header_min,
            narrative_ru: field(&row, "narrative_summary_ru")?.to_owned(),
        }),
        restricted_minor,
        provenance: SnapshotProvenance::VerifiedSnapshot {
            snapshot_id: returned_id.to_owned(),
            link,
            first_deficit: keys.first_deficit,
            first_deficit_shortfall: keys.first_deficit_shortfall,
            minimum: keys.minimum,
            completeness_note: "persisted_snapshot_verified",
        },
        confirmation,
    };
    Ok((data, evidence))
}

#[expect(
    clippy::too_many_arguments,
    reason = "single transaction evaluates live unlinked projection with completeness guards"
)]
pub(super) async fn load_live_unlinked(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    include_comparison: bool,
    confirmation: bool,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    month_to_date_profit_sql: &str,
    has_abnormal_balance_sql: &str,
) -> Result<(VerifiedCockpitData, SnapshotVerificationEvidence), ProblemDetails> {
    let mut evidence = base_evidence(ctx, q, rules);
    let (live_inputs, report) = match inputs::load_with_completeness(
        db,
        ctx,
        q,
        bank_ledger_account,
        rules,
        true,
        &[],
        &[],
    )
    .await
    {
        Ok(v) => v,
        Err(err) if err.status == 403 => return Err(err),
        Err(_err) => {
            evidence
                .completeness_reasons
                .push("aifina.treasury.source_incomplete");
            return Ok((
                VerifiedCockpitData {
                    org_id: ctx.org_id.clone(),
                    as_of_day: q.as_of_day,
                    horizon_days: q.horizon_days,
                    currency: q.currency,
                    scope_token: ctx.visible_direction_ids.clone(),
                    profit_mtd: None,
                    overdue_receivables: None,
                    comparison: ComparisonState::Unavailable {
                        reason: "source_incomplete",
                    },
                    accounting_red: None,
                    liquidity: None,
                    restricted_minor: None,
                    provenance: SnapshotProvenance::LiveUnlinked {
                        reason: "source_incomplete_unverified",
                        first_deficit: None,
                        first_deficit_shortfall: None,
                        minimum: None,
                        retry_allowed: true,
                    },
                    confirmation,
                },
                evidence,
            ));
        }
    };
    evidence.source_as_of = latest_source_date(&report);
    evidence.excluded_currencies = excluded_currencies(&report);
    if !report.confident_conclusion_allowed {
        evidence.completeness_reasons = incomplete_reasons(&report);
        return Ok((
            VerifiedCockpitData {
                org_id: ctx.org_id.clone(),
                as_of_day: q.as_of_day,
                horizon_days: q.horizon_days,
                currency: q.currency,
                scope_token: ctx.visible_direction_ids.clone(),
                profit_mtd: None,
                overdue_receivables: None,
                comparison: ComparisonState::Unavailable {
                    reason: "source_incomplete",
                },
                accounting_red: None,
                liquidity: None,
                restricted_minor: None,
                provenance: SnapshotProvenance::LiveUnlinked {
                    reason: "source_incomplete_unverified",
                    first_deficit: None,
                    first_deficit_shortfall: None,
                    minimum: None,
                    retry_allowed: true,
                },
                confirmation,
            },
            evidence,
        ));
    }

    evidence.completeness_confident = true;
    let (profit_mtd, overdue_receivables) =
        current_analytics_from_inputs(db, ctx, q, &live_inputs, month_to_date_profit_sql).await?;
    let (forecast, keys) = CashGapForecastEngine::project_with_key_dates(
        &ctx.org_id,
        q,
        &live_inputs,
        Money::zero(q.currency),
    )?;
    let (free_cash, tax_reserve_short) = liquidity(q.as_of_day, &forecast)?;
    let restricted_minor = restricted_minor_in_currency(&live_inputs, q.currency)?;
    let exceptions = db
        .query_rows(
            has_abnormal_balance_sql,
            vec![
                ctx.org_id.as_str().into(),
                q.currency.as_str().into(),
                q.as_of_day.to_string().into(),
            ],
        )
        .await?;
    let comparison = if include_comparison {
        resolve_prior_comparison(
            db,
            ctx,
            q,
            free_cash,
            bank_ledger_account,
            rules,
            month_to_date_profit_sql,
        )
        .await?
    } else {
        ComparisonState::Disabled {
            reason: "comparison_disabled",
        }
    };
    // Live unlinked projection never issues a drilldown link or a confident sufficiency claim.
    evidence.confident_conclusion_allowed = false;
    evidence.drilldown_allowed = false;
    Ok((
        VerifiedCockpitData {
            org_id: ctx.org_id.clone(),
            as_of_day: q.as_of_day,
            horizon_days: q.horizon_days,
            currency: q.currency,
            scope_token: ctx.visible_direction_ids.clone(),
            profit_mtd: Some(profit_mtd),
            overdue_receivables: Some(overdue_receivables),
            comparison,
            accounting_red: Some(!exceptions.is_empty()),
            liquidity: Some(OwnerLiquidity {
                as_of_day: q.as_of_day,
                currency: q.currency,
                free_cash,
                tax_reserve: forecast.ens_upcoming_reserve,
                tax_reserve_short,
                forecast_minimum: forecast.min_balance.p50,
                narrative_ru: unlinked_preliminary_narrative(keys.first_deficit),
            }),
            restricted_minor: Some(restricted_minor),
            provenance: SnapshotProvenance::LiveUnlinked {
                reason: "live_projection_without_persisted_snapshot",
                first_deficit: keys.first_deficit,
                first_deficit_shortfall: keys.first_deficit_shortfall,
                minimum: keys.minimum,
                retry_allowed: true,
            },
            confirmation,
        },
        evidence,
    ))
}
