//! Integration contract tests for `J05b` multi-source month-close readiness aggregation.
//!
//! Exercises `adapters::month_close::evaluate_preflight_readiness` over real `J01`/`J02` origin
//! checks, all six `J04b..g` source ports, and `J05a` confirmation/receipt guards across
//! `Z157`, `Z158`, `Z159`, `Z160`, repeated reads, rollback JCS preservation, and second amounts.

#[path = "support/month_close_policy.rs"]
mod close_policy;
#[path = "month_close_admission/mem_repo.rs"]
mod mem_repo;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use aifina_core::{BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails, WireMoney};
use aifina_ledger::adapters::month_close::evaluate_preflight_readiness;
use aifina_ledger::application::month_close_dag::MonthCloseDagOrchestrator;
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::CloseRunStatus;
use aifina_ledger::domain::month_close::consent::{
    BudgetSliceRef, CLOSE_CONSENT_SCHEMA_V2, CloseConfirmationV2, CloseReceiptV2,
    read_stored_receipt, validate_close_confirmation,
};
use aifina_ledger::domain::month_close::finding_ref::{
    COPILOT_ANALYTICS_CATALOG, COPILOT_ANALYTICS_REVISION, FINDING_REF_SCHEMA_V2, FindingOriginKey,
    FindingReferenceV2, FindingSourceKind, FindingTranslation, LEDGER_PRECHECK_CATALOG,
    LEDGER_TO_COPILOT_TRANSLATION_VERSION,
};
use aifina_ledger::domain::month_close::inputs::PrecheckFacts;
use aifina_ledger::domain::month_close::precheck::{
    PrecheckAuditEngine, PrecheckFinding, PrecheckSeverity,
};
use aifina_ledger::domain::month_close::readiness::batches::{
    BatchItemOutcome, BatchTransition, DEFAULT_MAX_BATCH_PAGES, POSTING_BATCH_ROUTE,
    PostingBatchPage, PostingBatchPort, PostingBatchRow,
};
use aifina_ledger::domain::month_close::readiness::drafts::{
    DEFAULT_MAX_DRAFT_PAGES, DRAFT_QUEUE_ROUTE, DraftQueueItem, DraftQueuePage, DraftQueuePort,
    DraftTransition, DraftVersionStatus,
};
use aifina_ledger::domain::month_close::readiness::exchange::{
    DEFAULT_MAX_EXCHANGE_PAGES, EXTERNAL_EXCHANGE_ROUTE, ExchangeDeliveryStage,
    ExchangeReceiptPage, ExchangeReceiptRecord, ExchangeTransition, ExternalExchangePort,
};
use aifina_ledger::domain::month_close::readiness::imports::{
    DEFAULT_MAX_IMPORT_PAGES, IMPORT_RECON_ROUTE, ImportReconciliationPage,
    ImportReconciliationPort, ImportStreamRecord, ImportTransition, TotalPair,
};
use aifina_ledger::domain::month_close::readiness::originals::{
    DEFAULT_MAX_ORIGINAL_PAGES, ORIGINAL_MATCH_ROUTE, OriginalMatchingPort, OriginalPairPage,
    OriginalPairRecord, OriginalSideVersion, OriginalTransition, PairResolutionState,
};
use aifina_ledger::domain::month_close::readiness::shifts::{
    DEFAULT_MAX_SHIFT_PAGES, DeliveredShiftRecord, ExpectedShiftPoint, SHIFT_HANDOVER_ROUTE,
    ShiftHandoverPage, ShiftHandoverPort, ShiftPointKey, ShiftTransition,
};
use aifina_ledger::domain::month_close::readiness::{
    BOUNDARY_DATE_MISMATCH, ExceptionStatus, FOREIGN_ORG_RESPONSE_DROPPED,
    LEGACY_FINDING_ORIGIN_UNKNOWN, MandatorySourcePorts, ProviderState, ReadinessAction,
    ReadinessAggregationInput, ReadinessException, ReadinessPermissions, ReadinessProviderKind,
    ReadinessSourceError, WarningAcknowledgement, apply_warning_acknowledgement,
    validate_readiness_v2,
};
use aifina_ledger::ports::month_close::CloseRunOutcomeKind;
use mem_repo::{MemCloseRepo, block_ready};

const ORG_A: &str = "org_01JTESTA";
const ORG_B: &str = "org_01JTESTB";
const PERIOD: &str = "2026-12";
const AS_OF: &str = "2026-12-31";
const EVAL_AT_MS: i64 = 1_798_700_000_000;
const MAX_AGE_SECS: i64 = 3600;

#[expect(clippy::expect_used, reason = "test fixture builder")]
fn end_date() -> BusinessDate {
    BusinessDate::new(2026, 12, 31).expect("valid date")
}

fn chief_accountant_perms() -> ReadinessPermissions {
    // Matches `aifina-authz/src/persona_masks.rs`: ChiefAccountant has `entry.read` + `month_close.run`, no `soft_close`.
    ReadinessPermissions::from_abilities(&["ledger.entry.read", "ledger.month_close.run"])
}

fn cfo_perms() -> ReadinessPermissions {
    // Matches `aifina-authz/src/persona_masks.rs`: CFO has `entry.read` + `soft_close`, no `month_close.run`.
    ReadinessPermissions::from_abilities(&["ledger.entry.read", "ledger.period.soft_close"])
}

fn full_operator_perms() -> ReadinessPermissions {
    ReadinessPermissions::from_abilities(&[
        "ledger.entry.read",
        "ledger.month_close.run",
        "ledger.period.soft_close",
    ])
}

#[expect(clippy::expect_used, reason = "test fixture builder")]
fn q_id() -> PrefixedUlid {
    PrefixedUlid::parse("fbg_01J00000000000000000000001").expect("valid ulid")
}

struct StubDrafts(DraftQueuePage, AtomicU64);
impl DraftQueuePort for StubDrafts {
    fn read_draft_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<DraftQueuePage, ProblemDetails> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Ok(self.0.clone())
    }
}

struct StubImports(ImportReconciliationPage, AtomicU64);
impl ImportReconciliationPort for StubImports {
    fn read_import_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<ImportReconciliationPage, ProblemDetails> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Ok(self.0.clone())
    }
}

struct StubShifts(ShiftHandoverPage, AtomicU64);
impl ShiftHandoverPort for StubShifts {
    fn read_shift_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<ShiftHandoverPage, ProblemDetails> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Ok(self.0.clone())
    }
}

struct StubBatches(PostingBatchPage, AtomicU64);
impl PostingBatchPort for StubBatches {
    fn read_batch_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<PostingBatchPage, ProblemDetails> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Ok(self.0.clone())
    }
}

struct StubOriginals(OriginalPairPage, AtomicU64);
impl OriginalMatchingPort for StubOriginals {
    fn read_original_pair_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<OriginalPairPage, ProblemDetails> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Ok(self.0.clone())
    }
}

