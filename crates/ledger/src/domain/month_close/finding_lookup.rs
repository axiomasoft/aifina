//! Typed lookup resolution and pre-translation snapshot preservation for `FindingReferenceV2`.
//!
//! Ensures that every ledger precheck finding maps strictly to an authorized domain lookup
//! (for example `MC-12` resolves to the posting period reconciliation view with **no**
//! fabricated document identifier) while preserving the byte-exact legacy `v1` JCS report.

use aifina_core::{ProblemDetails, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

use super::finding_ref::{
    FindingReferenceV2, FindingScope, KNOWN_CATALOG_REVISIONS, LEDGER_PRECHECK_CATALOG,
    ledger_object_kind_and_route, validate_finding_ref,
};
use super::month_close_err;
use super::precheck::PrecheckReport;

/// Authorized read target derived strictly from a validated finding origin key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FindingLookupTarget {
    /// Account balance and journal movement lookup (used by `MC-01`).
    AccountEntries {
        /// Book scope.
        book_code: String,
        /// Posting period (`YYYY-MM`).
        posting_period: String,
        /// Account reference from the ledger finding.
        account_ref: String,
        /// Authorized drill-down route.
        route: String,
    },
    /// Period trial-balance reconciliation view (`MC-12`, zero fabricated document ID).
    PeriodReconciliation {
        /// Book scope.
        book_code: String,
        /// Posting period (`YYYY-MM`).
        posting_period: String,
        /// Authorized drill-down route.
        route: String,
    },
    /// Generic scoped source lookup for other ledger precheck rules.
    SourceObject {
        /// Source rule code before translation.
        source_code: String,
        /// Domain object kind.
        object_kind: String,
        /// Domain object identifier.
        object_id: String,
        /// Book scope.
        book_code: String,
        /// Posting period (`YYYY-MM`).
        posting_period: String,
        /// Authorized drill-down route.
        route: String,
    },
}

/// Extended preflight bundle pairing the immutable legacy `v1` JCS report with `v2` references.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightSnapshotWithOrigin {
    /// Byte-exact legacy `v1` `PrecheckReport` JCS captured **before** attaching `finding_ref`.
    pub legacy_report_jcs: String,
    /// SHA-256 hex digest of `legacy_report_jcs` used as `origin.check_version`.
    pub snapshot_sha256: String,
    /// Enriched report containing `FindingReferenceV2` provenance on every finding.
    pub extended_report: PrecheckReport,
}

/// Captures the pre-translation `v1` JCS report and attaches `v2` origin references pinned to it.
///
/// Repeated calls over the same inputs yield byte-identical `legacy_report_jcs`,
/// `snapshot_sha256`, and `extended_report`.
pub fn attach_origin_snapshot(
    report: PrecheckReport,
    org_id: &str,
    book_code: &str,
    include_copilot_translation: bool,
) -> Result<PreflightSnapshotWithOrigin, ProblemDetails> {
    if report.findings.iter().any(|f| f.finding_ref.is_some()) {
        return Err(month_close_err(
            "aifina.ledger.precheck_already_enriched",
            "cannot capture clean v1 snapshot from an already enriched report",
            422,
        ));
    }
    let legacy_report_jcs = report.to_jcs()?;
    let snapshot_sha256 = jcs_sha256_hex(&report).map_err(|e| {
        month_close_err(
            "aifina.ledger.precheck_serialize_failed",
            e.to_string(),
            500,
        )
    })?;
    let posting_period = report.posting_period.clone();
    let scope = FindingScope {
        org_id,
        book_code,
        posting_period: &posting_period,
        check_version: &snapshot_sha256,
    };
    let extended_report = report.with_finding_refs_v2(&scope, include_copilot_translation)?;
    Ok(PreflightSnapshotWithOrigin {
        legacy_report_jcs,
        snapshot_sha256,
        extended_report,
    })
}

