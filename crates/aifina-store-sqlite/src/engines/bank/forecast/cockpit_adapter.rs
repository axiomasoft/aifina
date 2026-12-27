//! Verified snapshot link, completeness, and trusted-epoch adapter helpers for owner cockpit.
use super::super::RuForecastRules;
use super::restricted_note;
use crate::engines::bank::storage::encode;
use aifina_core::{ProblemDetails, TenantCtx, WireMoney};
use aifina_studio::personas::owner_cockpit_schema::{
    OwnerCockpitInput, OwnerComparisonInput, OwnerMeasures, SignalDatedAmount,
};
use aifina_treasury::adapters::sql::forecast::{
    ForecastTaxRules,
    cockpit::{
        ComparisonState, DAY_COMPOSITION_VIEW, SnapshotProvenance, SnapshotVerificationEvidence,
        VerifiedCockpitData,
    },
};
use aifina_treasury::forecast::cash_gap_engine::DatedAmount;
use serde_json::{Value, json};

pub(super) const VERIFIED_SCENARIO: &str = "p50";

pub(super) struct AdaptedCockpit {
    pub input: OwnerCockpitInput,
    pub has_profit: bool,
    pub has_overdue: bool,
    pub degraded_no_target: bool,
}

pub(super) fn wants_verified_path(args: &Value) -> bool {
    [
        "profile",
        "snapshotId",
        "includeComparison",
        "expectedScope",
        "expectedPolicyEpoch",
        "expectedPermissionsVersion",
        "expectedRulesVersion",
        "horizonDays",
        "currency",
    ]
    .iter()
    .any(|key| args.get(*key).is_some())
}

fn denied(detail: &'static str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", detail).with_status(403)
}

pub(super) fn trusted_permissions_version(ctx: &TenantCtx) -> String {
    format!("epoch:{}", ctx.policy_epoch)
}

/// Reject client-supplied `permissionsVersion` strings that do not match the trusted `TenantCtx`.
/// The returned value is never copied into the output; output always uses `evidence.permissions_version`.
pub(super) fn validate_client_permissions_version(
    ctx: &TenantCtx,
    args: &Value,
) -> Result<(), ProblemDetails> {
    let Some(raw_ver) = args.get("permissionsVersion") else {
        return Ok(());
    };
    if raw_ver.is_null() {
        return Ok(());
    }
    let Some(client_ver) = raw_ver.as_str() else {
        return Err(ProblemDetails::from_code(
            "aifina.studio.invalid_request",
            "permissionsVersion must be a string",
        ));
    };
    let trimmed = client_ver.trim();
    let expected = trusted_permissions_version(ctx);
    let numeric = ctx.policy_epoch.to_string();
    if trimmed.is_empty() || (trimmed != expected && trimmed != numeric) {
        return Err(denied(
            "Requested permissionsVersion does not match active authorization epoch",
        ));
    }
    Ok(())
}

fn map_dated(point: Option<DatedAmount>) -> Option<SignalDatedAmount> {
    point.map(|p| SignalDatedAmount {
        day: p.day,
        balance: p.amount,
    })
}

fn evidence_matches_verified(
    ctx: &TenantCtx,
    data: &VerifiedCockpitData,
    evidence: &SnapshotVerificationEvidence,
    snapshot_id: &str,
    completeness_note: &str,
) -> bool {
    let expected_perm = trusted_permissions_version(ctx);
    !snapshot_id.trim().is_empty()
        && !completeness_note.trim().is_empty()
        && evidence.org_id == ctx.org_id
        && evidence.snapshot_id.as_deref() == Some(snapshot_id)
        && evidence.as_of_day == data.as_of_day
        && evidence.horizon_days == data.horizon_days
        && evidence.currency == data.currency
        && evidence.scope_token == ctx.visible_direction_ids
        && evidence.policy_epoch == ctx.policy_epoch
        && !evidence.permissions_version.trim().is_empty()
        && evidence.permissions_version == expected_perm
        && evidence.rules_version == RuForecastRules.jurisdiction()
        && evidence.completeness_confident
        && evidence.completeness_reasons.is_empty()
        && evidence.series_verified
        && evidence.trace_reconciled
        && evidence.confident_conclusion_allowed
        && evidence.drilldown_allowed
}

