//! Bitemporal dual-knowledge reproduction explaining rule-amendment deltas on identical inputs.

use aifina_core::{
    BusinessDate, CurrencyCode, Money, ProblemDetails, RationalRate, apply_rational_rate,
};
use serde::{Deserialize, Serialize};

use super::{
    pack_pinning::{
        PackPinRecord, PackPinResolver, PeriodPinStatus, PinResolutionError, PinResolutionRequest,
        ReplayPolicy, RetroactivePatchAudit,
    },
    return_inputs::{AppliedRuleRef, select_effective_rule},
};

/// One immutable source line evaluated against bitemporal rule history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReproLineInput {
    /// Source document/event identifier.
    pub source_id: String,
    /// Rule code applicable to this line.
    pub rule_code: String,
    /// Business/economic date of the operation.
    pub operation_date: BusinessDate,
    /// Taxable base in minor units.
    pub base: Money,
}

/// Exact calculation trace for one line at a chosen knowledge date and replay policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReproLineTrace {
    /// Source document/event identifier.
    pub source_id: String,
    /// Business date evaluated.
    pub operation_date: BusinessDate,
    /// Selected rational numerator.
    pub rate_num: i64,
    /// Selected rational denominator.
    pub rate_den: i64,
    /// Selected rule registration date.
    pub rule_registered_at: BusinessDate,
    /// Taxable base.
    pub base: Money,
    /// Exact computed tax in minor units.
    pub tax: Money,
}

/// Full reproduction result for a fixed input slice at one knowledge cutoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReproEvaluation {
    /// Knowledge cutoff date used for rule visibility.
    pub knowledge_cutoff: BusinessDate,
    /// Effective replay policy applied (`StrictHistoricalReplay` by default).
    pub effective_policy: ReplayPolicy,
    /// Optional audit digest when `ApplyRetroactivePatch` was explicitly authorized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retroactive_audit_sha256: Option<String>,
    /// Per-line calculation provenance.
    pub lines: Vec<ReproLineTrace>,
    /// Total taxable base across all lines.
    pub total_base: Money,
    /// Total computed tax across all lines.
    pub total_tax: Money,
}

/// Explained difference between two knowledge-time evaluations of the same slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DualKnowledgeComparison {
    /// Earlier / strict historical baseline.
    pub baseline: ReproEvaluation,
    /// Later / explicitly authorized amended evaluation.
    pub amended: ReproEvaluation,
    /// Exact signed tax delta (`amended.total_tax - baseline.total_tax`).
    pub total_delta: Money,
    /// Per-line deltas where the tax or selected rule changed.
    pub changed_lines: Vec<LineDelta>,
}

/// Signed tax delta for one source line whose effective rule or tax changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineDelta {
    /// Source document/event identifier.
    pub source_id: String,
    /// Business date of the changed line.
    pub operation_date: BusinessDate,
    /// Previous rate `(num, den)`.
    pub previous_rate: (i64, i64),
    /// Amended rate `(num, den)`.
    pub amended_rate: (i64, i64),
    /// Signed tax delta (`amended_tax - previous_tax`).
    pub tax_delta: Money,
}

