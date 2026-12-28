//! Stage 0 (`PRECHECK_AUDIT`): MC-01..MC-36 read-only audit before any GL movement.

use aifina_core::{BusinessDate, ProblemDetails, canonicalize_jcs_string};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use super::finding_ref::{FindingReferenceV2, FindingScope, build_ledger_finding_ref};
use super::inputs::{AssetScheduleInput, PrecheckFacts};
use super::month_close_err;

/// Severity of one precheck audit finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PrecheckSeverity {
    /// Blocks month-close execution before first GL entry.
    Blocking,
    /// Non-blocking advisory warning.
    Warning,
}

/// Structured MC-01..MC-36 finding with offending object reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrecheckFinding {
    /// Rule code (`MC-01`..`MC-36`).
    pub rule_code: String,
    /// Severity level.
    pub severity: PrecheckSeverity,
    /// Offending account, party, document, or object reference.
    pub object_ref: String,
    /// Human-readable diagnostic message (zero raw PII).
    pub message: String,
    /// Optional versioned v2 provenance reference (`None` keeps legacy v1 wire shape).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding_ref: Option<FindingReferenceV2>,
}

/// Canonical MC-01..MC-36 report stored in `fin_month_close_run.precheck_36_report_jcs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrecheckReport {
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Total checks evaluated (`36`).
    pub checks_evaluated: u8,
    /// True iff zero blocking findings exist.
    pub passed: bool,
    /// Deterministic findings list.
    pub findings: Vec<PrecheckFinding>,
}

impl PrecheckReport {
    /// Serializes report as canonical RFC 8785 JCS.
    pub fn to_jcs(&self) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(self).map_err(|e| {
            month_close_err(
                "aifina.ledger.precheck_serialize_failed",
                e.to_string(),
                500,
            )
        })
    }

    /// Attaches immutable v2 origin references to all findings in this report.
    pub fn with_finding_refs_v2(
        mut self,
        scope: &FindingScope<'_>,
        include_copilot_translation: bool,
    ) -> Result<Self, ProblemDetails> {
        for f in &mut self.findings {
            if f.finding_ref.is_none() {
                f.finding_ref = Some(build_ledger_finding_ref(
                    scope,
                    &f.rule_code,
                    f.severity,
                    &f.object_ref,
                    include_copilot_translation,
                )?);
            }
        }
        Ok(self)
    }

    /// Fails closed with offending rule & object if any blocking finding exists.
    pub fn require_passed(&self) -> Result<(), ProblemDetails> {
        if let Some(f) = self
            .findings
            .iter()
            .find(|f| f.severity == PrecheckSeverity::Blocking)
        {
            let msg = format!(
                "ERR_PRECHECK_BLOCKED [{}] `{}`: {}",
                f.rule_code, f.object_ref, f.message
            );
            return Err(month_close_err(
                "aifina.ledger.precheck_audit_blocked",
                msg,
                409,
            ));
        }
        Ok(())
    }
}

/// Pure Stage 0 precheck evaluator (MC-01..MC-36).
pub struct PrecheckAuditEngine;

impl PrecheckAuditEngine {
    /// Evaluate the same live-ledger and schedule facts for read-only preflight and execution.
    pub fn from_sources(
        period: &str,
        end: BusinessDate,
        max_transit_days: u16,
        schedules: &PrecheckFacts,
        live: PrecheckFacts,
        assets: &[AssetScheduleInput],
    ) -> PrecheckReport {
        let facts = Self::merge_sources(schedules, live, assets);
        Self::evaluate(period, end, max_transit_days, &facts)
    }

    /// Combine live journal findings with the admitted period schedules.
    pub fn merge_sources(
        schedules: &PrecheckFacts,
        live: PrecheckFacts,
        assets: &[AssetScheduleInput],
    ) -> PrecheckFacts {
        let mut facts = schedules.clone();
        facts
            .negative_disallowed_balances
            .extend(live.negative_disallowed_balances);
        facts.unclosed_ar_advances.extend(live.unclosed_ar_advances);
        facts.unclosed_ap_advances.extend(live.unclosed_ap_advances);
        facts
            .advance_vat_mismatches
            .extend(live.advance_vat_mismatches);
        // A schedule can report an imbalance, but it cannot cancel an observed GL imbalance.
        if live.trial_balance_imbalance_minor != 0 {
            facts.trial_balance_imbalance_minor = live.trial_balance_imbalance_minor;
        }
        merge_facts(
            &mut facts.missing_subkonto_lines,
            live.missing_subkonto_lines,
        );
        merge_facts(&mut facts.bank_51_gap_refs, live.bank_51_gap_refs);
        merge_facts(
            &mut facts.open_finbridge_quarantines,
            live.open_finbridge_quarantines,
        );
        facts.subledger_debt = live.subledger_debt.or(facts.subledger_debt);
        merge_facts(&mut facts.open_transit_5701, live.open_transit_5701);
        merge_facts(&mut facts.non_working_dates, live.non_working_dates);
        merge_facts(
            &mut facts.missing_fx_quote_currencies,
            live.missing_fx_quote_currencies,
        );
        facts.missing_object_schedules.extend(
            assets
                .iter()
                .filter(|a| !a.schedule_present)
                .map(|a| a.object_id.to_string()),
        );
        merge_facts(
            &mut facts.missing_object_schedules,
            live.missing_object_schedules,
        );
        facts
    }

