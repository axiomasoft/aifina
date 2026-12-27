//! Thin RU bank wrapper rendering `aifina_studio` owner cockpit from `aifina_treasury` data.
#[path = "cockpit_adapter.rs"]
mod adapter;

use super::RuForecastRules;
use crate::engines::bank::{statement::StatementStore, storage::encode};
use adapter::{
    adapt_verified_to_input, attach_provenance, encode_unavailable,
    validate_client_permissions_version, wants_verified_path,
};
use aifina_analytics::planner::owner_ledger::{HAS_ABNORMAL_BALANCE, MONTH_TO_DATE_PROFIT};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_studio::{
    axf_compiler::{AxfCompiler, ShellPersona},
    personas::owner_cockpit_schema::{
        CashOutlook, CockpitProfile, OwnerActionCenter, OwnerAnalytics, OwnerMeasures,
        PROPOSAL_DECISION_PERMISSION, PROPOSAL_VIEW_PERMISSION, ProposalLine, ProposalScope,
        owner_cockpit_for_profile, owner_cockpit_schema, parse_cockpit_profile,
    },
};
pub(crate) use aifina_treasury::adapters::sql::forecast::cockpit::VIEW;
use aifina_treasury::adapters::sql::forecast::cockpit::{
    SnapshotProvenance, SnapshotVerificationEvidence, VerifiedCockpitData, load,
    load_verified_with_evidence,
};
use serde_json::Value;

pub(super) fn restricted_note(
    ctx: &TenantCtx,
    restricted_minor: Option<i64>,
    currency: &str,
) -> String {
    if ctx.visible_direction_ids != "*" {
        return String::new();
    }
    let Some(minor) = restricted_minor else {
        return String::new();
    };
    format!("\nЦелевые средства госконтрактов — {minor} {currency} (в минимальных единицах).")
}

fn render_verified(
    ctx: &TenantCtx,
    args: &Value,
    data: &VerifiedCockpitData,
    evidence: &SnapshotVerificationEvidence,
) -> Result<String, ProblemDetails> {
    if let SnapshotProvenance::VersionUnavailable {
        requested_snapshot_id,
        reason_code,
        message,
        retry_allowed,
    } = &data.provenance
    {
        return encode_unavailable(
            ctx,
            data,
            evidence,
            "version_unavailable",
            Some(requested_snapshot_id.as_str()),
            reason_code,
            message,
            *retry_allowed,
        );
    }
    if data.liquidity.is_none()
        && let SnapshotProvenance::LiveUnlinked {
            reason,
            retry_allowed,
            ..
        } = &data.provenance
    {
        return encode_unavailable(
            ctx,
            data,
            evidence,
            "live_unlinked",
            None,
            reason,
            "Forecast sources are incomplete or unavailable; refresh before expanding",
            *retry_allowed,
        );
    }

    let adapted = adapt_verified_to_input(ctx, args, data, evidence)?;
    // Never default a missing, empty, or non-string profile to signal_targets.v2.
    let requested_profile = args.get("profile").and_then(Value::as_str);
    let is_v2 = parse_cockpit_profile(requested_profile) == Some(CockpitProfile::SignalTargetsV2);
    let can_confirm = data.confirmation
        && aifina_tax::adapters::dispatch::authorize(ctx, Some("bank.draft.push_signed"), true)
            .is_ok();
    let compiler = AxfCompiler {
        persona: ShellPersona::Owner,
        eligible: &|_| true,
        in_budget: &|_| true,
        pdp: &|id| match id {
            "confirm_draft" => can_confirm,
            "profit_mtd" | "profit_mtd_card" | "open_profit_mtd" => adapted.has_profit,
            "overdue_receivables" | "overdue_receivables_card" | "open_overdue_receivables" => {
                adapted.has_overdue
            }
            _ => true,
        },
    };
    let mut rendered =
        owner_cockpit_for_profile(&compiler, &ctx.org_id, requested_profile, &adapted.input)?;
    let has_proposal = args.get("proposalPreview").is_some();
    if !is_v2 && !has_proposal {
        return encode(&rendered);
    }
    let mut envelope = serde_json::to_value(&mut rendered)
        .map_err(|e| ProblemDetails::from_code("aifina.studio.encode_failed", e.to_string()))?;
    if is_v2 {
        attach_provenance(&mut envelope, data, evidence, adapted.degraded_no_target);
    }
    if has_proposal {
        attach_proposal_preview(ctx, args, &mut envelope)?;
    }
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
        validate_client_permissions_version(ctx, &args)?;
        let (data, evidence) = load_verified_with_evidence(
            db,
            ctx,
            raw,
            S::BANK_LEDGER_ACCOUNT,
            &RuForecastRules,
            MONTH_TO_DATE_PROFIT,
            HAS_ABNORMAL_BALANCE,
        )
        .await?;
        return render_verified(ctx, &args, &data, &evidence);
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
#[path = "cockpit_tests.rs"]
mod tests;
