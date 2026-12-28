//! Pure read-only copilot evaluation over a prepared period snapshot.
use super::{
    mc_predicates_01_to_15_gl_ar_ap::LedgerControls,
    mc_predicates_16_to_26_tax_pack_bridge::{MonthCloseRules, TaxControls},
    mc_predicates_27_to_36_fsbu_pbu18_flux::StatementControls,
};
use aifina_core::ProblemDetails;
use aifina_ledger::domain::month_close::{
    finding_ref::{
        COPILOT_ANALYTICS_CATALOG, COPILOT_ANALYTICS_REVISION, FINDING_REF_SCHEMA_V2,
        FindingOriginKey, FindingReferenceV2, FindingScope, FindingSourceKind,
        translate_ledger_code,
    },
    inputs::PrecheckFacts,
    period_end_date,
    precheck::{PrecheckAuditEngine, PrecheckFinding, PrecheckReport, PrecheckSeverity},
};

/// Result of running copilot evaluation while retaining unmapped ledger blockers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopilotAuditReport {
    /// Copilot 36-control view (`finding_ref` populated on every finding).
    pub report: PrecheckReport,
    /// Blocking ledger precheck findings with no pair in the copilot catalog (e.g. `MC-21`).
    pub unmapped_ledger_blockers: Vec<PrecheckFinding>,
    /// True iff neither copilot controls nor unmapped ledger findings contain a blocker.
    pub effective_passed: bool,
}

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
        let scope = FindingScope {
            org_id: "",
            book_code: "",
            posting_period: period,
            check_version: "unscoped",
        };
        Ok(self.evaluate_with_scope(period, pack, &scope)?.report)
    }

    /// Run all 36 controls while preserving origin references before `retain_mut` and
    /// retaining unmapped ledger blockers (e.g. `MC-04`, `MC-09`, `MC-21`, `MC-34`).
    pub fn evaluate_with_scope(
        &self,
        period: &str,
        pack: &MonthCloseRules,
        scope: &FindingScope<'_>,
    ) -> Result<CopilotAuditReport, ProblemDetails> {
        let end = period_end_date(period)?;
        // Attach immutable ledger origin references BEFORE `retain_mut` rewrites display codes.
        let mut report =
            PrecheckAuditEngine::evaluate(period, end, pack.policy.transit_days, &self.precheck)
                .with_finding_refs_v2(scope, true)?;
        let mut unmapped_ledger_blockers = Vec::new();
        // The ledger preflight and copilot have independently published code catalogs.
        report.findings.retain_mut(|finding| {
            let source_code = finding
                .finding_ref
                .as_ref()
                .map_or(finding.rule_code.as_str(), |r| {
                    r.origin.source_code.as_str()
                });
            let translated = finding
                .finding_ref
                .as_ref()
                .and_then(|r| r.translation.as_ref())
                .map(|t| t.display_code.clone());
            match translated {
                Some(code) => {
                    finding.rule_code = code;
                    true
                }
                None => {
                    // Never silently discard an unmapped ledger blocker such as MC-21.
                    if finding.severity == PrecheckSeverity::Blocking
                        && translate_ledger_code(
                            aifina_ledger::domain::month_close::finding_ref::LEDGER_PRECHECK_CATALOG,
                            aifina_ledger::domain::month_close::finding_ref::LEDGER_PRECHECK_REVISION,
                            source_code,
                        )
                        .ok()
                        .flatten()
                        .is_none()
                    {
                        unmapped_ledger_blockers.push(finding.clone());
                    }
                    false
                }
            }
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
                report.findings.push(finding_with_ref(
                    code,
                    "period",
                    period,
                    message,
                    severity,
                    scope,
                    FindingSourceKind::CopilotPredicate,
                    "analytics.copilot.predicate",
                ));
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
                report.findings.push(finding_with_ref(
                    code,
                    "tax_object",
                    object,
                    "signed pack control failed",
                    PrecheckSeverity::Blocking,
                    scope,
                    FindingSourceKind::SignedPackRule,
                    "analytics.copilot.signed_pack",
                ));
            }
        }
        fn sort_key(f: &PrecheckFinding) -> (&str, &str, &str, Option<[&str; 4]>) {
            let origin = f.finding_ref.as_ref().map(|r| {
                [
                    r.origin.catalog.as_str(),
                    r.origin.source_code.as_str(),
                    r.origin.object_kind.as_str(),
                    r.origin.object_id.as_str(),
                ]
            });
            (
                f.rule_code.as_str(),
                f.object_ref.as_str(),
                f.message.as_str(),
                origin,
            )
        }
        report
            .findings
            .sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
        report.findings.dedup();
        unmapped_ledger_blockers.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
        unmapped_ledger_blockers.dedup();
        report.passed = !report
            .findings
            .iter()
            .any(|f| f.severity == PrecheckSeverity::Blocking);
        let effective_passed = report.passed && unmapped_ledger_blockers.is_empty();
        Ok(CopilotAuditReport {
            report,
            unmapped_ledger_blockers,
            effective_passed,
        })
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "standalone copilot finding builder carries explicit origin metadata without hidden defaults"
)]
fn finding_with_ref(
    code: &str,
    object_kind: &str,
    object: &str,
    message: &str,
    severity: PrecheckSeverity,
    scope: &FindingScope<'_>,
    source: FindingSourceKind,
    action_route: &str,
) -> PrecheckFinding {
    PrecheckFinding {
        rule_code: code.into(),
        object_ref: object.into(),
        message: message.into(),
        severity,
        finding_ref: Some(FindingReferenceV2 {
            schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
            origin: FindingOriginKey {
                org_id: scope.org_id.to_owned(),
                book_code: scope.book_code.to_owned(),
                posting_period: scope.posting_period.to_owned(),
                check_version: scope.check_version.to_owned(),
                catalog: COPILOT_ANALYTICS_CATALOG.to_owned(),
                revision: COPILOT_ANALYTICS_REVISION.to_owned(),
                source_code: code.into(),
                object_kind: object_kind.into(),
                object_id: object.into(),
            },
            translation: None,
            severity,
            source,
            action_route: action_route.into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{BusinessDate, PrefixedUlid};
    use aifina_ledger::domain::month_close::finding_ref::{
        LEDGER_PRECHECK_CATALOG, LEDGER_PRECHECK_REVISION, LEDGER_TO_COPILOT_MAP,
        LEDGER_TO_COPILOT_TRANSLATION_VERSION,
    };
    use std::collections::BTreeMap;

    fn test_rules() -> MonthCloseRules {
        let json = serde_json::json!({
            "currency_exponent": 2,
            "policy": {
                "transit_days": 2,
                "acquiring_days": 5,
                "supplier_days": 60,
                "limitations_days": 1095,
                "capex_days": 30,
                "flux_percent": 30
            },
            "required_facts": ["flag"],
            "monetary_facts": [],
            "rules": {
                "MC-16": "flag == 0", "MC-17": "flag == 0", "MC-18": "flag == 0",
                "MC-19": "flag == 0", "MC-20": "flag == 0", "MC-21": "flag == 0",
                "MC-22": "flag == 0", "MC-23": "flag == 0", "MC-24": "flag == 0",
                "MC-25": "flag == 0", "MC-26": "flag == 0"
            }
        });
        MonthCloseRules::from_verified_document(
            &serde_json::to_vec(&json).expect("serialize rules"),
        )
        .expect("compile rules")
    }

    fn clean_tax() -> TaxControls {
        BTreeMap::from([("settlement".into(), BTreeMap::from([("flag".into(), 0)]))])
    }

    fn scope<'a>() -> FindingScope<'a> {
        FindingScope {
            org_id: "org_01JTESTA",
            book_code: "RSBU",
            posting_period: "2026-12",
            check_version: "chk-v1",
        }
    }

    #[test]
    fn all_seven_translations_preserve_origin_and_coexist_with_standalone_mc01() {
        let mut pre = PrecheckFacts::default();
        pre.negative_disallowed_balances.insert("C".into(), -500);
        pre.unclosed_ar_advances.insert("ar-1".into(), 10);
        pre.unclosed_ap_advances.insert("ap-1".into(), 20);
        pre.trial_balance_imbalance_minor = 100;
        pre.bank_51_gap_refs.push("gap-1".into());
        pre.open_transit_5701
            .push(("tr-1".into(), BusinessDate::new(2026, 12, 1).expect("date")));
        pre.missing_fx_quote_currencies
            .push(aifina_core::CurrencyCode::USD);

        let mut snap = MonthCloseSnapshot {
            precheck: pre,
            tax: clean_tax(),
            ..Default::default()
        };
        // Also trigger standalone copilot MC-01 (off-balance mismatch) so both MC-01s coexist.
        snap.ledger.off_balance_imbalance_minor = 50;

        let rules = test_rules();
        let sc = scope();
        let out1 = snap
            .evaluate_with_scope("2026-12", &rules, &sc)
            .expect("eval 1");
        let out2 = snap
            .evaluate_with_scope("2026-12", &rules, &sc)
            .expect("eval 2");
        assert_eq!(out1, out2);
        assert!(out1.unmapped_ledger_blockers.is_empty());
        assert!(!out1.effective_passed);

        for (src, display, route) in LEDGER_TO_COPILOT_MAP {
            let found = out1
                .report
                .findings
                .iter()
                .find(|f| {
                    f.rule_code == *display
                        && f.finding_ref
                            .as_ref()
                            .is_some_and(|r| r.origin.source_code == *src)
                })
                .expect("translated finding retained");
            let r = found.finding_ref.as_ref().expect("ref");
            assert_eq!(r.origin.catalog, LEDGER_PRECHECK_CATALOG);
            assert_eq!(r.origin.revision, LEDGER_PRECHECK_REVISION);
            assert_eq!(r.source, FindingSourceKind::LedgerPrecheck);
            assert_eq!(r.action_route, *route);
            let tr = r.translation.as_ref().expect("translation");
            assert_eq!(tr.display_code, *display);
            assert_eq!(
                tr.translation_version,
                LEDGER_TO_COPILOT_TRANSLATION_VERSION
            );
        }

        // Two distinct MC-01 entries: translated L1 MC-12 and standalone A1 MC-01.
        let mc01_origins: Vec<_> = out1
            .report
            .findings
            .iter()
            .filter(|f| f.rule_code == "MC-01")
            .filter_map(|f| f.finding_ref.as_ref())
            .map(|r| (r.origin.catalog.as_str(), r.origin.source_code.as_str()))
            .collect();
        assert_eq!(
            mc01_origins,
            vec![
                (COPILOT_ANALYTICS_CATALOG, "MC-01"),
                (LEDGER_PRECHECK_CATALOG, "MC-12"),
            ]
        );
    }

    #[test]
    fn mc21_remains_blocking_when_unmapped_and_mc36_stays_warning() {
        let mut pre = PrecheckFacts::default();
        pre.open_finbridge_quarantines
            .push(PrefixedUlid::parse("fbg_01J00000000000000000000001").expect("ulid"));
        let mut snap = MonthCloseSnapshot {
            precheck: pre,
            tax: clean_tax(),
            ..Default::default()
        };
        // Add MC-36 warning (annual_exceptions > 0 in December).
        snap.statements.annual_exceptions = 1;

        let rules = test_rules();
        let sc = scope();
        let out = snap
            .evaluate_with_scope("2026-12", &rules, &sc)
            .expect("eval");

        // MC-36 appears solely as a Warning from the copilot predicate catalog.
        assert_eq!(out.report.findings.len(), 1);
        let warn = &out.report.findings[0];
        assert_eq!(warn.rule_code, "MC-36");
        assert_eq!(warn.severity, PrecheckSeverity::Warning);
        let warn_ref = warn.finding_ref.as_ref().expect("mc36 ref");
        assert_eq!(warn_ref.source, FindingSourceKind::CopilotPredicate);
        assert_eq!(warn_ref.origin.catalog, COPILOT_ANALYTICS_CATALOG);
        assert!(warn_ref.translation.is_none());
        assert!(out.report.passed);

        // MC-21 stays in unmapped_ledger_blockers and blocks effective_passed!
        assert_eq!(out.unmapped_ledger_blockers.len(), 1);
        let blk = &out.unmapped_ledger_blockers[0];
        assert_eq!(blk.rule_code, "MC-21");
        assert_eq!(blk.severity, PrecheckSeverity::Blocking);
        let blk_ref = blk.finding_ref.as_ref().expect("mc21 ref");
        assert_eq!(blk_ref.source, FindingSourceKind::LedgerPrecheck);
        assert_eq!(blk_ref.origin.source_code, "MC-21");
        assert!(blk_ref.translation.is_none());
        assert!(!out.effective_passed);

        // Missing tax facts returns 422 separately from ledger blockers.
        let mut no_tax = MonthCloseSnapshot {
            precheck: snap.precheck.clone(),
            ..Default::default()
        };
        no_tax.statements.annual_exceptions = 1;
        let err = no_tax
            .evaluate_with_scope("2026-12", &rules, &sc)
            .expect_err("missing tax facts");
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.copilot.missing_tax_facts")
        );

        // Rollback check: direct ledger precheck still reports MC-21 blocking without copilot.
        let end = BusinessDate::new(2026, 12, 31).expect("date");
        let ledger_only = PrecheckAuditEngine::evaluate("2026-12", end, 2, &snap.precheck);
        assert!(!ledger_only.passed);
        assert!(ledger_only.findings.iter().any(|f| f.rule_code == "MC-21"));
    }
}