/// Reproduces a fixed batch of lines against bitemporal rules and pack-pin policy.
///
/// Defaults strictly to [`ReplayPolicy::StrictHistoricalReplay`]. Switching to
/// [`ReplayPolicy::ApplyRetroactivePatch`] requires both an explicit `pin_request` carrying a
/// valid [`RetroactivePatchAudit`] and matching `pins`; implicit switching is rejected.
pub fn reproduce_with_policy(
    pins: &[PackPinRecord],
    pin_request: &PinResolutionRequest,
    rules: &[AppliedRuleRef],
    currency: CurrencyCode,
    knowledge_cutoff: BusinessDate,
    lines: &[ReproLineInput],
) -> Result<ReproEvaluation, ProblemDetails> {
    let resolved =
        PackPinResolver::resolve(pins, pin_request).map_err(PinResolutionError::problem)?;
    let allow_retroactive = resolved.effective_policy == ReplayPolicy::ApplyRetroactivePatch;
    let effective_cutoff = if allow_retroactive {
        knowledge_cutoff
    } else {
        // Under strict historical replay, rules registered after the pin's original record date
        // must not leak into historical calculations even if present in the rule catalog.
        let pin_date = jiff::Timestamp::from_millisecond(resolved.pin.recorded_at_ms)
            .ok()
            .and_then(|ts| {
                let zoned = ts.to_zoned(jiff::tz::TimeZone::UTC);
                BusinessDate::new(zoned.year(), zoned.month(), zoned.day()).ok()
            })
            .unwrap_or(knowledge_cutoff);
        knowledge_cutoff.min(pin_date)
    };

    let mut total_base = Money::zero(currency);
    let mut total_tax = Money::zero(currency);
    let mut traces = Vec::with_capacity(lines.len());
    for line in lines {
        if line.base.currency != currency {
            return Err(ProblemDetails::from_code(
                "aifina.tax.currency_mismatch",
                format!(
                    "line `{}` currency {} does not match {currency}",
                    line.source_id, line.base.currency
                ),
            )
            .with_status(422));
        }
        let rule = select_effective_rule(
            rules,
            &line.rule_code,
            line.operation_date,
            effective_cutoff,
        )
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.tax.rule_not_applicable",
                format!(
                    "no applicable rule `{}` for {} at knowledge {}",
                    line.rule_code, line.operation_date, effective_cutoff
                ),
            )
            .with_status(422)
        })?;
        rule.validate()?;
        let rate = RationalRate::new(rule.rate_num, rule.rate_den).map_err(|e| {
            ProblemDetails::from_code("aifina.tax.invalid_rule", e.to_string()).with_status(422)
        })?;
        let tax_minor =
            apply_rational_rate(line.base.minor, rate, rule.rounding_mode).map_err(|e| {
                ProblemDetails::from_code("aifina.tax.calc_overflow", e.to_string())
                    .with_status(422)
            })?;
        let tax = Money::new(tax_minor, currency).map_err(|e| {
            ProblemDetails::from_code("aifina.tax.calc_overflow", e.to_string()).with_status(422)
        })?;
        total_base = total_base.checked_add(line.base).map_err(|e| {
            ProblemDetails::from_code("aifina.tax.calc_overflow", e.to_string()).with_status(422)
        })?;
        total_tax = total_tax.checked_add(tax).map_err(|e| {
            ProblemDetails::from_code("aifina.tax.calc_overflow", e.to_string()).with_status(422)
        })?;
        traces.push(ReproLineTrace {
            source_id: line.source_id.clone(),
            operation_date: line.operation_date,
            rate_num: rule.rate_num,
            rate_den: rule.rate_den,
            rule_registered_at: rule.registered_at_date,
            base: line.base,
            tax,
        });
    }
    Ok(ReproEvaluation {
        knowledge_cutoff,
        effective_policy: resolved.effective_policy,
        retroactive_audit_sha256: resolved.retroactive_audit_sha256,
        lines: traces,
        total_base,
        total_tax,
    })
}

/// Compares strict historical replay against an explicitly audited retroactive patch on the same lines.
#[expect(
    clippy::too_many_arguments,
    reason = "distinct immutable inputs for dual-knowledge reconciliation"
)]
pub fn compare_dual_knowledge(
    pins: &[PackPinRecord],
    base_pin_request: &PinResolutionRequest,
    patch_audit: RetroactivePatchAudit,
    rules: &[AppliedRuleRef],
    currency: CurrencyCode,
    baseline_cutoff: BusinessDate,
    amended_cutoff: BusinessDate,
    lines: &[ReproLineInput],
) -> Result<DualKnowledgeComparison, ProblemDetails> {
    let strict_req = PinResolutionRequest {
        period_status: PeriodPinStatus::Closed,
        requested_policy: Some(ReplayPolicy::StrictHistoricalReplay),
        retroactive_audit: None,
        ..base_pin_request.clone()
    };
    let patch_req = PinResolutionRequest {
        period_status: PeriodPinStatus::Closed,
        requested_policy: Some(ReplayPolicy::ApplyRetroactivePatch),
        retroactive_audit: Some(patch_audit),
        ..base_pin_request.clone()
    };
    let baseline =
        reproduce_with_policy(pins, &strict_req, rules, currency, baseline_cutoff, lines)?;
    let amended = reproduce_with_policy(pins, &patch_req, rules, currency, amended_cutoff, lines)?;
    let total_delta = amended
        .total_tax
        .checked_sub(baseline.total_tax)
        .map_err(|e| {
            ProblemDetails::from_code("aifina.tax.calc_overflow", e.to_string()).with_status(422)
        })?;
    let mut changed_lines = Vec::new();
    for (b, a) in baseline.lines.iter().zip(&amended.lines) {
        let delta = a.tax.checked_sub(b.tax).map_err(|e| {
            ProblemDetails::from_code("aifina.tax.calc_overflow", e.to_string()).with_status(422)
        })?;
        if delta.minor != 0 || (b.rate_num, b.rate_den) != (a.rate_num, a.rate_den) {
            changed_lines.push(LineDelta {
                source_id: b.source_id.clone(),
                operation_date: b.operation_date,
                previous_rate: (b.rate_num, b.rate_den),
                amended_rate: (a.rate_num, a.rate_den),
                tax_delta: delta,
            });
        }
    }
    Ok(DualKnowledgeComparison {
        baseline,
        amended,
        total_delta,
        changed_lines,
    })
}