struct StubExchange(ExchangeReceiptPage, AtomicU64);
impl ExternalExchangePort for StubExchange {
    fn read_exchange_page(
        &self,
        _org_id: &str,
        _book_code: &str,
        _posting_period: &str,
        _policy_version: &str,
        _cursor: Option<&str>,
    ) -> Result<ExchangeReceiptPage, ProblemDetails> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Ok(self.0.clone())
    }
}

fn total_pair(label: &str, expected: i64, observed: i64) -> TotalPair {
    TotalPair {
        label: label.to_owned(),
        currency: CurrencyCode::RUB,
        expected_minor: expected,
        observed_minor: observed,
    }
}

#[test]
fn z157_readonly_legacy_unknown_rev_mc21_missing_tax_foreign_org_and_duplicate_links() {
    for (neg_bal, imbalance) in [(-500_i64, 100_i64), (-750_i64, 250_i64)] {
        let mut facts = PrecheckFacts::default();
        facts
            .negative_disallowed_balances
            .insert("C".into(), neg_bal);
        facts.trial_balance_imbalance_minor = imbalance;
        facts.open_finbridge_quarantines.push(q_id());
        let raw = PrecheckAuditEngine::evaluate(PERIOD, end_date(), 2, &facts);
        let raw_jcs = raw.to_jcs().expect("baseline v1 jcs");

        let copilot_findings = vec![
            // Translated duplicate of L1 MC-12 -> A1 MC-01 (must be linked, not duplicated).
            FindingReferenceV2 {
                schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
                origin: FindingOriginKey {
                    org_id: ORG_A.to_owned(),
                    book_code: "RSBU".to_owned(),
                    posting_period: PERIOD.to_owned(),
                    check_version: "cop-v1".to_owned(),
                    catalog: COPILOT_ANALYTICS_CATALOG.to_owned(),
                    revision: COPILOT_ANALYTICS_REVISION.to_owned(),
                    source_code: "MC-01".to_owned(),
                    object_kind: "period".to_owned(),
                    object_id: PERIOD.to_owned(),
                },
                translation: None,
                severity: PrecheckSeverity::Blocking,
                source: FindingSourceKind::LedgerPrecheck,
                action_route: "ledger.period.reconciliation".to_owned(),
            },
            // Standalone A1 MC-01 (must be preserved separately, never collapsed into L1 MC-12).
            FindingReferenceV2 {
                schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
                origin: FindingOriginKey {
                    org_id: ORG_A.to_owned(),
                    book_code: "RSBU".to_owned(),
                    posting_period: PERIOD.to_owned(),
                    check_version: "cop-v1".to_owned(),
                    catalog: COPILOT_ANALYTICS_CATALOG.to_owned(),
                    revision: COPILOT_ANALYTICS_REVISION.to_owned(),
                    source_code: "MC-01".to_owned(),
                    object_kind: "period".to_owned(),
                    object_id: PERIOD.to_owned(),
                },
                translation: None,
                severity: PrecheckSeverity::Blocking,
                source: FindingSourceKind::CopilotPredicate,
                action_route: "analytics.off_balance".to_owned(),
            },
            // Unknown revision (must record source error without guessing).
            FindingReferenceV2 {
                schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
                origin: FindingOriginKey {
                    org_id: ORG_A.to_owned(),
                    book_code: "RSBU".to_owned(),
                    posting_period: PERIOD.to_owned(),
                    check_version: "cop-v99".to_owned(),
                    catalog: LEDGER_PRECHECK_CATALOG.to_owned(),
                    revision: "mc-unknown-r99".to_owned(),
                    source_code: "MC-01".to_owned(),
                    object_kind: "account".to_owned(),
                    object_id: "C".to_owned(),
                },
                translation: Some(FindingTranslation {
                    target_catalog: COPILOT_ANALYTICS_CATALOG.to_owned(),
                    target_revision: COPILOT_ANALYTICS_REVISION.to_owned(),
                    display_code: "MC-02".to_owned(),
                    translation_version: LEDGER_TO_COPILOT_TRANSLATION_VERSION.to_owned(),
                }),
                severity: PrecheckSeverity::Blocking,
                source: FindingSourceKind::LedgerPrecheck,
                action_route: "ledger.account.entries".to_owned(),
            },
            // Foreign org response (must be dropped without leaking object IDs).
            FindingReferenceV2 {
                schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
                origin: FindingOriginKey {
                    org_id: ORG_B.to_owned(),
                    book_code: "RSBU".to_owned(),
                    posting_period: PERIOD.to_owned(),
                    check_version: "cop-v1".to_owned(),
                    catalog: COPILOT_ANALYTICS_CATALOG.to_owned(),
                    revision: COPILOT_ANALYTICS_REVISION.to_owned(),
                    source_code: "MC-07".to_owned(),
                    object_kind: "party".to_owned(),
                    object_id: "pty_FOREIGN_SECRET".to_owned(),
                },
                translation: None,
                severity: PrecheckSeverity::Blocking,
                source: FindingSourceKind::CopilotPredicate,
                action_route: "ledger.ar.advances".to_owned(),
            },
        ];

        let legacy_unversioned = vec![PrecheckFinding {
            rule_code: "MC-01".to_owned(),
            severity: PrecheckSeverity::Blocking,
            object_ref: "C".to_owned(),
            message: format!("legacy unversioned {neg_bal}"),
            finding_ref: None,
        }];

        let out = evaluate_preflight_readiness(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: PERIOD,
            policy_version: "p7",
            snapshot_version: "H",
            as_of_date: AS_OF,
            ledger_precheck: raw,
            include_copilot_translation: true,
            copilot_findings,
            copilot_source_error: Some(ReadinessSourceError {
                source: "analytics_copilot".to_owned(),
                reason_code: "copilot_tax_inputs_missing".to_owned(),
                refresh_required: true,
                blocks_close: true,
                assignee_role: "chief_accountant".to_owned(),
            }),
            legacy_unversioned_findings: legacy_unversioned,
            sources: MandatorySourcePorts::default(),
            acknowledgements: Vec::new(),
            extra_exceptions: Vec::new(),
            permissions: full_operator_perms(),
        })
        .expect("readiness aggregation");

        // Rollback snapshot is byte-identical to pre-enrichment v1 JCS.
        assert_eq!(out.legacy_report_jcs, raw_jcs);
        assert!(!out.legacy_report_jcs.contains("findingRef"));
        assert!(!out.dag_executed);
        assert!(!out.exceptions_auto_approved);
        assert!(!out.readiness.can_execute_close);
        assert!(out.readiness.refresh_required);
        assert!(!out.readiness.origin_confirmed);
        assert!(
            !out.readiness
                .allowed_actions
                .contains(&ReadinessAction::RunMonthClose)
        );

        // Translated duplicate linked; standalone A1 MC-01 preserved; MC-21 kept unmapped & blocking.
        assert_eq!(out.linked_duplicates.len(), 1);
        assert_eq!(
            out.linked_duplicates[0].ledger_origin.origin.source_code,
            "MC-12"
        );
        assert_eq!(out.standalone_copilot_findings.len(), 1);
        assert_eq!(
            out.standalone_copilot_findings[0].source,
            FindingSourceKind::CopilotPredicate
        );
        let mc21 = out
            .readiness
            .exceptions
            .iter()
            .find(|e| e.code == "MC-21")
            .expect("MC-21 retained");
        assert_eq!(mc21.severity, PrecheckSeverity::Blocking);
        assert!(
            mc21.finding_ref
                .as_ref()
                .is_some_and(|r| r.translation.is_none())
        );

        // Legacy finding downgraded read-only without guessing.
        assert_eq!(out.readonly_legacy_findings.len(), 1);
        assert!(!out.readonly_legacy_findings[0].origin_confirmed);
        assert!(!out.readonly_legacy_findings[0].auto_fix_allowed);
        assert!(out.readonly_legacy_findings[0].refresh_required);

        // Source errors tracked separately; foreign org ID never leaked.
        let reason_codes: Vec<&str> = out
            .source_errors
            .iter()
            .map(|e| e.reason_code.as_str())
            .collect();
        assert!(reason_codes.contains(&FOREIGN_ORG_RESPONSE_DROPPED));
        assert!(reason_codes.contains(&LEGACY_FINDING_ORIGIN_UNKNOWN));
        assert!(reason_codes.contains(&"copilot_tax_inputs_missing"));
        assert!(reason_codes.contains(&"aifina.ledger.unknown_finding_catalog"));
        let serialized = serde_json::to_string(&out).expect("serialize");
        assert!(!serialized.contains("pty_FOREIGN_SECRET"));
        assert!(!serialized.contains(ORG_B));
    }
}