pub(super) fn adapt_verified_to_input(
    ctx: &TenantCtx,
    args: &Value,
    data: &VerifiedCockpitData,
    evidence: &SnapshotVerificationEvidence,
) -> Result<AdaptedCockpit, ProblemDetails> {
    validate_client_permissions_version(ctx, args)?;
    if data.org_id != ctx.org_id || data.scope_token != ctx.visible_direction_ids {
        return Err(denied(
            "Cockpit data scope does not match authenticated context",
        ));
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
    let expected_perm = trusted_permissions_version(ctx);
    let trusted_perm = (!evidence.permissions_version.trim().is_empty()
        && evidence.policy_epoch == ctx.policy_epoch
        && evidence.permissions_version == expected_perm)
        .then(|| evidence.permissions_version.clone());

    let (snapshot_id, first_deficit, minimum, degraded_no_target) = match &data.provenance {
        SnapshotProvenance::VerifiedSnapshot {
            snapshot_id,
            link,
            first_deficit,
            minimum,
            completeness_note,
            ..
        } => {
            let link_valid = link.view_key == DAY_COMPOSITION_VIEW
                && link.scenario == VERIFIED_SCENARIO
                && link.org_id == ctx.org_id
                && link.org_id == data.org_id
                && link.snapshot_id == *snapshot_id
                && link.as_of_day == data.as_of_day
                && link.horizon_days == data.horizon_days
                && link.currency == data.currency
                && link.expected_scope == ctx.visible_direction_ids
                && link.expected_scope == data.scope_token
                && link.first_deficit == *first_deficit
                && link.minimum == *minimum;
            let ev_valid =
                evidence_matches_verified(ctx, data, evidence, snapshot_id, completeness_note);
            if link_valid && ev_valid && trusted_perm.is_some() {
                (
                    Some(snapshot_id.clone()),
                    map_dated(*first_deficit),
                    map_dated(*minimum),
                    false,
                )
            } else {
                // Fail closed on missing field, link mismatch, or incomplete evidence.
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
        permissions_version: if degraded_no_target {
            None
        } else {
            trusted_perm
        },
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
    Ok(AdaptedCockpit {
        input,
        has_profit,
        has_overdue,
        degraded_no_target,
    })
}

pub(super) fn provenance_json(
    data: &VerifiedCockpitData,
    evidence: &SnapshotVerificationEvidence,
    degraded_no_target: bool,
) -> Value {
    let (kind, snapshot_id, view_key, scenario, completeness_note) = match &data.provenance {
        SnapshotProvenance::VerifiedSnapshot {
            snapshot_id,
            link,
            completeness_note,
            ..
        } => (
            "verified_snapshot",
            Some(snapshot_id.as_str()),
            Some(link.view_key),
            Some(link.scenario),
            Some(*completeness_note),
        ),
        SnapshotProvenance::LiveUnlinked { reason, .. } => {
            ("live_unlinked", None, None, None, Some(*reason))
        }
        SnapshotProvenance::VersionUnavailable {
            requested_snapshot_id,
            reason_code,
            ..
        } => (
            "version_unavailable",
            Some(requested_snapshot_id.as_str()),
            None,
            None,
            Some(*reason_code),
        ),
    };
    let mut obj = json!({
        "kind": kind,
        "snapshotId": snapshot_id,
        "viewKey": view_key,
        "scenario": scenario,
        "orgId": evidence.org_id,
        "scope": evidence.scope_token,
        "policyEpoch": evidence.policy_epoch,
        "permissionsVersion": evidence.permissions_version,
        "rulesVersion": evidence.rules_version,
        "sourceAsOf": evidence.source_as_of,
        "completenessNote": completeness_note,
        "completenessConfident": evidence.completeness_confident,
        "completenessReasons": evidence.completeness_reasons,
        "seriesVerified": evidence.series_verified,
        "traceReconciled": evidence.trace_reconciled,
        "confidentConclusionAllowed": evidence.confident_conclusion_allowed && !degraded_no_target,
        "drilldownAllowed": evidence.drilldown_allowed && !degraded_no_target,
        "excludedCurrencies": evidence.excluded_currencies,
    });
    if degraded_no_target {
        obj["degradedReason"] = json!("link_or_evidence_mismatch");
    }
    obj
}

pub(super) fn attach_provenance(
    target: &mut Value,
    data: &VerifiedCockpitData,
    evidence: &SnapshotVerificationEvidence,
    degraded_no_target: bool,
) {
    if let Value::Object(map) = target {
        map.insert(
            "provenance".into(),
            provenance_json(data, evidence, degraded_no_target),
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "unavailable envelope mirrors L08a provenance without fabricating numeric fields"
)]
pub(super) fn encode_unavailable(
    ctx: &TenantCtx,
    data: &VerifiedCockpitData,
    evidence: &SnapshotVerificationEvidence,
    kind: &str,
    requested_snapshot_id: Option<&str>,
    reason_code: &str,
    message: &str,
    retry_allowed: bool,
) -> Result<String, ProblemDetails> {
    let mut body = json!({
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
        "bindings": {},
        "provenance": provenance_json(data, evidence, true),
    });
    if ctx.visible_direction_ids != "*" {
        body["bindings"] = json!({});
    }
    body["provenance"]["kind"] = json!(kind);
    encode(&body)
}
