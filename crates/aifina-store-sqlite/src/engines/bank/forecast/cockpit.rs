//! Thin RU bank wrapper rendering `aifina_studio` owner cockpit from `aifina_treasury` data.
use super::RuForecastRules;
use crate::engines::bank::{statement::StatementStore, storage::encode};
use aifina_analytics::planner::owner_ledger::{HAS_ABNORMAL_BALANCE, MONTH_TO_DATE_PROFIT};
use aifina_core::{ProblemDetails, TenantCtx, WireMoney};
use aifina_studio::{
    axf_compiler::{AxfCompiler, ShellPersona},
    personas::owner_cockpit_schema::{
        CashOutlook, OwnerActionCenter, OwnerAnalytics, OwnerCockpitInput, OwnerComparisonInput,
        OwnerMeasures, PROPOSAL_DECISION_PERMISSION, PROPOSAL_VIEW_PERMISSION, ProposalLine,
        ProposalScope, SignalDatedAmount, owner_cockpit_for_profile, owner_cockpit_schema,
    },
};
pub(crate) use aifina_treasury::adapters::sql::forecast::cockpit::VIEW;
use aifina_treasury::adapters::sql::forecast::cockpit::{
    ComparisonState, SnapshotProvenance, VerifiedCockpitData, load, load_verified,
};
use serde_json::{Value, json};

fn wants_verified_path(args: &Value) -> bool {
    args.get("profile").is_some()
        || args.get("snapshotId").is_some()
        || args.get("includeComparison").is_some()
        || args.get("expectedScope").is_some()
}

fn restricted_note(ctx: &TenantCtx, restricted_minor: Option<i64>, currency: &str) -> String {
    if ctx.visible_direction_ids != "*" {
        return String::new();
    }
    let Some(minor) = restricted_minor else {
        return String::new();
    };
    format!("\nЦелевые средства госконтрактов — {minor} {currency} (в минимальных единицах).")
}

fn map_dated(
    point: Option<aifina_treasury::forecast::cash_gap_engine::DatedAmount>,
) -> Option<SignalDatedAmount> {
    point.map(|p| SignalDatedAmount {
        day: p.day,
        balance: p.amount,
    })
}

