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
        CashOutlook, CockpitProfile, OwnerAnalytics, OwnerMeasures, owner_cockpit_for_profile,
        owner_cockpit_schema, parse_cockpit_profile,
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
    let shell =
        owner_cockpit_for_profile(&compiler, &ctx.org_id, requested_profile, &adapted.input)?;
    if !is_v2 {
        return encode(&shell);
    }
    let mut value = serde_json::to_value(&shell)
        .map_err(|e| ProblemDetails::from_code("aifina.studio.encode_failed", e.to_string()))?;
    attach_provenance(&mut value, data, evidence, adapted.degraded_no_target);
    encode(&value)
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