#[test]
fn z158_three_sources_partial_clear_slice_drift_and_unavailable_not_zero() {
    for (excess_obs, excess_exp) in [(499_i64, 500_i64), (799_i64, 800_i64)] {
        let required = [
            ReadinessProviderKind::DocumentDrafts,
            ReadinessProviderKind::SubledgerImport,
            ReadinessProviderKind::ShiftHandover,
        ];
        let drafts = StubDrafts(
            DraftQueuePage {
                items: vec![DraftQueueItem {
                    doc_id: "doc_1".to_owned(),
                    version_status: DraftVersionStatus::Draft,
                    draft_revision: 1,
                    queue_ref: format!("{DRAFT_QUEUE_ROUTE}?docId=doc_1"),
                    assignee_role: "accountant".to_owned(),
                    available_transition: DraftTransition::OpenDraftQueue,
                }],
                next_cursor: None,
                watermark: "d-H".to_owned(),
                snapshot_version: "H".to_owned(),
                expected_total: Some(1),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );
        let imports_bad = StubImports(
            ImportReconciliationPage {
                items: vec![ImportStreamRecord {
                    stream_id: "imp_1".to_owned(),
                    currency: CurrencyCode::RUB,
                    boundary_cursor: 100,
                    source_tail_cursor: 100,
                    ack_cursor: 100,
                    open_quarantine_count: 0,
                    receivables_pair: total_pair("ar", 10_000, 10_000),
                    unapplied_cash_pair: total_pair("cash", 5_000, 5_000),
                    excess_pair: total_pair("excess", excess_exp, excess_obs),
                    case_ref: format!("{IMPORT_RECON_ROUTE}?stream=imp_1"),
                    assignee_role: "import_owner".to_owned(),
                    available_transition: ImportTransition::OpenReconciliation,
                }],
                next_cursor: None,
                watermark: "i-H".to_owned(),
                snapshot_version: "H".to_owned(),
                expected_total: Some(1),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );
        let shift_key = ShiftPointKey {
            seller_id: "sel_1".to_owned(),
            business_date: "2026-12-30".to_owned(),
            point_id: "pt_1".to_owned(),
        };
        let shifts = StubShifts(
            ShiftHandoverPage {
                expected_points: vec![ExpectedShiftPoint {
                    key: shift_key.clone(),
                    expected_part_keys: vec!["p1".to_owned()],
                    source_key: "sk-1".to_owned(),
                    case_ref: format!("{SHIFT_HANDOVER_ROUTE}?pt=pt_1"),
                    assignee_role: "shift_owner".to_owned(),
                    available_transition: None,
                }],
                items: vec![DeliveredShiftRecord {
                    key: shift_key,
                    delivered_part_keys: Vec::new(),
                    source_key: "sk-1".to_owned(),
                    case_ref: format!("{SHIFT_HANDOVER_ROUTE}?pt=pt_1"),
                    assignee_role: "shift_owner".to_owned(),
                    available_transition: ShiftTransition::DeliverMissingPart,
                }],
                next_cursor: None,
                watermark: "s-H".to_owned(),
                snapshot_version: "H".to_owned(),
                expected_total: Some(1),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );

        let clean_ledger =
            PrecheckAuditEngine::evaluate(PERIOD, end_date(), 2, &PrecheckFacts::default());
        let s1 = evaluate_preflight_readiness(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: PERIOD,
            policy_version: "p7",
            snapshot_version: "H",
            as_of_date: AS_OF,
            ledger_precheck: clean_ledger.clone(),
            include_copilot_translation: true,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts {
                required_external_providers: &required,
                max_pages: DEFAULT_MAX_DRAFT_PAGES
                    .min(DEFAULT_MAX_IMPORT_PAGES)
                    .min(DEFAULT_MAX_SHIFT_PAGES),
                evaluated_at_ms: EVAL_AT_MS,
                max_receipt_age_secs: MAX_AGE_SECS,
                drafts: Some(&drafts),
                imports: Some(&imports_bad),
                shifts: Some(&shifts),
                ..Default::default()
            },
            acknowledgements: Vec::new(),
            extra_exceptions: Vec::new(),
            permissions: full_operator_perms(),
        })
        .expect("slice H initial");

        // Three distinct blocking causes with three assignees.
        assert!(!s1.readiness.can_execute_close);
        assert_eq!(s1.readiness.exceptions.len(), 3);
        let roles: Vec<&str> = s1
            .readiness
            .exceptions
            .iter()
            .map(|e| e.assignee_role.as_str())
            .collect();
        assert!(roles.contains(&"accountant"));
        assert!(roles.contains(&"import_owner"));
        assert!(roles.contains(&"shift_owner"));

        // Fix import on H: only the import cause disappears; draft and shift stay blocking.
        let imports_fixed = StubImports(
            ImportReconciliationPage {
                items: vec![ImportStreamRecord {
                    stream_id: "imp_1".to_owned(),
                    currency: CurrencyCode::RUB,
                    boundary_cursor: 100,
                    source_tail_cursor: 100,
                    ack_cursor: 100,
                    open_quarantine_count: 0,
                    receivables_pair: total_pair("ar", 10_000, 10_000),
                    unapplied_cash_pair: total_pair("cash", 5_000, 5_000),
                    excess_pair: total_pair("excess", excess_exp, excess_exp),
                    case_ref: format!("{IMPORT_RECON_ROUTE}?stream=imp_1"),
                    assignee_role: "import_owner".to_owned(),
                    available_transition: ImportTransition::None,
                }],
                next_cursor: None,
                watermark: "i-H".to_owned(),
                snapshot_version: "H".to_owned(),
                expected_total: Some(1),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );
        let s2 = evaluate_preflight_readiness(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: PERIOD,
            policy_version: "p7",
            snapshot_version: "H",
            as_of_date: AS_OF,
            ledger_precheck: clean_ledger.clone(),
            include_copilot_translation: true,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts {
                required_external_providers: &required,
                max_pages: 64,
                evaluated_at_ms: EVAL_AT_MS,
                max_receipt_age_secs: MAX_AGE_SECS,
                drafts: Some(&drafts),
                imports: Some(&imports_fixed),
                shifts: Some(&shifts),
                ..Default::default()
            },
            acknowledgements: Vec::new(),
            extra_exceptions: Vec::new(),
            permissions: full_operator_perms(),
        })
        .expect("slice H after import fix");
        assert!(!s2.readiness.can_execute_close);
        assert_eq!(s2.readiness.exceptions.len(), 2);
        assert!(
            s2.readiness
                .exceptions
                .iter()
                .all(|e| e.provider != ReadinessProviderKind::SubledgerImport)
        );
        assert_ne!(s1.readiness.snapshot_digest, s2.readiness.snapshot_digest);

        // New fact H+1 (source_tail_cursor > boundary_cursor) requires a new slice.
        let imports_h1 = StubImports(
            ImportReconciliationPage {
                items: vec![ImportStreamRecord {
                    stream_id: "imp_1".to_owned(),
                    currency: CurrencyCode::RUB,
                    boundary_cursor: 100,
                    source_tail_cursor: 101,
                    ack_cursor: 100,
                    open_quarantine_count: 0,
                    receivables_pair: total_pair("ar", 10_000, 10_000),
                    unapplied_cash_pair: total_pair("cash", 5_000, 5_000),
                    excess_pair: total_pair("excess", excess_exp, excess_exp),
                    case_ref: format!("{IMPORT_RECON_ROUTE}?stream=imp_1"),
                    assignee_role: "import_owner".to_owned(),
                    available_transition: ImportTransition::CatchUpToTail,
                }],
                next_cursor: None,
                watermark: "i-H+1".to_owned(),
                snapshot_version: "H+1".to_owned(),
                expected_total: Some(1),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );
        let s3 = evaluate_preflight_readiness(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: PERIOD,
            policy_version: "p7",
            snapshot_version: "H+1",
            as_of_date: AS_OF,
            ledger_precheck: clean_ledger.clone(),
            include_copilot_translation: true,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts {
                required_external_providers: &required,
                max_pages: 64,
                evaluated_at_ms: EVAL_AT_MS,
                max_receipt_age_secs: MAX_AGE_SECS,
                drafts: Some(&drafts),
                imports: Some(&imports_h1),
                shifts: None, // Disconnected shift source must report Unavailable, never zero.
                ..Default::default()
            },
            acknowledgements: Vec::new(),
            extra_exceptions: Vec::new(),
            permissions: full_operator_perms(),
        })
        .expect("slice H+1 with unavailable shifts");
        assert!(!s3.readiness.can_execute_close);
        assert_ne!(s2.readiness.snapshot_digest, s3.readiness.snapshot_digest);
        let shift_snap = s3
            .readiness
            .providers
            .iter()
            .find(|p| p.provider == ReadinessProviderKind::ShiftHandover)
            .expect("shift snapshot present");
        assert!(matches!(
            shift_snap.state,
            ProviderState::Unavailable { .. }
        ));
        assert!(!shift_snap.state.is_confirmed_zero());
    }
}

#[test]
fn z159_incomplete_batch_version_conflict_and_unknown_outcome_recovery() {
    let cases = [
        (46_u64, 47_u64, 125_001_i64, 125_000_i64, "dk-z153-01"),
        (52_u64, 53_u64, 225_001_i64, 225_000_i64, "dk-z153-02"),
    ];
    for (confirmed, expected, existing_minor, candidate_minor, delivery_key) in cases {
        let mut rows = Vec::new();
        for i in 0..confirmed {
            rows.push(PostingBatchRow {
                batch_id: "bat_1".to_owned(),
                doc_id: format!("doc_{i}"),
                source_key: None,
                outcome: BatchItemOutcome::Posted {
                    posting_group_id: format!("grp_{i}"),
                    sealed_entry_count: 1,
                },
                case_ref: format!("{POSTING_BATCH_ROUTE}?batch=bat_1&doc=doc_{i}"),
                assignee_role: "batch_operator".to_owned(),
                available_transition: BatchTransition::RetryAfterFix,
            });
        }
        rows.push(PostingBatchRow {
            batch_id: "bat_1".to_owned(),
            doc_id: "doc_blocked".to_owned(),
            source_key: None,
            outcome: BatchItemOutcome::PeriodClosed {
                period: PERIOD.to_owned(),
                code: "ERR_PERIOD_CLOSED".to_owned(),
            },
            case_ref: format!("{POSTING_BATCH_ROUTE}?batch=bat_1&doc=doc_blocked"),
            assignee_role: "batch_operator".to_owned(),
            available_transition: BatchTransition::ResolvePeriodLock,
        });
        let batches = StubBatches(
            PostingBatchPage {
                batch_id: "bat_1".to_owned(),
                expected_group_count: expected,
                items: rows,
                next_cursor: None,
                watermark: "b-1".to_owned(),
                snapshot_version: "v1".to_owned(),
                expected_total: Some(expected),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );
        let originals = StubOriginals(
            OriginalPairPage {
                items: vec![OriginalPairRecord {
                    pair_key: "pair_z150".to_owned(),
                    existing: OriginalSideVersion {
                        doc_id: "doc_scan".to_owned(),
                        revision: 1,
                        source_channel: "SCAN".to_owned(),
                        currency: CurrencyCode::RUB,
                        total_minor: existing_minor,
                        signed_date: "2026-12-28".to_owned(),
                    },
                    candidate: OriginalSideVersion {
                        doc_id: "doc_edo".to_owned(),
                        revision: 1,
                        source_channel: "EDO".to_owned(),
                        currency: CurrencyCode::RUB,
                        total_minor: candidate_minor,
                        signed_date: "2026-12-28".to_owned(),
                    },
                    state: PairResolutionState::UnresolvedConflict,
                    compare_ref: format!("{ORIGINAL_MATCH_ROUTE}?pair=pair_z150"),
                    assignee_role: "archive_reviewer".to_owned(),
                    available_transition: OriginalTransition::CompareBothVersions,
                }],
                next_cursor: None,
                watermark: "o-1".to_owned(),
                snapshot_version: "v1".to_owned(),
                expected_total: Some(1),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );
        let exchange_unknown = StubExchange(
            ExchangeReceiptPage {
                items: vec![ExchangeReceiptRecord {
                    delivery_key: delivery_key.to_owned(),
                    envelope_id: format!("env_{delivery_key}"),
                    document_id: Some(format!("doc_{delivery_key}")),
                    operator_code: "OP_A".to_owned(),
                    delivery_stage: ExchangeDeliveryStage::UnknownOutcome {
                        job_id: "job_01".to_owned(),
                        last_exchange_at_ms: Some(EVAL_AT_MS - 60_000),
                    },
                    last_exchange_at_ms: Some(EVAL_AT_MS - 60_000),
                    resend_allowed: false,
                    send_count: 1,
                    case_ref: format!("{EXTERNAL_EXCHANGE_ROUTE}?key={delivery_key}"),
                    assignee_role: "exchange_operator".to_owned(),
                    available_transition: ExchangeTransition::ReconcileByOriginalKey,
                }],
                next_cursor: None,
                watermark: "e-1".to_owned(),
                snapshot_version: "v1".to_owned(),
                expected_total: Some(1),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );
        let required = [
            ReadinessProviderKind::PostingBatch,
            ReadinessProviderKind::OriginalMatching,
            ReadinessProviderKind::ExternalExchange,
        ];
        let clean = PrecheckAuditEngine::evaluate(PERIOD, end_date(), 2, &PrecheckFacts::default());
        let out1 = evaluate_preflight_readiness(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: PERIOD,
            policy_version: "p7",
            snapshot_version: "v1",
            as_of_date: AS_OF,
            ledger_precheck: clean.clone(),
            include_copilot_translation: true,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts {
                required_external_providers: &required,
                max_pages: DEFAULT_MAX_BATCH_PAGES
                    .min(DEFAULT_MAX_ORIGINAL_PAGES)
                    .min(DEFAULT_MAX_EXCHANGE_PAGES),
                evaluated_at_ms: EVAL_AT_MS,
                max_receipt_age_secs: MAX_AGE_SECS,
                batches: Some(&batches),
                originals: Some(&originals),
                exchange: Some(&exchange_unknown),
                ..Default::default()
            },
            acknowledgements: Vec::new(),
            extra_exceptions: Vec::new(),
            permissions: full_operator_perms(),
        })
        .expect("z159 unknown");

        assert!(!out1.readiness.can_execute_close);
        assert_eq!(out1.confirmed_batch_groups, Some((confirmed, expected)));
        assert!(
            out1.readiness
                .allowed_actions
                .contains(&ReadinessAction::ReconcileByOriginalKey)
        );
        let orig_snap = out1
            .readiness
            .providers
            .iter()
            .find(|p| p.provider == ReadinessProviderKind::OriginalMatching)
            .expect("original snap");
        assert!(matches!(
            orig_snap.state,
            ProviderState::VersionConflict { .. }
        ));

        // Operator refusal replaces unknown outcome: still 1 send, still blocked until re-verified.
        let exchange_refused = StubExchange(
            ExchangeReceiptPage {
                items: vec![ExchangeReceiptRecord {
                    delivery_key: delivery_key.to_owned(),
                    envelope_id: format!("env_{delivery_key}"),
                    document_id: Some(format!("doc_{delivery_key}")),
                    operator_code: "OP_A".to_owned(),
                    delivery_stage: ExchangeDeliveryStage::Refused {
                        receipt_id: "rcpt_ref_1".to_owned(),
                        reason_code: "ERR_SCHEMA".to_owned(),
                        recorded_at_ms: EVAL_AT_MS - 10_000,
                    },
                    last_exchange_at_ms: Some(EVAL_AT_MS - 10_000),
                    resend_allowed: false,
                    send_count: 1,
                    case_ref: format!("{EXTERNAL_EXCHANGE_ROUTE}?key={delivery_key}"),
                    assignee_role: "exchange_operator".to_owned(),
                    available_transition: ExchangeTransition::InspectOperatorRefusal,
                }],
                next_cursor: None,
                watermark: "e-2".to_owned(),
                snapshot_version: "v2".to_owned(),
                expected_total: Some(1),
                as_of_date: AS_OF.to_owned(),
            },
            AtomicU64::new(0),
        );
        let out2 = evaluate_preflight_readiness(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: PERIOD,
            policy_version: "p7",
            snapshot_version: "v2",
            as_of_date: AS_OF,
            ledger_precheck: clean,
            include_copilot_translation: true,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts {
                required_external_providers: &required,
                max_pages: 64,
                evaluated_at_ms: EVAL_AT_MS,
                max_receipt_age_secs: MAX_AGE_SECS,
                batches: Some(&batches),
                originals: Some(&originals),
                exchange: Some(&exchange_refused),
                ..Default::default()
            },
            acknowledgements: Vec::new(),
            extra_exceptions: Vec::new(),
            permissions: full_operator_perms(),
        })
        .expect("z159 refused");
        assert!(!out2.readiness.can_execute_close);
        assert!(!out2.dag_executed);
        assert!(!out2.exceptions_auto_approved);
        assert_ne!(
            out1.readiness.snapshot_digest,
            out2.readiness.snapshot_digest
        );
    }
}

#[test]
fn z160_persona_separation_policy_drift_warning_ack_repeated_reads_and_j05a_guard() {
    let start = Instant::now();
    // Unauthorized caller fails closed with 403 before any read evaluation.
    let clean = PrecheckAuditEngine::evaluate(PERIOD, end_date(), 2, &PrecheckFacts::default());
    let err = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: Vec::new(),
        permissions: ReadinessPermissions::from_abilities(&[]),
    })
    .expect_err("unauthorized denied");
    assert_eq!(err.status, 403);

    let mc36_warn = || ReadinessException {
        exception_id: "warn-mc36".to_owned(),
        provider: ReadinessProviderKind::LedgerPrecheck,
        severity: PrecheckSeverity::Warning,
        code: "MC-36".to_owned(),
        object_ref: PERIOD.to_owned(),
        assignee_role: "chief_accountant".to_owned(),
        case_ref: Some("ledger.precheck.mc36".to_owned()),
        finding_ref: None,
        status: ExceptionStatus::Open,
        resolution_note: Some("minor presentation note".to_owned()),
    };

    // Chief Accountant can view and acknowledge warnings, NOT run close.
    let chief_view = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warn()],
        permissions: chief_accountant_perms(),
    })
    .expect("chief view");
    assert!(
        chief_view
            .readiness
            .allowed_actions
            .contains(&ReadinessAction::AcknowledgeWarning)
    );
    assert!(
        !chief_view
            .readiness
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );

    // CFO can view and (once ready) run close, NOT acknowledge warnings.
    let cfo_view = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warn()],
        permissions: cfo_perms(),
    })
    .expect("cfo view");
    assert!(
        !cfo_view
            .readiness
            .allowed_actions
            .contains(&ReadinessAction::AcknowledgeWarning)
    );
    assert!(
        !cfo_view
            .readiness
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );

    // Three repeated reads return identical digest with zero DAG execution or auto-approval.
    let mut prev_digest = None;
    for _ in 0..3 {
        let r = evaluate_preflight_readiness(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: PERIOD,
            policy_version: "p7",
            snapshot_version: "S1",
            as_of_date: AS_OF,
            ledger_precheck: clean.clone(),
            include_copilot_translation: true,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts::default(),
            acknowledgements: Vec::new(),
            extra_exceptions: vec![mc36_warn()],
            permissions: full_operator_perms(),
        })
        .expect("repeated read");
        assert!(!r.dag_executed);
        assert!(!r.exceptions_auto_approved);
        assert!(r.readiness.acknowledgements.is_empty());
        assert_eq!(r.readiness.exceptions[0].status, ExceptionStatus::Open);
        if let Some(d) = &prev_digest {
            assert_eq!(&r.readiness.snapshot_digest, d);
        }
        prev_digest = Some(r.readiness.snapshot_digest);
    }

    // Acknowledge MC-36 on p7 / S1.
    let mut acked_report = chief_view.readiness.clone();
    let ack = WarningAcknowledgement {
        exception_id: "warn-mc36".to_owned(),
        author_id: "usr_chief".to_owned(),
        policy_version: "p7".to_owned(),
        snapshot_digest: acked_report.snapshot_digest.clone(),
        reason: "reviewed rounding footnote".to_owned(),
        recorded_at_ms: EVAL_AT_MS,
    };
    apply_warning_acknowledgement(&mut acked_report, ack.clone(), chief_accountant_perms())
        .expect("ack accepted");
    assert!(acked_report.can_execute_close);
    assert_eq!(acked_report.acknowledgements.len(), 1);

    // Changing policy p7 -> p8 invalidates prior acknowledgement.
    let drifted = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p8",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: vec![ack.clone()],
        extra_exceptions: vec![mc36_warn()],
        permissions: full_operator_perms(),
    })
    .expect("p8 drift");
    assert!(!drifted.readiness.can_execute_close);
    assert!(drifted.readiness.acknowledgements.is_empty());
    assert_eq!(
        drifted.readiness.exceptions[0].status,
        ExceptionStatus::SupersededByNewSlice
    );

    // Adding a blocking finding alongside an acked MC-36 still forbids close launch and J05a confirmation.
    let blocked_facts = PrecheckFacts {
        trial_balance_imbalance_minor: 100,
        ..PrecheckFacts::default()
    };
    let blocked_pre = PrecheckAuditEngine::evaluate(PERIOD, end_date(), 2, &blocked_facts);
    let blocked = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: blocked_pre,
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: vec![ack],
        extra_exceptions: vec![mc36_warn()],
        permissions: full_operator_perms(),
    })
    .expect("blocked with ack");
    assert!(!blocked.readiness.can_execute_close);
    assert!(
        !blocked
            .readiness
            .allowed_actions
            .contains(&ReadinessAction::RunMonthClose)
    );

    let cmd = CloseConfirmationV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        intent_key: "C1-blocked".to_owned(),
        org_id: ORG_A.to_owned(),
        actor_id: "usr_cfo".to_owned(),
        book_code: BookScope::Rsbu,
        posting_period: PERIOD.to_owned(),
        functional_currency: CurrencyCode::RUB,
        is_year_reformation: false,
        expected_policy_version: "p7".to_owned(),
        expected_predecessor_run_id: None,
        budget: BudgetSliceRef {
            budget_version: "v1".to_owned(),
            plan_amount: WireMoney {
                currency: CurrencyCode::RUB,
                minor: 10_000_000,
            },
            actual_amount: WireMoney {
                currency: CurrencyCode::RUB,
                minor: 6_000_000,
            },
        },
        readiness_snapshot_digest: blocked.readiness.snapshot_digest.clone(),
        financial_fingerprint: "f".repeat(64),
        warning_acknowledgements: Vec::new(),
        audit_reason: Some("attempt blocked close".to_owned()),
    };
    let reject = validate_close_confirmation(
        &cmd,
        &blocked.readiness,
        ORG_A,
        "usr_cfo",
        "p7",
        full_operator_perms(),
        None,
        None,
        None,
    )
    .expect_err("J05a must reject blocked readiness");
    assert_eq!(reject.status, 409);

    // Historical receipt remains readable without confirming a new launch.
    let prior_receipt = CloseReceiptV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        origin_confirmed: true,
        receipt_id: "rcpt_m1".to_owned(),
        intent_key: "C1-prev".to_owned(),
        org_id: ORG_A.to_owned(),
        body_digest: "d".repeat(64),
        composite_input_digest: "c".repeat(64),
        financial_fingerprint: "f".repeat(64),
        close_run_id: PrefixedUlid::parse("mcr_01J00000000000000000000001").expect("mcr"),
        superseded_run_id: None,
        status: CloseRunStatus::Succeeded,
        outcome: CloseRunOutcomeKind::ExecutedFresh,
        policy_version: "p7".to_owned(),
        budget: None,
        budget_variance: None,
        readiness_snapshot_digest: None,
        reversed_entry_count: 0,
        emitted_entry_ids: Vec::new(),
        replayed_without_new_run: false,
        refresh_required: false,
        warnings: Vec::new(),
    };
    let replayed = read_stored_receipt(&prior_receipt, ORG_A, cfo_perms()).expect("read receipt");
    assert!(replayed.replayed_without_new_run);
    assert!(start.elapsed().as_secs_f64() < 5.0);
}