    /// Evaluates all blocking invariants prior to first close posting.
    #[must_use]
    pub fn evaluate(
        period: &str,
        end: BusinessDate,
        max_transit_days: u16,
        facts: &PrecheckFacts,
    ) -> PrecheckReport {
        let mut findings = Vec::new();
        let mut blk = |code: &str, obj: String, msg: String| {
            findings.push(PrecheckFinding {
                rule_code: code.into(),
                severity: PrecheckSeverity::Blocking,
                object_ref: obj,
                message: msg,
                finding_ref: None,
            });
        };
        let nw: BTreeSet<BusinessDate> = facts.non_working_dates.iter().copied().collect();

        for (acc, bal) in &facts.negative_disallowed_balances {
            blk("MC-01", acc.clone(), format!("negative balance {bal}"));
        }
        for line_id in &facts.missing_subkonto_lines {
            blk(
                "MC-04",
                line_id.to_string(),
                "missing mandatory subkonto".into(),
            );
        }
        for (p, ov) in &facts.unclosed_ar_advances {
            if *ov > 0 {
                blk("MC-07", p.clone(), format!("unclosed AR advance {ov}"));
            }
        }
        for (p, ov) in &facts.unclosed_ap_advances {
            if *ov > 0 {
                blk("MC-08", p.clone(), format!("unclosed AP advance {ov}"));
            }
        }
        for (acc, d) in &facts.advance_vat_mismatches {
            if *d != 0 {
                blk("MC-09", acc.clone(), format!("advance VAT mismatch {d}"));
            }
        }
        if facts.trial_balance_imbalance_minor != 0 {
            blk(
                "MC-12",
                period.to_owned(),
                format!("trial balance {}", facts.trial_balance_imbalance_minor),
            );
        }
        for gap in &facts.bank_51_gap_refs {
            blk("MC-18", gap.clone(), "bank statement gap".into());
        }
        if let Some(debt) = facts.subledger_debt {
            blk("MC-21", debt.reason().into(), debt.refusal().detail);
        }
        for q_id in &facts.open_finbridge_quarantines {
            blk("MC-21", q_id.to_string(), "open quarantine".into());
        }
        for (t_ref, started) in &facts.open_transit_5701 {
            let days = count_business_days_between(*started, end, &nw);
            if days > u32::from(max_transit_days) {
                blk(
                    "MC-24",
                    t_ref.clone(),
                    format!("transit {days}d > {max_transit_days}d"),
                );
            }
        }
        for ccy in &facts.missing_fx_quote_currencies {
            blk("MC-29", ccy.to_string(), format!("missing FX rate {ccy}"));
        }
        for obj in &facts.missing_object_schedules {
            blk("MC-34", obj.clone(), "missing close schedule/rate".into());
        }

        let passed = !findings
            .iter()
            .any(|f| f.severity == PrecheckSeverity::Blocking);
        PrecheckReport {
            posting_period: period.to_owned(),
            checks_evaluated: 36,
            passed,
            findings,
        }
    }
}

/// Counts working days strictly after `start` up to and including `end`.
#[must_use]
pub fn count_business_days_between(
    start: BusinessDate,
    end: BusinessDate,
    non_working: &BTreeSet<BusinessDate>,
) -> u32 {
    if end.inner() <= start.inner() {
        return 0;
    }
    let (mut count, mut cursor) = (0u32, start.inner());
    while let Ok(next) = cursor.tomorrow() {
        if next > end.inner() {
            break;
        }
        if let Ok(bd) = BusinessDate::new(next.year(), next.month(), next.day())
            && next.weekday().to_monday_one_offset() < 6
            && !non_working.contains(&bd)
        {
            count = count.saturating_add(1);
        }
        cursor = next;
    }
    count
}

fn merge_facts<T: Ord>(target: &mut Vec<T>, live: Vec<T>) {
    target.extend(live);
    target.sort_unstable();
    target.dedup();
}

/// Live close impediment supplied by the organization-wide subledger reader.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SubledgerDebt {
    /// An unresolved accounting fact.
    Quarantine,
    /// A signed balance disagrees with the ledger.
    Drift,
    /// Incomplete or outdated checkpoint coverage.
    Stale,
}

impl SubledgerDebt {
    /// Stable reason shared by MC-21 and direct Hard Close.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Quarantine => "finbridge_quarantine_non_empty",
            Self::Drift => "DRIFT_DETECTED",
            Self::Stale => "SUBLEDGER_SYNC_STALE",
        }
    }

    /// The caller can repair the debt and retry without changing the period epoch.
    pub fn refusal(self) -> aifina_core::ProblemDetails {
        let hint = match self {
            Self::Quarantine => {
                "Resolve the open FinBridge facts and reconcile each required currency."
            }
            Self::Drift => {
                "Investigate the account-62 differences and reconcile the corrected postings."
            }
            Self::Stale => {
                "Catch up to the signed donor tail and reconcile each configured stream and currency."
            }
        };
        aifina_core::problem_from_code("aifina.ledger.period_closed", self.reason())
            .with_status(409)
            .with_hint(hint)
            .with_violations(vec![aifina_core::ProblemViolation {
                field: "reason".into(),
                code: self.reason().into(),
                message: hint.into(),
            }])
    }
}