/// Resolves a validated `FindingReferenceV2` into an authorized lookup target.
///
/// Refuses wrong schema version, foreign organization, mismatched book/period, unknown catalog
/// revision, bad translation, and mismatched `object_kind` (for example `MC-12` carrying a
/// fabricated `document` reference).
pub fn resolve_finding_lookup(
    reference: &FindingReferenceV2,
    expected_org: &str,
    expected_book: &str,
    expected_period: &str,
) -> Result<FindingLookupTarget, ProblemDetails> {
    let valid = validate_finding_ref(
        reference,
        expected_org,
        expected_book,
        expected_period,
        KNOWN_CATALOG_REVISIONS,
    )?;
    if valid.origin.catalog != LEDGER_PRECHECK_CATALOG {
        return Err(month_close_err(
            "aifina.ledger.unknown_finding_catalog",
            format!(
                "lookup resolution requires {LEDGER_PRECHECK_CATALOG}, got {}",
                valid.origin.catalog
            ),
            422,
        ));
    }
    let (expected_kind, expected_route) = ledger_object_kind_and_route(&valid.origin.source_code);
    if valid.origin.object_kind != expected_kind {
        return Err(month_close_err(
            "aifina.ledger.invalid_finding_object_kind",
            format!(
                "{} expects objectKind={expected_kind}, got {}",
                valid.origin.source_code, valid.origin.object_kind
            ),
            422,
        ));
    }
    match valid.origin.source_code.as_str() {
        "MC-01" => Ok(FindingLookupTarget::AccountEntries {
            book_code: valid.origin.book_code.clone(),
            posting_period: valid.origin.posting_period.clone(),
            account_ref: valid.origin.object_id.clone(),
            route: expected_route.to_owned(),
        }),
        "MC-12" => {
            if valid.origin.object_id != valid.origin.posting_period {
                return Err(month_close_err(
                    "aifina.ledger.invalid_finding_object_kind",
                    format!(
                        "MC-12 objectId must be posting period {}, got {}",
                        valid.origin.posting_period, valid.origin.object_id
                    ),
                    422,
                ));
            }
            Ok(FindingLookupTarget::PeriodReconciliation {
                book_code: valid.origin.book_code.clone(),
                posting_period: valid.origin.posting_period.clone(),
                route: expected_route.to_owned(),
            })
        }
        _ => Ok(FindingLookupTarget::SourceObject {
            source_code: valid.origin.source_code.clone(),
            object_kind: valid.origin.object_kind.clone(),
            object_id: valid.origin.object_id.clone(),
            book_code: valid.origin.book_code.clone(),
            posting_period: valid.origin.posting_period.clone(),
            route: expected_route.to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::month_close::finding_ref::LEDGER_PRECHECK_REVISION;
    use crate::domain::month_close::inputs::PrecheckFacts;
    use crate::domain::month_close::precheck::PrecheckAuditEngine;
    use aifina_core::{BusinessDate, PrefixedUlid};

    fn quarantine_id() -> PrefixedUlid {
        PrefixedUlid::parse("fbg_01J00000000000000000000001").expect("valid ulid")
    }

    fn sample_facts() -> PrecheckFacts {
        let mut facts = PrecheckFacts::default();
        facts.negative_disallowed_balances.insert("C".into(), -500);
        facts.trial_balance_imbalance_minor = 100;
        facts.open_finbridge_quarantines.push(quarantine_id());
        facts
    }

    #[test]
    fn preserves_legacy_jcs_byte_for_byte_and_resolves_mc12_to_period_only() {
        let end = BusinessDate::new(2026, 12, 31).expect("date");
        let facts = sample_facts();
        let raw = PrecheckAuditEngine::evaluate("2026-12", end, 2, &facts);
        let baseline_jcs = raw.to_jcs().expect("baseline jcs");

        let snap1 =
            attach_origin_snapshot(raw.clone(), "org_01JTESTA", "RSBU", true).expect("snapshot 1");
        let snap2 = attach_origin_snapshot(raw, "org_01JTESTA", "RSBU", true).expect("snapshot 2");

        // Pre-translation v1 report is preserved byte-for-byte across repeated reads.
        assert_eq!(snap1.legacy_report_jcs, baseline_jcs);
        assert_eq!(snap1, snap2);
        assert!(!snap1.legacy_report_jcs.contains("findingRef"));

        // Verify MC-01 -> AccountEntries(C) and MC-12 -> PeriodReconciliation(2026-12).
        let mc01 = snap1
            .extended_report
            .findings
            .iter()
            .find(|f| f.rule_code == "MC-01")
            .and_then(|f| f.finding_ref.as_ref())
            .expect("mc01 ref");
        assert_eq!(mc01.origin.revision, LEDGER_PRECHECK_REVISION);
        assert_eq!(mc01.origin.check_version, snap1.snapshot_sha256);
        assert_eq!(
            resolve_finding_lookup(mc01, "org_01JTESTA", "RSBU", "2026-12").expect("mc01 lookup"),
            FindingLookupTarget::AccountEntries {
                book_code: "RSBU".into(),
                posting_period: "2026-12".into(),
                account_ref: "C".into(),
                route: "ledger.account.entries".into(),
            }
        );

        let mc12 = snap1
            .extended_report
            .findings
            .iter()
            .find(|f| f.rule_code == "MC-12")
            .and_then(|f| f.finding_ref.as_ref())
            .expect("mc12 ref");
        assert_eq!(mc12.origin.source_code, "MC-12");
        assert_eq!(mc12.origin.object_kind, "period");
        assert_eq!(mc12.origin.object_id, "2026-12");
        assert_eq!(
            resolve_finding_lookup(mc12, "org_01JTESTA", "RSBU", "2026-12").expect("mc12 lookup"),
            FindingLookupTarget::PeriodReconciliation {
                book_code: "RSBU".into(),
                posting_period: "2026-12".into(),
                route: "ledger.period.reconciliation".into(),
            }
        );

        // Unmapped MC-21 retains origin with translation = None and resolves to SourceObject.
        let mc21 = snap1
            .extended_report
            .findings
            .iter()
            .find(|f| f.rule_code == "MC-21")
            .and_then(|f| f.finding_ref.as_ref())
            .expect("mc21 ref");
        assert!(mc21.translation.is_none());
        assert_eq!(
            resolve_finding_lookup(mc21, "org_01JTESTA", "RSBU", "2026-12").expect("mc21 lookup"),
            FindingLookupTarget::SourceObject {
                source_code: "MC-21".into(),
                object_kind: "subledger".into(),
                object_id: quarantine_id().to_string(),
                book_code: "RSBU".into(),
                posting_period: "2026-12".into(),
                route: "ledger.finbridge.quarantine".into(),
            }
        );

        // Rollback path: disabling enrichment yields the exact legacy report JCS.
        let rollback = attach_origin_snapshot(
            PrecheckAuditEngine::evaluate("2026-12", end, 2, &facts),
            "org_01JTESTA",
            "RSBU",
            false,
        )
        .expect("rollback snapshot");
        assert_eq!(rollback.legacy_report_jcs, baseline_jcs);
        assert!(rollback.extended_report.findings.iter().all(|f| {
            f.finding_ref
                .as_ref()
                .is_some_and(|r| r.translation.is_none())
        }));
    }

    #[test]
    fn refuses_fabricated_document_for_mc12_and_cross_org_lookup() {
        let end = BusinessDate::new(2026, 12, 31).expect("date");
        let raw = PrecheckAuditEngine::evaluate("2026-12", end, 2, &sample_facts());
        let snap = attach_origin_snapshot(raw, "org_01JTESTA", "RSBU", true).expect("snapshot");

        let mut fabricated_kind = snap
            .extended_report
            .findings
            .iter()
            .find(|f| f.rule_code == "MC-12")
            .and_then(|f| f.finding_ref.as_ref())
            .expect("mc12 ref")
            .clone();
        fabricated_kind.origin.object_kind = "document".into();
        fabricated_kind.origin.object_id = "doc_01JFAKE".into();
        let e = resolve_finding_lookup(&fabricated_kind, "org_01JTESTA", "RSBU", "2026-12")
            .expect_err("fabricated document kind");
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ledger.invalid_finding_object_kind")
        );

        let mut fabricated_id = snap
            .extended_report
            .findings
            .iter()
            .find(|f| f.rule_code == "MC-12")
            .and_then(|f| f.finding_ref.as_ref())
            .expect("mc12 ref")
            .clone();
        fabricated_id.origin.object_id = "doc_01JFAKE".into();
        let e = resolve_finding_lookup(&fabricated_id, "org_01JTESTA", "RSBU", "2026-12")
            .expect_err("fabricated document id");
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ledger.invalid_finding_object_kind")
        );

        // Cross-org lookup is rejected with 403.
        let mc12 = snap
            .extended_report
            .findings
            .iter()
            .find(|f| f.rule_code == "MC-12")
            .and_then(|f| f.finding_ref.as_ref())
            .expect("mc12 ref");
        let e =
            resolve_finding_lookup(mc12, "org_01JOTHER", "RSBU", "2026-12").expect_err("cross org");
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.auth.permission_denied")
        );

        // Re-enriching an already enriched report is rejected so v1 snapshot cannot be corrupted.
        let e = attach_origin_snapshot(snap.extended_report, "org_01JTESTA", "RSBU", true)
            .expect_err("double enrich");
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ledger.precheck_already_enriched")
        );
    }
}