fn adapt_verified_to_input(
    ctx: &TenantCtx,
    args: &Value,
    data: &VerifiedCockpitData,
) -> Result<(OwnerCockpitInput, bool, bool, bool), ProblemDetails> {
    if data.org_id != ctx.org_id || data.scope_token != ctx.visible_direction_ids {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Cockpit data scope does not match authenticated context",
        )
        .with_status(403));
    }
    let liquidity = data.liquidity.as_ref().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.treasury.forecast_missing",
            "Liquidity measures unavailable for requested snapshot",
        )
    })?;
    let period_to = data
        .as_of_day
        .checked_add_days(i32::from(data.horizon_days))
        .map_err(|e| ProblemDetails::from_code("aifina.treasury.invalid_period", e.to_string()))?;

    let scope_restricted = ctx.visible_direction_ids != "*";
    let (snapshot_id, first_deficit, minimum, degraded_no_target) = match &data.provenance {
        SnapshotProvenance::VerifiedSnapshot {
            snapshot_id,
            link,
            first_deficit,
            minimum,
            ..
        } => {
            let link_valid = link.org_id == ctx.org_id
                && link.snapshot_id == *snapshot_id
                && link.as_of_day == data.as_of_day
                && link.horizon_days == data.horizon_days
                && link.currency == data.currency
                && link.expected_scope == ctx.visible_direction_ids
                && link.first_deficit == *first_deficit
                && link.minimum == *minimum;
            if link_valid && !snapshot_id.trim().is_empty() {
                (
                    Some(snapshot_id.clone()),
                    map_dated(*first_deficit),
                    map_dated(*minimum),
                    false,
                )
            } else {
                // Fail closed on missing field or scope drift: keep read-only, disable transition.
                (None, None, None, true)
            }
        }
        SnapshotProvenance::LiveUnlinked {
            first_deficit,
            minimum,
            ..
        } => (None, map_dated(*first_deficit), map_dated(*minimum), false),
        SnapshotProvenance::VersionUnavailable { .. } => (None, None, None, true),
    };

    let comparison = match &data.comparison {
        ComparisonState::Available {
            prior_as_of_day,
            measures,
            ..
        } => OwnerComparisonInput::Available {
            prior_day: *prior_as_of_day,
            measures: OwnerMeasures {
                free_cash: measures.free_cash,
                tax_reserve: measures.tax_reserve,
                profit_mtd: measures.profit_mtd,
                forecast_minimum: measures.forecast_minimum,
                overdue_receivables: measures.overdue_receivables,
            },
        },
        ComparisonState::Disabled { reason } => OwnerComparisonInput::Disabled { reason },
        ComparisonState::Unavailable { reason } => OwnerComparisonInput::Unavailable { reason },
    };

    let mut narrative_ru = liquidity.narrative_ru.clone();
    narrative_ru.push_str(&restricted_note(
        ctx,
        data.restricted_minor,
        data.currency.as_str(),
    ));

    let has_profit = data.profit_mtd.is_some();
    let has_overdue = data.overdue_receivables.is_some();
    let zero = WireMoney::new(0, data.currency);
    let input = OwnerCockpitInput {
        org_id: data.org_id.clone(),
        as_of_day: data.as_of_day,
        horizon_days: data.horizon_days,
        period_from: data.as_of_day,
        period_to,
        currency: data.currency,
        snapshot_id,
        permissions_version: args
            .get("permissionsVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        snapshot_unavailable: degraded_no_target,
        scope_restricted,
        free_cash: liquidity.free_cash,
        tax_reserve: liquidity.tax_reserve,
        tax_reserve_short: liquidity.tax_reserve_short,
        profit_mtd: data.profit_mtd.unwrap_or(zero),
        forecast_minimum: liquidity.forecast_minimum,
        overdue_receivables: data.overdue_receivables.unwrap_or(zero),
        accounting_red: data.accounting_red.unwrap_or(false),
        first_deficit,
        minimum,
        narrative_ru,
        comparison,
    };
    Ok((input, has_profit, has_overdue, degraded_no_target))
}

fn render_verified(
    ctx: &TenantCtx,
    args: &Value,
    data: &VerifiedCockpitData,
) -> Result<String, ProblemDetails> {
    if let SnapshotProvenance::VersionUnavailable {
        requested_snapshot_id,
        reason_code,
        message,
        retry_allowed,
    } = &data.provenance
    {
        return encode(&json!({
            "state": "unavailable",
            "orgId": data.org_id,
            "asOfDay": data.as_of_day,
            "horizonDays": data.horizon_days,
            "currency": data.currency,
            "requestedSnapshotId": requested_snapshot_id,
            "reasonCode": reason_code,
            "message": message,
            "retryAllowed": retry_allowed,
            "actionTargets": Value::Null,
            "bindings": {}
        }));
    }
    let (input, has_profit, has_overdue, _degraded) = adapt_verified_to_input(ctx, args, data)?;
    let requested_profile = args
        .get("profile")
        .and_then(Value::as_str)
        .or(Some("signal_targets.v2"));
    let can_confirm = data.confirmation
        && aifina_tax::adapters::dispatch::authorize(ctx, Some("bank.draft.push_signed"), true)
            .is_ok();
    let compiler = AxfCompiler {
        persona: ShellPersona::Owner,
        eligible: &|_| true,
        in_budget: &|_| true,
        pdp: &|id| match id {
            "confirm_draft" => can_confirm,
            "profit_mtd" | "profit_mtd_card" => has_profit,
            "overdue_receivables" | "overdue_receivables_card" => has_overdue,
            _ => true,
        },
    };
    let mut rendered =
        owner_cockpit_for_profile(&compiler, &ctx.org_id, requested_profile, &input)?;
    if args.get("proposalPreview").is_none() {
        return encode(&rendered);
    }
    let mut envelope = serde_json::to_value(&mut rendered)
        .map_err(|e| ProblemDetails::from_code("aifina.studio.invalid_request", e.to_string()))?;
    attach_proposal_preview(ctx, args, &mut envelope)?;
    encode(&envelope)
}

