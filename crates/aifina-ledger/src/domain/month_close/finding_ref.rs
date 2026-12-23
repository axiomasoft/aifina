//! Versioned (`v2`) month-close finding reference contract distinguishing origin across catalogs.
//!
//! Legacy (`v1`) findings carry only `{ ruleCode, severity, objectRef, message }`, so `MC-01`
//! emitted by the ledger precheck (`negative balance`) and `MC-01` emitted after translating
//! ledger `MC-12` (`trial balance`) collide in the analytics copilot. `FindingReferenceV2`
//! preserves the immutable origin key alongside an optional versioned display translation.

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use super::month_close_err;
use super::precheck::{PrecheckFinding, PrecheckSeverity};

/// Schema version tag for versioned finding references.
pub const FINDING_REF_SCHEMA_V2: &str = "2";
/// Canonical catalog identifier for the ledger precheck engine (`L1` in tests).
pub const LEDGER_PRECHECK_CATALOG: &str = "ledger_precheck";
/// Current revision identifier for the 36-check ledger precheck catalog.
pub const LEDGER_PRECHECK_REVISION: &str = "mc-36-l1";
/// Canonical catalog identifier for the analytics copilot (`A1` in tests).
pub const COPILOT_ANALYTICS_CATALOG: &str = "analytics_copilot";
/// Current revision identifier for the 36-check analytics copilot catalog.
pub const COPILOT_ANALYTICS_REVISION: &str = "mc-36-a1";
/// Version identifier for the 7-pair `L1 -> A1` translation table.
pub const LEDGER_TO_COPILOT_TRANSLATION_VERSION: &str = "l1-to-a1.v1";

/// Allowed `(catalog, revision)` pairs recognized by this build.
pub const KNOWN_CATALOG_REVISIONS: &[(&str, &str)] = &[
    (LEDGER_PRECHECK_CATALOG, LEDGER_PRECHECK_REVISION),
    (COPILOT_ANALYTICS_CATALOG, COPILOT_ANALYTICS_REVISION),
];

/// Exact 7-pair mapping from ledger precheck (`mc-36-l1`) to analytics copilot (`mc-36-a1`):
/// `(source_code, display_code, action_route)`.
pub const LEDGER_TO_COPILOT_MAP: &[(&str, &str, &str)] = &[
    ("MC-01", "MC-02", "ledger.account.entries"),
    ("MC-07", "MC-08", "ledger.ar.advances"),
    ("MC-08", "MC-09", "ledger.ap.advances"),
    ("MC-12", "MC-01", "ledger.period.reconciliation"),
    ("MC-18", "MC-07", "ledger.bank.statement_gap"),
    ("MC-24", "MC-04", "ledger.transit.items"),
    ("MC-29", "MC-30", "ledger.fx.rates"),
];

/// Authoritative source class producing a month-close finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FindingSourceKind {
    /// Core ledger Stage 0 precheck evaluator (`PrecheckAuditEngine`).
    LedgerPrecheck,
    /// Standalone analytics copilot predicate (`mc_predicates_01_to_15` / `27_to_36`).
    CopilotPredicate,
    /// Signed `.atcp` pack predicate (`mc_predicates_16_to_26`).
    SignedPackRule,
}

/// Immutable origin key uniquely identifying a finding before any catalog translation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingOriginKey {
    /// Organization identifier (`org_...`).
    pub org_id: String,
    /// Book scope (`RSBU`, `MGMT`, etc.).
    pub book_code: String,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Evaluation snapshot/check version (e.g. schedule SHA-256 or check revision).
    pub check_version: String,
    /// Catalog that originally emitted `source_code`.
    pub catalog: String,
    /// Revision of the originating catalog.
    pub revision: String,
    /// Original un-translated rule code inside `(catalog, revision)`.
    pub source_code: String,
    /// Domain kind of the offending object (`account`, `period`, `document`, `party`, etc.).
    pub object_kind: String,
    /// Identifier of the offending object.
    pub object_id: String,
}