fn mc36_warning() -> ReadinessException {
    ReadinessException {
        exception_id: "warn-mc36".to_owned(),
        provider: ReadinessProviderKind::LedgerPrecheck,
        severity: PrecheckSeverity::Warning,
        code: "MC-36".to_owned(),
        object_ref: PERIOD.to_owned(),
        assignee_role: "chief_accountant".to_owned(),
        case_ref: Some("ledger.precheck.mc36".to_owned()),
        finding_ref: None,
        status: ExceptionStatus::Open,
        resolution_note: Some("minor presentation note".to_owned()),
    }
}

fn make_close_cmd(digest: String, intent_key: &str) -> CloseConfirmationV2 {
    CloseConfirmationV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        intent_key: intent_key.to_owned(),
        org_id: ORG_A.to_owned(),
        actor_id: "usr_cfo".to_owned(),
        book_code: BookScope::Rsbu,
        posting_period: PERIOD.to_owned(),
        functional_currency: CurrencyCode::RUB,
        is_year_reformation: false,
        expected_policy_version: "p7".to_owned(),
        expected_predecessor_run_id: None,
        budget: BudgetSliceRef {
            budget_version: "v1".to_owned(),
            plan_amount: WireMoney {
                currency: CurrencyCode::RUB,
                minor: 10_000_000,
            },
            actual_amount: WireMoney {
                currency: CurrencyCode::RUB,
                minor: 6_000_000,
            },
        },
        readiness_snapshot_digest: digest,
        financial_fingerprint: "f".repeat(64),
        warning_acknowledgements: Vec::new(),
        audit_reason: Some("attempt blocked close".to_owned()),
    }
}