fn attach_proposal_preview(
    ctx: &TenantCtx,
    args: &Value,
    envelope: &mut Value,
) -> Result<(), ProblemDetails> {
    let Some(raw) = args.get("proposalPreview") else {
        return Ok(());
    };
    let can_view =
        aifina_tax::adapters::dispatch::authorize(ctx, Some(PROPOSAL_VIEW_PERMISSION), true)
            .is_ok();
    let invalid_req = |msg: String| {
        ProblemDetails::from_code("aifina.studio.invalid_request", msg).with_status(422)
    };
    let scope: ProposalScope = serde_json::from_value(
        raw.get("scope")
            .cloned()
            .ok_or_else(|| invalid_req("proposalPreview.scope is required".into()))?,
    )
    .map_err(|e| invalid_req(e.to_string()))?;
    let lines: Vec<ProposalLine> = serde_json::from_value(
        raw.get("lines")
            .cloned()
            .ok_or_else(|| invalid_req("proposalPreview.lines is required".into()))?,
    )
    .map_err(|e| invalid_req(e.to_string()))?;
    let preview = OwnerActionCenter::preview_proposal(ctx, scope.clone(), lines.clone(), can_view)?;
    let obj = envelope
        .as_object_mut()
        .ok_or_else(|| invalid_req("cockpit payload must be an object".into()))?;
    obj.insert(
        "proposalPreview".into(),
        serde_json::to_value(&preview).map_err(|e| invalid_req(e.to_string()))?,
    );
    if let Some(prev_raw) = raw.get("previousLines") {
        let prev_lines: Vec<ProposalLine> =
            serde_json::from_value(prev_raw.clone()).map_err(|e| invalid_req(e.to_string()))?;
        let previous =
            OwnerActionCenter::preview_proposal(ctx, scope.clone(), prev_lines, can_view)?;
        let diff = OwnerActionCenter::compare_proposal_revisions(&previous, &preview)?;
        obj.insert(
            "proposalDiff".into(),
            serde_json::to_value(&diff).map_err(|e| invalid_req(e.to_string()))?,
        );
    }
    if let Some(expected_hash) = raw.get("expectedRevisionHash").and_then(Value::as_str) {
        let can_decide = aifina_tax::adapters::dispatch::authorize(
            ctx,
            Some(PROPOSAL_DECISION_PERMISSION),
            true,
        )
        .is_ok();
        let gate = OwnerActionCenter::guard_proposal_decision_from_source(
            ctx,
            expected_hash,
            scope,
            lines,
            can_decide,
        )?;
        obj.insert(
            "proposalDecisionGate".into(),
            serde_json::to_value(&gate).map_err(|e| invalid_req(e.to_string()))?,
        );
    }
    Ok(())
}