/// Optional display translation mapping an origin code into a consumer catalog.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingTranslation {
    /// Consumer catalog identifier.
    pub target_catalog: String,
    /// Consumer catalog revision.
    pub target_revision: String,
    /// Translated display code inside `(target_catalog, target_revision)`.
    pub display_code: String,
    /// Version of the translation table that produced this mapping.
    pub translation_version: String,
}

/// Versioned (`v2`) reference attaching immutable provenance and an optional display mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingReferenceV2 {
    /// Contract schema version (strictly `"2"`).
    pub schema_version: String,
    /// Immutable origin key before translation.
    pub origin: FindingOriginKey,
    /// Optional mapping to a consumer display catalog (`None` for standalone or unmapped rules).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<FindingTranslation>,
    /// Finding severity level.
    pub severity: PrecheckSeverity,
    /// Authoritative source engine that emitted the finding.
    pub source: FindingSourceKind,
    /// Safe drill-down route derived strictly from the origin meaning.
    pub action_route: String,
}

/// Context required to build or verify scoped `FindingReferenceV2` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingScope<'a> {
    /// Expected organization ID.
    pub org_id: &'a str,
    /// Expected book code.
    pub book_code: &'a str,
    /// Expected posting period (`YYYY-MM`).
    pub posting_period: &'a str,
    /// Evaluation snapshot/check version.
    pub check_version: &'a str,
}

/// Legacy `v1` finding downgraded to explicit read-only mode (no guessed auto-fix).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadOnlyLegacyFinding {
    /// Original unversioned finding payload.
    pub finding: PrecheckFinding,
    /// Always `false`: origin catalog and revision were not confirmed.
    pub origin_confirmed: bool,
    /// Always `false`: automated fix/navigation guessing is forbidden.
    pub auto_fix_allowed: bool,
    /// Always `true`: caller must re-run check with v2 provenance before acting.
    pub refresh_required: bool,
}

/// Downgrades a `v1` finding without confirmed origin to a read-only record.
#[must_use]
pub fn classify_v1_readonly(finding: PrecheckFinding) -> ReadOnlyLegacyFinding {
    ReadOnlyLegacyFinding {
        finding,
        origin_confirmed: false,
        auto_fix_allowed: false,
        refresh_required: true,
    }
}

/// Looks up the default drill-down route and object kind for a ledger precheck code.
#[must_use]
pub fn ledger_object_kind_and_route(source_code: &str) -> (&'static str, &'static str) {
    match source_code {
        "MC-01" => ("account", "ledger.account.entries"),
        "MC-04" => ("journal_line", "ledger.precheck.subkonto"),
        "MC-07" => ("party", "ledger.ar.advances"),
        "MC-08" => ("party", "ledger.ap.advances"),
        "MC-09" => ("account", "ledger.vat.advances"),
        "MC-12" => ("period", "ledger.period.reconciliation"),
        "MC-18" => ("bank_statement", "ledger.bank.statement_gap"),
        "MC-21" => ("subledger", "ledger.finbridge.quarantine"),
        "MC-24" => ("transit", "ledger.transit.items"),
        "MC-29" => ("currency", "ledger.fx.rates"),
        "MC-34" => ("asset", "ledger.assets.schedules"),
        _ => ("object", "ledger.precheck.source"),
    }
}

/// Translates one ledger precheck code into the analytics copilot catalog without losing origin.
///
/// Fails closed on unknown catalog/revision. Unmapped ledger codes (e.g. `MC-04`, `MC-09`,
/// `MC-21`, `MC-34`) return `Ok(None)` so callers retain them without guessing.
pub fn translate_ledger_code(
    catalog: &str,
    revision: &str,
    source_code: &str,
) -> Result<Option<(FindingTranslation, &'static str)>, ProblemDetails> {
    if catalog != LEDGER_PRECHECK_CATALOG || revision != LEDGER_PRECHECK_REVISION {
        return Err(month_close_err(
            "aifina.ledger.unknown_finding_catalog",
            format!("unsupported finding catalog/revision: {catalog}@{revision}"),
            422,
        ));
    }
    Ok(LEDGER_TO_COPILOT_MAP
        .iter()
        .find(|(src, _, _)| *src == source_code)
        .map(|(_, display, route)| {
            (
                FindingTranslation {
                    target_catalog: COPILOT_ANALYTICS_CATALOG.to_owned(),
                    target_revision: COPILOT_ANALYTICS_REVISION.to_owned(),
                    display_code: (*display).to_owned(),
                    translation_version: LEDGER_TO_COPILOT_TRANSLATION_VERSION.to_owned(),
                },
                *route,
            )
        }))
}

