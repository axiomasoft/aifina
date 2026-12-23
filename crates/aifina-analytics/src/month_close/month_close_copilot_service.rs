//! Pure read-only copilot evaluation over a prepared period snapshot.
use super::{
    mc_predicates_01_to_15_gl_ar_ap::LedgerControls,
    mc_predicates_16_to_26_tax_pack_bridge::{MonthCloseRules, TaxControls},
    mc_predicates_27_to_36_fsbu_pbu18_flux::StatementControls,
};
use aifina_core::ProblemDetails;
use aifina_ledger::domain::month_close::{
    inputs::PrecheckFacts,
    period_end_date,
    precheck::{PrecheckAuditEngine, PrecheckFinding, PrecheckReport, PrecheckSeverity},
};

/// All controls refer to the same organization, posting period, book and currency.
#[derive(Default)]
pub struct MonthCloseSnapshot {
    /// Object-level facts used by the posting engine.
    pub precheck: PrecheckFacts,
    /// Additional journal, AR and AP controls.
    pub ledger: LedgerControls,
    /// Signed pack predicate inputs.
    pub tax: TaxControls,
    /// Closing balances, schedules and flux controls.
    pub statements: StatementControls,
}

impl MonthCloseSnapshot {
    /// Run all 36 controls without I/O. Use the ledger report's JCS encoder at the boundary.
    pub fn evaluate(
        &self,
        period: &str,
        pack: &MonthCloseRules,
    ) -> Result<PrecheckReport, ProblemDetails> {
        let end = period_end_date(period)?;
        let mut report =
            PrecheckAuditEngine::evaluate(period, end, pack.policy.transit_days, &self.precheck);
        // The ledger preflight and copilot have independently published code catalogs.
        report.findings.retain_mut(|finding| {
            let code = match finding.rule_code.as_str() {
                "MC-01" => "MC-02", // disallowed negative balance
                "MC-07" => "MC-08", // receivables
                "MC-08" => "MC-09", // payables
                "MC-12" => "MC-01", // book imbalance
                "MC-18" => "MC-07", // bank statement gap
                "MC-24" => "MC-04", // transit age
                "MC-29" => "MC-30", // missing exchange rate
                _ => return false,
            };
            finding.rule_code = code.into();
            true
        });
        for (code, failed, message) in
            super::mc_predicates_01_to_15_gl_ar_ap::checks(&self.ledger, &pack.policy)
                .into_iter()
                .chain(super::mc_predicates_27_to_36_fsbu_pbu18_flux::checks(
                    &self.statements,
                    period.ends_with("-12"),
                    &pack.policy,
                ))
        {
            if failed {
                let severity = if code == "MC-36" {
                    PrecheckSeverity::Warning
                } else {
                    PrecheckSeverity::Blocking
                };
                report
                    .findings
                    .push(finding(code, period, message, severity));
            }
        }
        if self.tax.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.copilot.missing_tax_facts",
                "expected tax facts for this period",
            )
            .with_status(422));
        }
        for (object, inputs) in &self.tax {
            let unapplied = self
                .precheck
                .unclosed_ar_advances
                .get(object)
                .is_some_and(|n| *n > 0);
            for code in pack.failed(inputs, unapplied)? {
                report.findings.push(finding(
                    code,
                    object,
                    "signed pack control failed",
                    PrecheckSeverity::Blocking,
                ));
            }
        }
        report.findings.sort_by(|a, b| {
            (&a.rule_code, &a.object_ref, &a.message).cmp(&(
                &b.rule_code,
                &b.object_ref,
                &b.message,
            ))
        });
        report.findings.dedup();
        report.passed = !report
            .findings
            .iter()
            .any(|f| f.severity == PrecheckSeverity::Blocking);
        Ok(report)
    }
}

fn finding(code: &str, object: &str, message: &str, severity: PrecheckSeverity) -> PrecheckFinding {
    PrecheckFinding {
        rule_code: code.into(),
        object_ref: object.into(),
        message: message.into(),
        severity,
        finding_ref: None,
    }
}