pub(crate) async fn read<S: StatementStore>(
    db: &mut S,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, Some("report.mgmt.read"), true)?;
    let args: Value = serde_json::from_str(raw)
        .map_err(|e| ProblemDetails::from_code("aifina.studio.invalid_request", e.to_string()))?;
    if wants_verified_path(&args) {
        let data = load_verified(
            db,
            ctx,
            raw,
            S::BANK_LEDGER_ACCOUNT,
            &RuForecastRules,
            MONTH_TO_DATE_PROFIT,
            HAS_ABNORMAL_BALANCE,
        )
        .await?;
        return render_verified(ctx, &args, &data);
    }

    let data = load(
        db,
        ctx,
        raw,
        S::BANK_LEDGER_ACCOUNT,
        &RuForecastRules,
        MONTH_TO_DATE_PROFIT,
        HAS_ABNORMAL_BALANCE,
    )
    .await?;
    let can_confirm = data.confirmation
        && aifina_tax::adapters::dispatch::authorize(ctx, Some("bank.draft.push_signed"), true)
            .is_ok();
    let compiler = AxfCompiler {
        persona: ShellPersona::Owner,
        eligible: &|_| true,
        in_budget: &|_| true,
        pdp: &|id| id != "confirm_draft" || can_confirm,
    };
    let analytics = OwnerAnalytics {
        org_id: data.org_id,
        as_of_day: data.as_of_day,
        profit_mtd: data.profit_mtd,
        overdue_receivables: data.overdue_receivables,
        comparison: OwnerMeasures {
            free_cash: data.comparison.free_cash,
            tax_reserve: data.comparison.tax_reserve,
            profit_mtd: data.comparison.profit_mtd,
            forecast_minimum: data.comparison.forecast_minimum,
            overdue_receivables: data.comparison.overdue_receivables,
        },
        accounting_red: data.accounting_red,
    };
    let mut cash = CashOutlook {
        as_of_day: data.liquidity.as_of_day,
        currency: data.liquidity.currency,
        free_cash: data.liquidity.free_cash,
        tax_reserve: data.liquidity.tax_reserve,
        tax_reserve_short: data.liquidity.tax_reserve_short,
        forecast_minimum: data.liquidity.forecast_minimum,
        narrative_ru: data.liquidity.narrative_ru,
    };
    cash.narrative_ru.push_str(&restricted_note(
        ctx,
        Some(data.restricted_minor),
        data.currency.as_str(),
    ));
    encode(&owner_cockpit_schema(
        &compiler,
        &ctx.org_id,
        &cash,
        &analytics,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{
        ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, OrgId, SessionId,
        TenantId,
    };
    use aifina_treasury::adapters::sql::forecast::cockpit::{
        CockpitMeasures, DAY_COMPOSITION_VIEW, DrilldownLink, compute_metric_delta,
    };
    use aifina_treasury::forecast::{OwnerLiquidity, cash_gap_engine::DatedAmount};

    fn ctx(visible_direction_ids: &str) -> TenantCtx {
        TenantCtx {
            tenant_id: TenantId::from_parts(1, 0, 1),
            org_id: OrgId::from_parts(1, 0, 10),
            actor_id: ActorId::from_parts(1, 0, 3),
            actor_kind: ActorKind::Human,
            session_id: SessionId::from_parts(1, 0, 4),
            active_role_id: "owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::from_parts(1, 0, 5),
            visible_direction_ids: visible_direction_ids.into(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    fn rub(minor: i64) -> WireMoney {
        WireMoney::new(minor, CurrencyCode::RUB)
    }

    fn day(d: i8) -> BusinessDate {
        BusinessDate::new(2026, 12, d).expect("valid business date")
    }

    fn verified_snap(
        ctx: &TenantCtx,
        id: &str,
        first_day: i8,
        first_minor: i64,
        min_day: i8,
        min_minor: i64,
        include_comparison: bool,
    ) -> VerifiedCockpitData {
        let first_deficit = Some(DatedAmount {
            day: day(first_day),
            amount: rub(first_minor),
        });
        let minimum = Some(DatedAmount {
            day: day(min_day),
            amount: rub(min_minor),
        });
        let comparison = if include_comparison {
            let prior_day = day(14);
            let delta = compute_metric_delta(day(21), prior_day, rub(42_000_000), rub(48_500_000))
                .expect("valid delta");
            ComparisonState::Available {
                prior_as_of_day: prior_day,
                measures: CockpitMeasures {
                    free_cash: rub(48_500_000),
                    tax_reserve: rub(18_000_000),
                    profit_mtd: rub(14_000_000),
                    forecast_minimum: rub(-10_000_000),
                    overdue_receivables: rub(0),
                },
                free_cash_delta: delta,
            }
        } else {
            ComparisonState::Disabled {
                reason: "comparison_disabled",
            }
        };
        let link = DrilldownLink {
            view_key: DAY_COMPOSITION_VIEW,
            org_id: ctx.org_id.clone(),
            snapshot_id: id.into(),
            as_of_day: day(21),
            horizon_days: 30,
            currency: CurrencyCode::RUB,
            scenario: "p50",
            expected_scope: ctx.visible_direction_ids.clone(),
            first_deficit,
            minimum,
        };
        VerifiedCockpitData {
            org_id: ctx.org_id.clone(),
            as_of_day: day(21),
            horizon_days: 30,
            currency: CurrencyCode::RUB,
            scope_token: ctx.visible_direction_ids.clone(),
            profit_mtd: None,
            overdue_receivables: None,
            comparison,
            accounting_red: None,
            liquidity: Some(OwnerLiquidity {
                as_of_day: day(21),
                currency: CurrencyCode::RUB,
                free_cash: rub(42_000_000),
                tax_reserve: rub(18_000_000),
                tax_reserve_short: false,
                forecast_minimum: rub(min_minor),
                // Misleading narrative text proves the adapter never parses dates from text.
                narrative_ru: "Условный текст с неверной датой 15 января.".into(),
            }),
            restricted_minor: Some(5_000_000),
            provenance: SnapshotProvenance::VerifiedSnapshot {
                snapshot_id: id.into(),
                link,
                first_deficit,
                first_deficit_shortfall: Some(rub(-first_minor)),
                minimum,
                completeness_note: "persisted_snapshot_verified",
            },
            confirmation: false,
        }
    }

    #[test]
    fn adapter_preserves_s7_s8_dates_and_halts_on_unavailable_or_mismatch() {
        let owner = ctx("*");
        let args = json!({
            "profile": "signal_targets.v2",
            "permissionsVersion": "p7",
            "asOfDay": "2026-12-21",
        });

        let s7 = verified_snap(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
        let s7_json: Value =
            serde_json::from_str(&render_verified(&owner, &args, &s7).expect("render s7"))
                .expect("json");
        let t7 = &s7_json["bindings"]["forecast_minimum"]["actionTargets"];
        assert_eq!(t7["firstGap"]["snapshotId"], "s7");
        assert_eq!(t7["firstGap"]["day"], "2026-12-26");
        assert_eq!(t7["firstGap"]["label"], "Показать платежи на 26 декабря");
        assert_eq!(t7["minimum"]["snapshotId"], "s7");
        assert_eq!(t7["minimum"]["day"], "2026-12-28");
        assert_eq!(t7["minimum"]["label"], "Показать платежи на 28 декабря");
        assert_eq!(t7["firstGap"]["permissionsVersion"], "p7");
        // Single-metric delta for free_cash preserved without moving comparison date.
        let free7 = &s7_json["bindings"]["free_cash"];
        assert_eq!(free7["comparisonState"]["day"], "2026-12-14");
        assert_eq!(free7["comparisonState"]["delta"]["minor"], "-6500000");
        // Unpinned analytics omitted instead of fabricating zeros.
        assert!(s7_json["bindings"].get("profit_mtd").is_none());
        assert!(s7_json["bindings"].get("overdue_receivables").is_none());

        let s8 = verified_snap(&owner, "s8", 28, -12_000_000, 28, -12_000_000, true);
        let s8_json: Value =
            serde_json::from_str(&render_verified(&owner, &args, &s8).expect("render s8"))
                .expect("json");
        let t8 = &s8_json["bindings"]["forecast_minimum"]["actionTargets"];
        assert_eq!(t8["firstGap"]["snapshotId"], "s8");
        assert_eq!(t8["firstGap"]["day"], "2026-12-28");
        assert_eq!(t8["minimum"]["day"], "2026-12-28");

        // Unavailable snapshot stops drilldown with zero fabricated amounts and zero fallback.
        let unavailable = VerifiedCockpitData {
            org_id: owner.org_id.clone(),
            as_of_day: day(21),
            horizon_days: 30,
            currency: CurrencyCode::RUB,
            scope_token: "*".into(),
            profit_mtd: None,
            overdue_receivables: None,
            comparison: ComparisonState::Unavailable {
                reason: "snapshot_unavailable",
            },
            accounting_red: None,
            liquidity: None,
            restricted_minor: None,
            provenance: SnapshotProvenance::VersionUnavailable {
                requested_snapshot_id: "s7".into(),
                reason_code: "aifina.treasury.forecast_missing",
                message: "Requested snapshot version is unavailable".into(),
                retry_allowed: true,
            },
            confirmation: false,
        };
        let u_json: Value =
            serde_json::from_str(&render_verified(&owner, &args, &unavailable).expect("render"))
                .expect("json");
        assert_eq!(u_json["state"], "unavailable");
        assert_eq!(u_json["requestedSnapshotId"], "s7");
        assert_eq!(u_json["reasonCode"], "aifina.treasury.forecast_missing");
        assert!(u_json["actionTargets"].is_null());

        // Mismatched drilldown link disables transition while keeping compatible read.
        let mut drifted = verified_snap(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
        if let SnapshotProvenance::VerifiedSnapshot { link, .. } = &mut drifted.provenance {
            link.snapshot_id = "s8".into();
        }
        let d_json: Value =
            serde_json::from_str(&render_verified(&owner, &args, &drifted).expect("render"))
                .expect("json");
        assert!(
            d_json["bindings"]["forecast_minimum"]
                .get("actionTargets")
                .is_none()
        );
        assert_eq!(
            d_json["bindings"]["forecast_minimum"]["state"],
            "unavailable"
        );

        // Old source (live unlinked) with new schema emits no drilldown action targets.
        let mut unlinked = verified_snap(&owner, "s7", 26, -2_000_000, 28, -12_000_000, false);
        unlinked.provenance = SnapshotProvenance::LiveUnlinked {
            reason: "live_projection_without_persisted_snapshot",
            first_deficit: Some(DatedAmount {
                day: day(26),
                amount: rub(-2_000_000),
            }),
            first_deficit_shortfall: Some(rub(2_000_000)),
            minimum: Some(DatedAmount {
                day: day(28),
                amount: rub(-12_000_000),
            }),
            retry_allowed: true,
        };
        let l_json: Value =
            serde_json::from_str(&render_verified(&owner, &args, &unlinked).expect("render"))
                .expect("json");
        assert!(
            l_json["bindings"]["forecast_minimum"]
                .get("actionTargets")
                .is_none()
        );
        assert!(l_json["bindings"]["free_cash"].get("comparison").is_none());
        assert_eq!(
            l_json["bindings"]["free_cash"]["comparisonState"]["status"],
            "disabled"
        );
    }

    #[test]
    fn adapter_suppresses_restricted_note_and_legacy_profile_emits_no_targets() {
        for restricted_scope in ["dir_alpha", ""] {
            let restricted_ctx = ctx(restricted_scope);
            let args = json!({
                "profile": "signal_targets.v2",
                "asOfDay": "2026-12-21",
            });
            let data = verified_snap(
                &restricted_ctx,
                "s7",
                26,
                -2_000_000,
                28,
                -12_000_000,
                false,
            );
            let raw = render_verified(&restricted_ctx, &args, &data).expect("render restricted");
            assert!(!raw.contains("5000000"), "scope={restricted_scope}");
            assert!(!raw.contains("госконтрактов"), "scope={restricted_scope}");
            let parsed: Value = serde_json::from_str(&raw).expect("json");
            assert_eq!(parsed["bindings"]["free_cash"]["state"], "restricted");
        }

        // Legacy call with new source omits new drilldown actions.
        let owner = ctx("*");
        let args = json!({
            "profile": "signal_targets.v2",
            "asOfDay": "2026-12-21",
        });
        let legacy_args = json!({ "profile": "legacy.v1", "asOfDay": "2026-12-21" });
        let legacy_data = verified_snap(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
        let legacy_raw = render_verified(&owner, &legacy_args, &legacy_data).expect("legacy");
        assert!(!legacy_raw.contains("open_first_gap"));
        assert!(!legacy_raw.contains("open_minimum"));
        assert!(!legacy_raw.contains("cash.open_due"));
        // Unrestricted owner still sees the restricted cash explanation note.
        assert!(legacy_raw.contains("5000000"));

        // Draft confirmation flag never grants unrelated permissions or bypasses scope mismatch.
        let mut wrong_scope = verified_snap(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
        wrong_scope.confirmation = true;
        wrong_scope.scope_token = "other_dir".into();
        let err = render_verified(&owner, &args, &wrong_scope).expect_err("scope mismatch denied");
        assert_eq!(err.status, 403);
    }

    #[test]
    fn cockpit_proposal_preview_branch_wires_e15_diff_and_role_guards() {
        let owner = ctx("*");
        let data = verified_snap(&owner, "s7", 26, -2_000_000, 28, -12_000_000, true);
        let scope_json = json!({
            "orgId": owner.org_id,
            "periodFrom": "2026-12-01",
            "periodTo": "2026-12-31",
            "basisRef": "stmt_S",
            "currency": "RUB",
        });
        let make_lines = |changed_cat: Option<&str>| -> Value {
            let mut arr = Vec::with_capacity(50);
            for i in 1..=47 {
                let cat = if i == 12 {
                    changed_cat.unwrap_or("expense.operating")
                } else {
                    "expense.operating"
                };
                arr.push(json!({
                    "lineId": format!("line_{i:02}"),
                    "categoryKey": cat,
                    "amount": {"minor": "10000", "currency": "RUB"},
                    "status": "proposed",
                }));
            }
            for i in 48..=50 {
                arr.push(json!({
                    "lineId": format!("line_{i:02}"),
                    "categoryKey": "",
                    "amount": {"minor": "10000", "currency": "RUB"},
                    "status": "excluded",
                    "reason": "ambiguous_category",
                }));
            }
            Value::Array(arr)
        };

        // Legacy call without proposalPreview omits the new branch entirely.
        let legacy_args = json!({"profile": "legacy.v1", "asOfDay": "2026-12-21"});
        let legacy_val: Value =
            serde_json::from_str(&render_verified(&owner, &legacy_args, &data).expect("legacy"))
                .expect("json");
        assert!(legacy_val.get("proposalPreview").is_none());

        // Initial 47 + 3 preview through the real cockpit render path.
        let initial_lines = make_lines(None);
        let initial_args = json!({
            "profile": "signal_targets.v2",
            "asOfDay": "2026-12-21",
            "proposalPreview": { "scope": scope_json, "lines": initial_lines },
        });
        let initial_val: Value = serde_json::from_str(
            &render_verified(&owner, &initial_args, &data).expect("initial preview"),
        )
        .expect("json");
        let p = &initial_val["proposalPreview"];
        assert_eq!(p["consequence"]["totalLines"], 50);
        assert_eq!(p["consequence"]["proposedCount"], 47);
        assert_eq!(p["consequence"]["excludedCount"], 3);
        assert_eq!(p["consequence"]["proposedTotal"]["minor"], "470000");
        assert_eq!(p["consequence"]["excludedTotal"]["minor"], "30000");
        assert_eq!(p["consequence"]["sendsMoney"], false);
        assert_eq!(p["decisionPermission"], PROPOSAL_DECISION_PERMISSION);
        let old_hash = p["revisionHash"].as_str().expect("hash").to_owned();

        // Drift on line_12 with stale expectedRevisionHash returns 409.
        let drifted_lines = make_lines(Some("expense.travel"));
        let stale_args = json!({
            "profile": "signal_targets.v2",
            "asOfDay": "2026-12-21",
            "proposalPreview": {
                "scope": scope_json,
                "lines": drifted_lines,
                "previousLines": initial_lines,
                "expectedRevisionHash": old_hash,
            },
        });
        let stale_err = render_verified(&owner, &stale_args, &data).expect_err("stale 409");
        assert_eq!(stale_err.status, 409);
        assert_eq!(stale_err.code, "aifina.studio.stale_proposal_revision");

        // View-only diff without expectedRevisionHash shows 46 unchanged + 1 changed + 3 excluded.
        let diff_args = json!({
            "profile": "signal_targets.v2",
            "asOfDay": "2026-12-21",
            "proposalPreview": {
                "scope": scope_json,
                "lines": drifted_lines,
                "previousLines": initial_lines,
            },
        });
        let diff_val: Value =
            serde_json::from_str(&render_verified(&owner, &diff_args, &data).expect("diff ok"))
                .expect("json");
        assert_eq!(diff_val["proposalDiff"]["changed"], true);
        assert_eq!(diff_val["proposalDiff"]["requiresReapproval"], true);
        assert_eq!(
            diff_val["proposalDiff"]["unchangedProposed"]
                .as_array()
                .expect("arr")
                .len(),
            46
        );
        assert_eq!(
            diff_val["proposalDiff"]["changedLines"][0]["lineId"],
            "line_12"
        );
        assert_eq!(
            diff_val["proposalDiff"]["changedLines"][0]["returnedForReview"],
            true
        );

        // Retry with 46 unchanged + 3 excluded succeeds with sendsMoney=false.
        let mut batch_46 = diff_val["proposalDiff"]["unchangedProposed"]
            .as_array()
            .expect("unchanged")
            .clone();
        batch_46.extend(
            diff_val["proposalDiff"]["excluded"]
                .as_array()
                .expect("excluded")
                .clone(),
        );
        let batch_preview_args = json!({
            "profile": "signal_targets.v2",
            "asOfDay": "2026-12-21",
            "proposalPreview": { "scope": scope_json, "lines": batch_46 },
        });
        let batch_preview_val: Value = serde_json::from_str(
            &render_verified(&owner, &batch_preview_args, &data).expect("batch 46 preview"),
        )
        .expect("json");
        let batch_hash = batch_preview_val["proposalPreview"]["revisionHash"]
            .as_str()
            .expect("hash")
            .to_owned();
        let approve_args = json!({
            "profile": "signal_targets.v2",
            "asOfDay": "2026-12-21",
            "proposalPreview": {
                "scope": scope_json,
                "lines": batch_46,
                "expectedRevisionHash": batch_hash,
            },
        });
        let approved_val: Value =
            serde_json::from_str(&render_verified(&owner, &approve_args, &data).expect("gate 46"))
                .expect("json");
        assert_eq!(approved_val["proposalDecisionGate"]["proposedCount"], 46);
        assert_eq!(approved_val["proposalDecisionGate"]["excludedCount"], 3);
        assert_eq!(approved_val["proposalDecisionGate"]["sendsMoney"], false);

        // Viewer without bank.draft.push_signed is denied on decision (403).
        let mut viewer = ctx("*");
        viewer.active_role_id = "viewer".into();
        let viewer_err =
            render_verified(&viewer, &approve_args, &data).expect_err("viewer decide denied");
        assert_eq!(viewer_err.status, 403);

        // AI actor is denied on decision (403).
        let mut ai_ctx = ctx("*");
        ai_ctx.actor_kind = ActorKind::Ai;
        let ai_err = render_verified(&ai_ctx, &approve_args, &data).expect_err("ai denied");
        assert_eq!(ai_err.status, 403);
        assert_eq!(ai_err.code, "aifina.auth.ai_execution_forbidden");
    }
}