/// Builds a `FindingReferenceV2` for a ledger precheck finding inside the given scope.
pub fn build_ledger_finding_ref(
    scope: &FindingScope<'_>,
    source_code: &str,
    severity: PrecheckSeverity,
    object_id: &str,
    include_copilot_translation: bool,
) -> Result<FindingReferenceV2, ProblemDetails> {
    let (object_kind, default_route) = ledger_object_kind_and_route(source_code);
    let (translation, route) = if include_copilot_translation {
        match translate_ledger_code(
            LEDGER_PRECHECK_CATALOG,
            LEDGER_PRECHECK_REVISION,
            source_code,
        )? {
            Some((tr, r)) => (Some(tr), r),
            None => (None, default_route),
        }
    } else {
        (None, default_route)
    };
    Ok(FindingReferenceV2 {
        schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
        origin: FindingOriginKey {
            org_id: scope.org_id.to_owned(),
            book_code: scope.book_code.to_owned(),
            posting_period: scope.posting_period.to_owned(),
            check_version: scope.check_version.to_owned(),
            catalog: LEDGER_PRECHECK_CATALOG.to_owned(),
            revision: LEDGER_PRECHECK_REVISION.to_owned(),
            source_code: source_code.to_owned(),
            object_kind: object_kind.to_owned(),
            object_id: object_id.to_owned(),
        },
        translation,
        severity,
        source: FindingSourceKind::LedgerPrecheck,
        action_route: route.to_owned(),
    })
}