#[test]
fn blocking_source_errors_and_legacy_findings_prevent_ack_bypass_and_bind_digest() {
    let clean = PrecheckAuditEngine::evaluate(PERIOD, end_date(), 2, &PrecheckFacts::default());

    // 1. Mismatched ledger_precheck.posting_period must fail closed with 409.
    let wrong_period = PrecheckAuditEngine::evaluate(
        "2026-11",
        BusinessDate::new(2026, 11, 30).expect("valid date"),
        2,
        &PrecheckFacts::default(),
    );
    let period_err = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: wrong_period,
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: Vec::new(),
        permissions: full_operator_perms(),
    })
    .expect_err("mismatched precheck period must be rejected");
    assert_eq!(period_err.status, 409);

    let baseline = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warning()],
        permissions: full_operator_perms(),
    })
    .expect("baseline clean + MC-36");

    let assert_ack_cannot_bypass =
        |mut out: aifina_ledger::domain::month_close::readiness::AggregatedMonthCloseReadiness,
         expected_code: &str,
         label: &str| {
            assert!(
                !out.readiness.all_required_complete,
                "{label}: all_required_complete must be false"
            );
            assert!(
                !out.readiness.can_execute_close,
                "{label}: can_execute_close must be false"
            );
            assert!(
                !out.readiness
                    .allowed_actions
                    .contains(&ReadinessAction::RunMonthClose),
                "{label}: RunMonthClose must be withheld"
            );
            assert_ne!(
                out.readiness.snapshot_digest, baseline.readiness.snapshot_digest,
                "{label}: snapshot_digest must bind source error/legacy state"
            );

            let blocking_exc_id = out
                .readiness
                .exceptions
                .iter()
                .find(|e| e.code == expected_code && e.severity == PrecheckSeverity::Blocking)
                .unwrap_or_else(|| panic!("{label}: missing blocking exception {expected_code}"))
                .exception_id
                .clone();
            let snapshot_digest = out.readiness.snapshot_digest.clone();
            let waive_err = apply_warning_acknowledgement(
                &mut out.readiness,
                WarningAcknowledgement {
                    exception_id: blocking_exc_id,
                    author_id: "usr_chief".to_owned(),
                    policy_version: "p7".to_owned(),
                    snapshot_digest: snapshot_digest.clone(),
                    reason: "attempt waive blocking source error".to_owned(),
                    recorded_at_ms: EVAL_AT_MS,
                },
                full_operator_perms(),
            )
            .expect_err("cannot waive blocking source error");
            assert_eq!(waive_err.status, 409, "{label}: waive must return 409");

            // Acknowledging MC-36 must NOT flip can_execute_close to true.
            apply_warning_acknowledgement(
                &mut out.readiness,
                WarningAcknowledgement {
                    exception_id: "warn-mc36".to_owned(),
                    author_id: "usr_chief".to_owned(),
                    policy_version: "p7".to_owned(),
                    snapshot_digest,
                    reason: "reviewed warning note".to_owned(),
                    recorded_at_ms: EVAL_AT_MS,
                },
                full_operator_perms(),
            )
            .expect("ack MC-36 allowed");
            assert!(!out.readiness.all_required_complete, "{label}: post-ack");
            assert!(!out.readiness.can_execute_close, "{label}: post-ack");
            assert!(
                !out.readiness
                    .allowed_actions
                    .contains(&ReadinessAction::RunMonthClose),
                "{label}: post-ack action"
            );
            validate_readiness_v2(&out.readiness, ORG_A, "RSBU", PERIOD)
                .expect("readiness digest remains valid after warning ack");

            let reject = validate_close_confirmation(
                &make_close_cmd(out.readiness.snapshot_digest.clone(), label),
                &out.readiness,
                ORG_A,
                "usr_cfo",
                "p7",
                full_operator_perms(),
                None,
                None,
                None,
            )
            .expect_err("J05a must reject close confirmation with 409");
            assert_eq!(reject.status, 409, "{label}: J05a confirm must return 409");
            out.readiness.snapshot_digest
        };

    // 2A. copilot_source_error with blocks_close=true and refresh_required=false.
    let err_a = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: Some(ReadinessSourceError {
            source: "analytics_copilot".to_owned(),
            reason_code: "copilot_tax_inputs_missing".to_owned(),
            refresh_required: false,
            blocks_close: true,
            assignee_role: "chief_accountant".to_owned(),
        }),
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warning()],
        permissions: full_operator_perms(),
    })
    .expect("copilot error A");
    let digest_a = assert_ack_cannot_bypass(err_a, "copilot_tax_inputs_missing", "copilot-a");

    let err_b = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: Some(ReadinessSourceError {
            source: "analytics_copilot".to_owned(),
            reason_code: "copilot_timeout".to_owned(),
            refresh_required: false,
            blocks_close: true,
            assignee_role: "chief_accountant".to_owned(),
        }),
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warning()],
        permissions: full_operator_perms(),
    })
    .expect("copilot error B");
    let digest_b = assert_ack_cannot_bypass(err_b, "copilot_timeout", "copilot-b");
    assert_ne!(
        digest_a, digest_b,
        "changing source error must change snapshot_digest"
    );

    // 2B. FOREIGN_ORG_RESPONSE_DROPPED (without leaking foreign org or object ID).
    let foreign = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: vec![FindingReferenceV2 {
            schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
            origin: FindingOriginKey {
                org_id: ORG_B.to_owned(),
                book_code: "RSBU".to_owned(),
                posting_period: PERIOD.to_owned(),
                check_version: "cop-v1".to_owned(),
                catalog: COPILOT_ANALYTICS_CATALOG.to_owned(),
                revision: COPILOT_ANALYTICS_REVISION.to_owned(),
                source_code: "MC-07".to_owned(),
                object_kind: "party".to_owned(),
                object_id: "pty_FOREIGN_SECRET".to_owned(),
            },
            translation: None,
            severity: PrecheckSeverity::Blocking,
            source: FindingSourceKind::CopilotPredicate,
            action_route: "ledger.ar.advances".to_owned(),
        }],
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warning()],
        permissions: full_operator_perms(),
    })
    .expect("foreign org dropped");
    let foreign_json = serde_json::to_string(&foreign).expect("serialize foreign");
    assert!(!foreign_json.contains("pty_FOREIGN_SECRET"));
    assert!(!foreign_json.contains(ORG_B));
    assert_ack_cannot_bypass(foreign, FOREIGN_ORG_RESPONSE_DROPPED, "foreign-org");

    // 2C. unknown_finding_catalog.
    let unknown_rev = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: vec![FindingReferenceV2 {
            schema_version: FINDING_REF_SCHEMA_V2.to_owned(),
            origin: FindingOriginKey {
                org_id: ORG_A.to_owned(),
                book_code: "RSBU".to_owned(),
                posting_period: PERIOD.to_owned(),
                check_version: "cop-v99".to_owned(),
                catalog: LEDGER_PRECHECK_CATALOG.to_owned(),
                revision: "mc-unknown-r99".to_owned(),
                source_code: "MC-01".to_owned(),
                object_kind: "account".to_owned(),
                object_id: "C".to_owned(),
            },
            translation: None,
            severity: PrecheckSeverity::Blocking,
            source: FindingSourceKind::LedgerPrecheck,
            action_route: "ledger.account.entries".to_owned(),
        }],
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warning()],
        permissions: full_operator_perms(),
    })
    .expect("unknown catalog");
    assert_ack_cannot_bypass(
        unknown_rev,
        "aifina.ledger.unknown_finding_catalog",
        "unknown-rev",
    );

    // 2D. BOUNDARY_DATE_MISMATCH on required provider.
    let drifted_drafts = StubDrafts(
        DraftQueuePage {
            items: Vec::new(),
            next_cursor: None,
            watermark: "d-old".to_owned(),
            snapshot_version: "S1".to_owned(),
            expected_total: Some(0),
            as_of_date: "2026-12-30".to_owned(),
        },
        AtomicU64::new(0),
    );
    let required_drafts = [ReadinessProviderKind::DocumentDrafts];
    let boundary_drift = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: Vec::new(),
        sources: MandatorySourcePorts {
            required_external_providers: &required_drafts,
            max_pages: 4,
            evaluated_at_ms: EVAL_AT_MS,
            max_receipt_age_secs: MAX_AGE_SECS,
            drafts: Some(&drifted_drafts),
            ..Default::default()
        },
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warning()],
        permissions: full_operator_perms(),
    })
    .expect("boundary drift");
    assert_ack_cannot_bypass(boundary_drift, BOUNDARY_DATE_MISMATCH, "boundary-drift");

    // 2E. legacy_unversioned_findings (and varying them changes snapshot_digest).
    let legacy_1 = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean.clone(),
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: vec![PrecheckFinding {
            rule_code: "MC-01".to_owned(),
            severity: PrecheckSeverity::Blocking,
            object_ref: "C".to_owned(),
            message: "legacy finding 1".to_owned(),
            finding_ref: None,
        }],
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warning()],
        permissions: full_operator_perms(),
    })
    .expect("legacy 1");
    assert!(!legacy_1.readiness.origin_confirmed);
    let legacy_digest_1 =
        assert_ack_cannot_bypass(legacy_1, LEGACY_FINDING_ORIGIN_UNKNOWN, "legacy-1");

    let legacy_2 = evaluate_preflight_readiness(ReadinessAggregationInput {
        org_id: ORG_A,
        book_code: BookScope::Rsbu,
        posting_period: PERIOD,
        policy_version: "p7",
        snapshot_version: "S1",
        as_of_date: AS_OF,
        ledger_precheck: clean,
        include_copilot_translation: true,
        copilot_findings: Vec::new(),
        copilot_source_error: None,
        legacy_unversioned_findings: vec![
            PrecheckFinding {
                rule_code: "MC-01".to_owned(),
                severity: PrecheckSeverity::Blocking,
                object_ref: "C".to_owned(),
                message: "legacy finding 1".to_owned(),
                finding_ref: None,
            },
            PrecheckFinding {
                rule_code: "MC-02".to_owned(),
                severity: PrecheckSeverity::Blocking,
                object_ref: "D".to_owned(),
                message: "legacy finding 2".to_owned(),
                finding_ref: None,
            },
        ],
        sources: MandatorySourcePorts::default(),
        acknowledgements: Vec::new(),
        extra_exceptions: vec![mc36_warning()],
        permissions: full_operator_perms(),
    })
    .expect("legacy 2");
    let legacy_digest_2 =
        assert_ack_cannot_bypass(legacy_2, LEGACY_FINDING_ORIGIN_UNKNOWN, "legacy-2");
    assert_ne!(
        legacy_digest_1, legacy_digest_2,
        "changing readonly_legacy_findings must change snapshot_digest"
    );
}