/// Validates a `FindingReferenceV2` against caller scope and known catalog revisions.
///
/// Rejects missing/unknown versions, foreign organizations, mismatched book/period, unknown
/// catalog revisions, and inconsistent translations before any consumer acts on the finding.
pub fn validate_finding_ref<'a>(
    reference: &'a FindingReferenceV2,
    expected_org: &str,
    expected_book: &str,
    expected_period: &str,
    allowed_revisions: &[(&str, &str)],
) -> Result<&'a FindingReferenceV2, ProblemDetails> {
    if reference.schema_version != FINDING_REF_SCHEMA_V2 {
        return Err(month_close_err(
            "aifina.ledger.unsupported_finding_version",
            format!(
                "expected finding schema version {FINDING_REF_SCHEMA_V2}, got {}",
                reference.schema_version
            ),
            422,
        ));
    }
    if reference.origin.org_id != expected_org {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_FINDING_ORG_MISMATCH",
            403,
        ));
    }
    if reference.origin.book_code != expected_book
        || reference.origin.posting_period != expected_period
    {
        return Err(month_close_err(
            "aifina.ledger.finding_context_mismatch",
            format!(
                "finding scope {}/{} does not match {expected_book}/{expected_period}",
                reference.origin.book_code, reference.origin.posting_period
            ),
            409,
        ));
    }
    if !allowed_revisions
        .iter()
        .any(|(cat, rev)| *cat == reference.origin.catalog && *rev == reference.origin.revision)
    {
        return Err(month_close_err(
            "aifina.ledger.unknown_finding_catalog",
            format!(
                "unknown finding catalog/revision: {}@{}",
                reference.origin.catalog, reference.origin.revision
            ),
            422,
        ));
    }
    if let Some(tr) = &reference.translation {
        if reference.origin.catalog != LEDGER_PRECHECK_CATALOG {
            return Err(month_close_err(
                "aifina.ledger.invalid_finding_translation",
                "standalone finding must not carry a ledger translation",
                422,
            ));
        }
        let expected = translate_ledger_code(
            &reference.origin.catalog,
            &reference.origin.revision,
            &reference.origin.source_code,
        )?;
        match expected {
            Some((exp_tr, _)) if exp_tr == *tr => {}
            _ => {
                return Err(month_close_err(
                    "aifina.ledger.invalid_finding_translation",
                    format!(
                        "translation mismatch for {}@{} {}",
                        reference.origin.catalog,
                        reference.origin.revision,
                        reference.origin.source_code
                    ),
                    422,
                ));
            }
        }
    }
    Ok(reference)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::month_close::inputs::PrecheckFacts;
    use crate::domain::month_close::precheck::PrecheckAuditEngine;
    use aifina_core::BusinessDate;

    fn scope<'a>(org: &'a str) -> FindingScope<'a> {
        FindingScope {
            org_id: org,
            book_code: "RSBU",
            posting_period: "2026-12",
            check_version: "chk-v1",
        }
    }

    #[test]
    fn z156_two_mc01_origins_stay_distinct_and_resolve_independently() {
        let mut facts = PrecheckFacts::default();
        facts.negative_disallowed_balances.insert("C".into(), -500);
        facts.trial_balance_imbalance_minor = 100;
        let end = BusinessDate::new(2026, 12, 31).expect("valid date");
        let base = PrecheckAuditEngine::evaluate("2026-12", end, 2, &facts);
        let sc = scope("org_01JTESTA");
        let enriched = base.clone().with_finding_refs_v2(&sc, true).expect("refs");

        // Legacy v1 fields remain intact for old readers and rollback.
        let v1_json = serde_json::to_value(&base).expect("v1 json");
        assert!(v1_json["findings"][0].get("findingRef").is_none());

        let neg = enriched
            .findings
            .iter()
            .find(|f| f.rule_code == "MC-01")
            .and_then(|f| f.finding_ref.as_ref())
            .expect("MC-01 ref");
        let imb = enriched
            .findings
            .iter()
            .find(|f| f.rule_code == "MC-12")
            .and_then(|f| f.finding_ref.as_ref())
            .expect("MC-12 ref");

        assert_eq!(neg.origin.source_code, "MC-01");
        assert_eq!(neg.origin.object_kind, "account");
        assert_eq!(neg.origin.object_id, "C");
        assert_eq!(
            neg.translation.as_ref().map(|t| t.display_code.as_str()),
            Some("MC-02")
        );
        assert_eq!(neg.action_route, "ledger.account.entries");

        assert_eq!(imb.origin.source_code, "MC-12");
        assert_eq!(imb.origin.object_kind, "period");
        assert_eq!(imb.origin.object_id, "2026-12");
        assert_eq!(
            imb.translation.as_ref().map(|t| t.display_code.as_str()),
            Some("MC-01")
        );
        assert_eq!(imb.action_route, "ledger.period.reconciliation");

        // Standalone copilot MC-01 stays distinguishable from translated L1 MC-12.
        let standalone_a1 = FindingReferenceV2 {
            schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
            origin: FindingOriginKey {
                org_id: "org_01JTESTA".into(),
                book_code: "RSBU".into(),
                posting_period: "2026-12".into(),
                check_version: "chk-v1".into(),
                catalog: COPILOT_ANALYTICS_CATALOG.into(),
                revision: COPILOT_ANALYTICS_REVISION.into(),
                source_code: "MC-01".into(),
                object_kind: "period".into(),
                object_id: "2026-12".into(),
            },
            translation: None,
            severity: PrecheckSeverity::Blocking,
            source: FindingSourceKind::CopilotPredicate,
            action_route: "analytics.off_balance".into(),
        };
        assert_ne!(imb.origin, standalone_a1.origin);
        assert!(
            validate_finding_ref(
                &standalone_a1,
                "org_01JTESTA",
                "RSBU",
                "2026-12",
                KNOWN_CATALOG_REVISIONS
            )
            .is_ok()
        );

        // Unmapped ledger code MC-21 retains origin with translation = None (never dropped).
        let mc21 = build_ledger_finding_ref(&sc, "MC-21", PrecheckSeverity::Blocking, "q-1", true)
            .expect("mc21");
        assert!(mc21.translation.is_none());
        assert_eq!(mc21.origin.source_code, "MC-21");
        assert!(
            validate_finding_ref(
                &mc21,
                "org_01JTESTA",
                "RSBU",
                "2026-12",
                KNOWN_CATALOG_REVISIONS
            )
            .is_ok()
        );

        // Fixing only account C leaves period imbalance E blocking.
        facts.negative_disallowed_balances.clear();
        let after = PrecheckAuditEngine::evaluate("2026-12", end, 2, &facts);
        assert!(!after.passed);
        assert_eq!(after.findings.len(), 1);
        assert_eq!(after.findings[0].rule_code, "MC-12");
    }

    #[test]
    fn z157_refuses_missing_version_unknown_revision_bad_mapping_and_foreign_org() {
        let sc = scope("org_01JTESTA");
        let valid = build_ledger_finding_ref(&sc, "MC-01", PrecheckSeverity::Blocking, "C", true)
            .expect("valid ref");

        // Missing / unsupported version -> 422.
        let mut no_ver = valid.clone();
        no_ver.schema_version = String::new();
        let e = validate_finding_ref(
            &no_ver,
            "org_01JTESTA",
            "RSBU",
            "2026-12",
            KNOWN_CATALOG_REVISIONS,
        )
        .expect_err("missing version");
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ledger.unsupported_finding_version")
        );

        // Unknown catalog revision -> 422.
        let mut bad_rev = valid.clone();
        bad_rev.origin.revision = "mc-36-l99".into();
        let e = validate_finding_ref(
            &bad_rev,
            "org_01JTESTA",
            "RSBU",
            "2026-12",
            KNOWN_CATALOG_REVISIONS,
        )
        .expect_err("unknown revision");
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ledger.unknown_finding_catalog")
        );

        // Translation table mismatch (e.g. MC-01 falsely mapped to MC-01) -> 422.
        let mut bad_map = valid.clone();
        if let Some(t) = bad_map.translation.as_mut() {
            t.display_code = "MC-01".into();
        }
        let e = validate_finding_ref(
            &bad_map,
            "org_01JTESTA",
            "RSBU",
            "2026-12",
            KNOWN_CATALOG_REVISIONS,
        )
        .expect_err("bad translation");
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ledger.invalid_finding_translation")
        );

        // Unmapped code carrying fabricated translation -> 422.
        let mut bad_mc21 =
            build_ledger_finding_ref(&sc, "MC-21", PrecheckSeverity::Blocking, "q-1", false)
                .expect("mc21");
        bad_mc21.translation = Some(FindingTranslation {
            target_catalog: COPILOT_ANALYTICS_CATALOG.into(),
            target_revision: COPILOT_ANALYTICS_REVISION.into(),
            display_code: "MC-21".into(),
            translation_version: LEDGER_TO_COPILOT_TRANSLATION_VERSION.into(),
        });
        let e = validate_finding_ref(
            &bad_mc21,
            "org_01JTESTA",
            "RSBU",
            "2026-12",
            KNOWN_CATALOG_REVISIONS,
        )
        .expect_err("fabricated mc21 mapping");
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ledger.invalid_finding_translation")
        );

        // Foreign organization response -> 403 dropped.
        let e = validate_finding_ref(
            &valid,
            "org_01JOTHER",
            "RSBU",
            "2026-12",
            KNOWN_CATALOG_REVISIONS,
        )
        .expect_err("cross-org");
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.auth.permission_denied")
        );

        // Changed context (book or period) -> 409.
        let e = validate_finding_ref(
            &valid,
            "org_01JTESTA",
            "MGMT",
            "2026-12",
            KNOWN_CATALOG_REVISIONS,
        )
        .expect_err("wrong book");
        assert_eq!(
            (e.status, e.code.as_str()),
            (409, "aifina.ledger.finding_context_mismatch")
        );

        // Legacy v1 finding is downgraded to read-only without guessing fixes.
        let ro = classify_v1_readonly(PrecheckFinding {
            rule_code: "MC-01".into(),
            severity: PrecheckSeverity::Blocking,
            object_ref: "C".into(),
            message: "negative balance -500".into(),
            finding_ref: None,
        });
        assert!(!ro.origin_confirmed);
        assert!(!ro.auto_fix_allowed);
        assert!(ro.refresh_required);
    }
}