#[test]
fn readiness_readonly_enforces_403_before_preflight_and_repeats_without_side_effects() {
    let mut repo = MemCloseRepo::new(close_policy::policy(), 900_000);
    let empty_precheck =
        PrecheckAuditEngine::evaluate(PERIOD, end_date(), 2, &PrecheckFacts::default());

    // Passing an invalid period with can_view=false must return 403 BEFORE preflight runs (which would return 422).
    let denied = block_ready(
        MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: "INVALID",
            policy_version: "p7",
            snapshot_version: "S1",
            as_of_date: AS_OF,
            ledger_precheck: empty_precheck.clone(),
            include_copilot_translation: true,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts::default(),
            acknowledgements: Vec::new(),
            extra_exceptions: Vec::new(),
            permissions: ReadinessPermissions::from_abilities(&[]),
        }),
    )
    .expect_err("must deny 403 before preflight");
    assert_eq!(denied.status, 403);
    assert_eq!(denied.detail, "ERR_READINESS_VIEW_DENIED");
    assert_eq!(repo.dag_admit_count, 0);
    assert!(repo.runs.is_empty());
    assert!(repo.groups.is_empty());

    // With can_view=true, preflight IS reached and rejects the invalid period with 422.
    let bad_period = block_ready(
        MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(ReadinessAggregationInput {
            org_id: ORG_A,
            book_code: BookScope::Rsbu,
            posting_period: "INVALID",
            policy_version: "p7",
            snapshot_version: "S1",
            as_of_date: AS_OF,
            ledger_precheck: empty_precheck.clone(),
            include_copilot_translation: true,
            copilot_findings: Vec::new(),
            copilot_source_error: None,
            legacy_unversioned_findings: Vec::new(),
            sources: MandatorySourcePorts::default(),
            acknowledgements: Vec::new(),
            extra_exceptions: Vec::new(),
            permissions: chief_accountant_perms(),
        }),
    )
    .expect_err("preflight must reject invalid period");
    assert_eq!(bad_period.status, 422);

    // Three repeated reads over valid period produce identical digest with 0 DAG launches and 0 writes.
    let fp_before = repo.compute_live_fingerprint(BookScope::Rsbu, PERIOD);
    assert_eq!(repo.total_sealed_entries(), 0);
    let mut prev_digest = None;
    for _ in 0..3 {
        let out = block_ready(
            MonthCloseDagOrchestrator::new(&mut repo).readiness_readonly(
                ReadinessAggregationInput {
                    org_id: ORG_A,
                    book_code: BookScope::Rsbu,
                    posting_period: PERIOD,
                    policy_version: "p7",
                    snapshot_version: "S1",
                    as_of_date: AS_OF,
                    ledger_precheck: empty_precheck.clone(),
                    include_copilot_translation: true,
                    copilot_findings: Vec::new(),
                    copilot_source_error: None,
                    legacy_unversioned_findings: Vec::new(),
                    sources: MandatorySourcePorts::default(),
                    acknowledgements: Vec::new(),
                    extra_exceptions: vec![mc36_warning()],
                    permissions: chief_accountant_perms(),
                },
            ),
        )
        .expect("readiness_readonly");
        assert!(!out.dag_executed);
        assert!(!out.exceptions_auto_approved);
        assert!(out.readiness.acknowledgements.is_empty());
        assert_eq!(out.readiness.exceptions[0].status, ExceptionStatus::Open);
        assert_eq!(repo.dag_admit_count, 0);
        assert!(repo.runs.is_empty());
        assert!(repo.groups.is_empty());
        assert_eq!(repo.total_sealed_entries(), 0);
        assert_eq!(
            repo.compute_live_fingerprint(BookScope::Rsbu, PERIOD),
            fp_before
        );
        if let Some(d) = &prev_digest {
            assert_eq!(&out.readiness.snapshot_digest, d);
        }
        prev_digest = Some(out.readiness.snapshot_digest);
    }
}
