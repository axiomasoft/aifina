//! Pure multi-source month-close readiness aggregator (`J05b`).
//!
//! Combines `J02` preflight findings (preserving byte-exact legacy `v1` JCS and linking
//! translated duplicates without dropping standalone checks) with all applicable `J04`
//! readiness adapters over a single `(org, book, period, policy_version, as_of_date)` slice.
//! Never executes the close DAG and never auto-approves exceptions or warnings.

use std::collections::BTreeSet;

use aifina_core::{ProblemDetails, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

use super::batches::{PostingBatchPort, evaluate_batch_readiness};
use super::drafts::{DraftQueuePort, evaluate_draft_readiness};
use super::eval::evaluate_readiness;
use super::exchange::{ExternalExchangePort, evaluate_exchange_readiness};
use super::imports::{ImportReconciliationPort, evaluate_import_readiness};
use super::originals::{OriginalMatchingPort, evaluate_original_readiness};
use super::shifts::{ShiftHandoverPort, evaluate_shift_readiness};
use super::{
    ExceptionStatus, MonthCloseReadinessV2, ProviderReadinessSnapshot, ProviderState, ReadBoundary,
    ReadinessAction, ReadinessException, ReadinessPermissions, ReadinessProviderKind,
    WarningAcknowledgement,
};
use crate::domain::coa::BookScope;
use crate::domain::month_close::finding_lookup::attach_origin_snapshot;
use crate::domain::month_close::finding_ref::{
    FindingReferenceV2, FindingSourceKind, KNOWN_CATALOG_REVISIONS, LEDGER_PRECHECK_CATALOG,
    ReadOnlyLegacyFinding, classify_v1_readonly, validate_finding_ref,
};
use crate::domain::month_close::month_close_err;
use crate::domain::month_close::precheck::{PrecheckFinding, PrecheckReport, PrecheckSeverity};

/// Reason code emitted when a foreign-organization finding response is dropped.
pub const FOREIGN_ORG_RESPONSE_DROPPED: &str = "foreign_org_response_dropped";
/// Reason code emitted when legacy unversioned findings require a fresh v2 check.
pub const LEGACY_FINDING_ORIGIN_UNKNOWN: &str = "legacy_v1_origin_unknown";
/// Reason code emitted when a required provider reports a different cutoff date.
pub const BOUNDARY_DATE_MISMATCH: &str = "boundary_date_mismatch";

/// Links a ledger origin finding with a matching translated duplicate from another catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DuplicateFindingLink {
    /// Authoritative ledger origin reference.
    pub ledger_origin: FindingReferenceV2,
    /// Duplicate translated reference linked without losing standalone checks.
    pub translated_duplicate: FindingReferenceV2,
}

/// Source-level error or degradation tracked separately from ledger blocking findings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadinessSourceError {
    /// Source engine or provider key (e.g. `analytics_copilot`, `shift_handover`).
    pub source: String,
    /// Machine-readable error or unavailability reason (no raw foreign data or PII).
    pub reason_code: String,
    /// True iff a fresh readiness check is required before proceeding.
    pub refresh_required: bool,
    /// True iff this source issue must block month-close execution.
    pub blocks_close: bool,
    /// Responsible role for resolving the source issue.
    pub assignee_role: String,
}

/// Optional `J04` source ports evaluated over a single slice.
#[derive(Default)]
pub struct MandatorySourcePorts<'a> {
    /// External providers marked mandatory by the active profile on `as_of_date`.
    pub required_external_providers: &'a [ReadinessProviderKind],
    /// Maximum pages fetched from each paged `J04` port.
    pub max_pages: usize,
    /// Evaluation timestamp (UTC epoch ms) for receipt age checks (`J04g`).
    pub evaluated_at_ms: i64,
    /// Maximum accepted age in seconds for external exchange receipts (`J04g`).
    pub max_receipt_age_secs: i64,
    /// `J04b` unposted primary-document drafts port.
    pub drafts: Option<&'a dyn DraftQueuePort>,
    /// `J04c` subledger import reconciliation port.
    pub imports: Option<&'a dyn ImportReconciliationPort>,
    /// `J04d` expected shift handover port.
    pub shifts: Option<&'a dyn ShiftHandoverPort>,
    /// `J04e` confirmed posting batch port.
    pub batches: Option<&'a dyn PostingBatchPort>,
    /// `J04f` original/duplicate pair resolution port.
    pub originals: Option<&'a dyn OriginalMatchingPort>,
    /// `J04g` external exchange receipt port.
    pub exchange: Option<&'a dyn ExternalExchangePort>,
}

/// Input bundle for pure read-only multi-source readiness aggregation.
pub struct ReadinessAggregationInput<'a> {
    /// Organization ID (`org_...`).
    pub org_id: &'a str,
    /// Book scope (`RSBU` / `MGMT`).
    pub book_code: BookScope,
    /// Posting period (`YYYY-MM`).
    pub posting_period: &'a str,
    /// Active policy/context version (e.g. `p7`, `p8`).
    pub policy_version: &'a str,
    /// Snapshot identifier pinning this slice (`H`, `H+1`, ...).
    pub snapshot_version: &'a str,
    /// Civil cutoff date (`YYYY-MM-DD`).
    pub as_of_date: &'a str,
    /// Raw pre-enrichment `PrecheckReport` from `PrecheckAuditEngine` / `preflight`.
    pub ledger_precheck: PrecheckReport,
    /// Whether to attach `L1 -> A1` display translations alongside immutable origin keys.
    pub include_copilot_translation: bool,
    /// Optional `J02b` copilot findings evaluated for duplicate linking and standalone retention.
    pub copilot_findings: Vec<FindingReferenceV2>,
    /// Optional source error reported by the analytics copilot (e.g. missing tax inputs).
    pub copilot_source_error: Option<ReadinessSourceError>,
    /// Optional legacy unversioned `v1` findings downgraded to read-only without guessing.
    pub legacy_unversioned_findings: Vec<PrecheckFinding>,
    /// Applicable `J04` source ports for this slice.
    pub sources: MandatorySourcePorts<'a>,
    /// Existing warning acknowledgements to validate against the freshly computed digest.
    pub acknowledgements: Vec<WarningAcknowledgement>,
    /// Additional scoped rule exceptions (for example `MC-36` warning).
    pub extra_exceptions: Vec<ReadinessException>,
    /// Caller view/acknowledge/run permissions evaluated separately.
    pub permissions: ReadinessPermissions,
}

/// Read-only multi-source readiness result preserving rollback snapshot and source errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AggregatedMonthCloseReadiness {
    /// Canonical `v2` readiness report (`MonthCloseReadinessV2`).
    pub readiness: MonthCloseReadinessV2,
    /// Byte-exact legacy `v1` `PrecheckReport` JCS captured before attaching `finding_ref`.
    pub legacy_report_jcs: String,
    /// SHA-256 hex digest of `legacy_report_jcs`.
    pub precheck_snapshot_sha256: String,
    /// Translated duplicates linked to their ledger origin without losing standalone checks.
    pub linked_duplicates: Vec<DuplicateFindingLink>,
    /// Valid standalone copilot findings preserved separately from ledger findings.
    pub standalone_copilot_findings: Vec<FindingReferenceV2>,
    /// Unversioned legacy `v1` findings downgraded to strict read-only mode.
    pub readonly_legacy_findings: Vec<ReadOnlyLegacyFinding>,
    /// Source-level errors/degradations tracked separately from ledger blocking findings.
    pub source_errors: Vec<ReadinessSourceError>,
    /// Deduplicated shift delivery conflicts surfaced from `J04d`.
    pub duplicate_shift_deliveries: Vec<String>,
    /// `(confirmed_groups, expected_groups)` surfaced from `J04e`, when evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_batch_groups: Option<(u64, u64)>,
    /// Structural invariant: read-only readiness evaluation never launches the close DAG.
    pub dag_executed: bool,
    /// Structural invariant: read-only readiness evaluation never auto-approves exceptions.
    pub exceptions_auto_approved: bool,
}

fn match_translated_duplicate(
    ledger_refs: &[&FindingReferenceV2],
    candidate: &FindingReferenceV2,
) -> Option<FindingReferenceV2> {
    if candidate.source != FindingSourceKind::LedgerPrecheck {
        return None;
    }
    ledger_refs
        .iter()
        .find(|lf| {
            let same_object = lf.origin.object_kind == candidate.origin.object_kind
                && lf.origin.object_id == candidate.origin.object_id;
            let same_origin = lf.origin.catalog == candidate.origin.catalog
                && lf.origin.revision == candidate.origin.revision
                && lf.origin.source_code == candidate.origin.source_code
                && same_object;
            let same_translation = lf.translation.as_ref().is_some_and(|tr| {
                candidate.origin.catalog == tr.target_catalog
                    && candidate.origin.revision == tr.target_revision
                    && candidate.origin.source_code == tr.display_code
                    && same_object
            });
            same_origin || same_translation
        })
        .map(|lf| (*lf).clone())
}

fn build_ledger_provider(
    policy_version: &str,
    snapshot_version: &str,
    as_of_date: &str,
    checks_evaluated: u32,
    exceptions: &[ReadinessException],
) -> ProviderReadinessSnapshot {
    let blocking_count = u32::try_from(
        exceptions
            .iter()
            .filter(|e| e.severity == PrecheckSeverity::Blocking)
            .count(),
    )
    .unwrap_or(u32::MAX);
    let warning_count = u32::try_from(
        exceptions
            .iter()
            .filter(|e| e.severity == PrecheckSeverity::Warning)
            .count(),
    )
    .unwrap_or(u32::MAX);
    let total = u64::try_from(exceptions.len()).unwrap_or(u64::MAX);
    ProviderReadinessSnapshot {
        provider: ReadinessProviderKind::LedgerPrecheck,
        required: true,
        policy_version: policy_version.to_owned(),
        boundary: ReadBoundary {
            watermark: snapshot_version.to_owned(),
            snapshot_version: snapshot_version.to_owned(),
            page_complete: true,
            expected_count: Some(u64::from(checks_evaluated)),
            observed_count: u64::from(checks_evaluated),
            as_of_date: as_of_date.to_owned(),
        },
        state: if total == 0 {
            ProviderState::ConfirmedZero
        } else {
            ProviderState::HasFindings {
                blocking_count,
                warning_count,
            }
        },
        count: total,
        case_ref: None,
        assignee_role: ReadinessProviderKind::LedgerPrecheck
            .default_assignee_role()
            .to_owned(),
        details_redacted: false,
    }
}

fn record_boundary_date_drift(
    snap: &ProviderReadinessSnapshot,
    expected_as_of_date: &str,
    source_errors: &mut Vec<ReadinessSourceError>,
) {
    if snap.required
        && !snap.boundary.as_of_date.is_empty()
        && snap.boundary.as_of_date != expected_as_of_date
    {
        source_errors.push(ReadinessSourceError {
            source: format!("{:?}", snap.provider),
            reason_code: BOUNDARY_DATE_MISMATCH.to_owned(),
            refresh_required: true,
            blocks_close: true,
            assignee_role: snap.assignee_role.clone(),
        });
    }
}

fn source_error_provider(source: &str) -> ReadinessProviderKind {
    match source {
        "DocumentDrafts" => ReadinessProviderKind::DocumentDrafts,
        "SubledgerImport" => ReadinessProviderKind::SubledgerImport,
        "ShiftHandover" => ReadinessProviderKind::ShiftHandover,
        "PostingBatch" => ReadinessProviderKind::PostingBatch,
        "OriginalMatching" => ReadinessProviderKind::OriginalMatching,
        "ExternalExchange" => ReadinessProviderKind::ExternalExchange,
        _ => ReadinessProviderKind::LedgerPrecheck,
    }
}

fn push_blocking_source_error_exceptions(
    source_errors: &[ReadinessSourceError],
    readonly_legacy_findings: &[ReadOnlyLegacyFinding],
    exceptions: &mut Vec<ReadinessException>,
) -> Result<(), ProblemDetails> {
    for (i, err) in source_errors.iter().enumerate() {
        if !err.blocks_close {
            continue;
        }
        let note = if err.reason_code == LEGACY_FINDING_ORIGIN_UNKNOWN {
            let legacy_digest = jcs_sha256_hex(&readonly_legacy_findings).map_err(|e| {
                month_close_err("aifina.ledger.readiness_digest_failed", e.to_string(), 500)
            })?;
            format!(
                "legacy v1 findings require fresh v2 check (count={}, sha256={legacy_digest})",
                readonly_legacy_findings.len()
            )
        } else {
            format!("source error `{}` blocks close", err.reason_code)
        };
        exceptions.push(ReadinessException {
            exception_id: format!("source-err-{i}-{}", err.reason_code),
            provider: source_error_provider(&err.source),
            severity: PrecheckSeverity::Blocking,
            code: err.reason_code.clone(),
            object_ref: err.source.clone(),
            assignee_role: err.assignee_role.clone(),
            case_ref: None,
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: Some(note),
        });
    }
    Ok(())
}

/// Evaluates read-only month-close readiness across `J02` and applicable `J04` providers.
///
/// Guarantees:
/// - Caller must hold view permission (`403` otherwise).
/// - Legacy pre-translation `PrecheckReport` JCS is preserved byte-for-byte.
/// - Foreign-org findings are dropped without leaking object IDs.
/// - Unknown revisions and legacy unversioned findings never guess translations or fixes.
/// - Translated duplicates are linked without discarding standalone copilot checks.
/// - Unavailable/incomplete/forbidden providers return a partial list and never equal zero.
/// - Never executes the close DAG and never auto-approves exceptions.
pub fn aggregate_month_close_readiness(
    input: ReadinessAggregationInput<'_>,
) -> Result<AggregatedMonthCloseReadiness, ProblemDetails> {
    if !input.permissions.can_view {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_READINESS_VIEW_DENIED",
            403,
        ));
    }
    if input.ledger_precheck.posting_period != input.posting_period {
        return Err(month_close_err(
            "aifina.ledger.readiness_context_mismatch",
            format!(
                "ledger precheck period `{}` does not match requested period `{}`",
                input.ledger_precheck.posting_period, input.posting_period
            ),
            409,
        ));
    }

    let snap = attach_origin_snapshot(
        input.ledger_precheck,
        input.org_id,
        input.book_code.as_str(),
        input.include_copilot_translation,
    )?;

    let mut exceptions: Vec<ReadinessException> = snap
        .extended_report
        .findings
        .iter()
        .enumerate()
        .map(|(i, f)| ReadinessException {
            exception_id: format!("ledger-{i}-{}", f.rule_code),
            provider: ReadinessProviderKind::LedgerPrecheck,
            severity: f.severity,
            code: f.rule_code.clone(),
            object_ref: f.object_ref.clone(),
            assignee_role: ReadinessProviderKind::LedgerPrecheck
                .default_assignee_role()
                .to_owned(),
            case_ref: f.finding_ref.as_ref().map(|r| r.action_route.clone()),
            finding_ref: f.finding_ref.clone(),
            status: ExceptionStatus::Open,
            resolution_note: Some(f.message.clone()),
        })
        .collect();

    let mut providers = vec![build_ledger_provider(
        input.policy_version,
        input.snapshot_version,
        input.as_of_date,
        snap.extended_report.checks_evaluated.into(),
        &exceptions,
    )];

    let ledger_refs: Vec<&FindingReferenceV2> = snap
        .extended_report
        .findings
        .iter()
        .filter_map(|f| f.finding_ref.as_ref())
        .collect();

    let mut linked_duplicates = Vec::new();
    let mut standalone_copilot_findings = Vec::new();
    let mut source_errors = Vec::new();

    for (i, cf) in input.copilot_findings.into_iter().enumerate() {
        match validate_finding_ref(
            &cf,
            input.org_id,
            input.book_code.as_str(),
            input.posting_period,
            KNOWN_CATALOG_REVISIONS,
        ) {
            Err(err) if err.status == 403 => {
                source_errors.push(ReadinessSourceError {
                    source: "analytics_copilot".to_owned(),
                    reason_code: FOREIGN_ORG_RESPONSE_DROPPED.to_owned(),
                    refresh_required: true,
                    blocks_close: true,
                    assignee_role: ReadinessProviderKind::LedgerPrecheck
                        .default_assignee_role()
                        .to_owned(),
                });
            }
            Err(err) => {
                source_errors.push(ReadinessSourceError {
                    source: "analytics_copilot".to_owned(),
                    reason_code: err.code,
                    refresh_required: true,
                    blocks_close: true,
                    assignee_role: ReadinessProviderKind::LedgerPrecheck
                        .default_assignee_role()
                        .to_owned(),
                });
            }
            Ok(_) => {
                if let Some(ledger_origin) = match_translated_duplicate(&ledger_refs, &cf) {
                    linked_duplicates.push(DuplicateFindingLink {
                        ledger_origin,
                        translated_duplicate: cf,
                    });
                } else {
                    if cf.origin.catalog != LEDGER_PRECHECK_CATALOG
                        || cf.source != FindingSourceKind::LedgerPrecheck
                    {
                        exceptions.push(ReadinessException {
                            exception_id: format!("copilot-{i}-{}", cf.origin.source_code),
                            provider: ReadinessProviderKind::LedgerPrecheck,
                            severity: cf.severity,
                            code: cf.origin.source_code.clone(),
                            object_ref: cf.origin.object_id.clone(),
                            assignee_role: ReadinessProviderKind::LedgerPrecheck
                                .default_assignee_role()
                                .to_owned(),
                            case_ref: Some(cf.action_route.clone()),
                            finding_ref: Some(cf.clone()),
                            status: ExceptionStatus::Open,
                            resolution_note: None,
                        });
                    }
                    standalone_copilot_findings.push(cf);
                }
            }
        }
    }

    if let Some(err) = input.copilot_source_error {
        source_errors.push(err);
    }

    let readonly_legacy_findings: Vec<ReadOnlyLegacyFinding> = input
        .legacy_unversioned_findings
        .into_iter()
        .map(classify_v1_readonly)
        .collect();
    if !readonly_legacy_findings.is_empty() {
        source_errors.push(ReadinessSourceError {
            source: "legacy_precheck_v1".to_owned(),
            reason_code: LEGACY_FINDING_ORIGIN_UNKNOWN.to_owned(),
            refresh_required: true,
            blocks_close: true,
            assignee_role: ReadinessProviderKind::LedgerPrecheck
                .default_assignee_role()
                .to_owned(),
        });
    }

    let required_set: BTreeSet<ReadinessProviderKind> = input
        .sources
        .required_external_providers
        .iter()
        .copied()
        .collect();
    let max_pages = input.sources.max_pages;
    let book = input.book_code.as_str();
    let mut duplicate_shift_deliveries = Vec::new();
    let mut confirmed_batch_groups = None;

    macro_rules! push_provider {
        ($kind:expr, $has_port:expr, $eval:expr) => {
            if required_set.contains(&$kind) || $has_port {
                let mut res = $eval;
                res.snapshot.required = required_set.contains(&$kind);
                record_boundary_date_drift(&res.snapshot, input.as_of_date, &mut source_errors);
                providers.push(res.snapshot);
                exceptions.extend(res.exceptions);
            }
        };
    }

    push_provider!(
        ReadinessProviderKind::DocumentDrafts,
        input.sources.drafts.is_some(),
        evaluate_draft_readiness(
            input.sources.drafts,
            input.org_id,
            book,
            input.posting_period,
            input.policy_version,
            input.as_of_date,
            max_pages,
        )
    );
    push_provider!(
        ReadinessProviderKind::SubledgerImport,
        input.sources.imports.is_some(),
        evaluate_import_readiness(
            input.sources.imports,
            input.org_id,
            book,
            input.posting_period,
            input.policy_version,
            input.as_of_date,
            max_pages,
        )
    );
    if required_set.contains(&ReadinessProviderKind::ShiftHandover)
        || input.sources.shifts.is_some()
    {
        let mut res = evaluate_shift_readiness(
            input.sources.shifts,
            input.org_id,
            book,
            input.posting_period,
            input.policy_version,
            input.as_of_date,
            max_pages,
        );
        res.snapshot.required = required_set.contains(&ReadinessProviderKind::ShiftHandover);
        record_boundary_date_drift(&res.snapshot, input.as_of_date, &mut source_errors);
        duplicate_shift_deliveries = res.duplicate_deliveries;
        providers.push(res.snapshot);
        exceptions.extend(res.exceptions);
    }
    if required_set.contains(&ReadinessProviderKind::PostingBatch)
        || input.sources.batches.is_some()
    {
        let mut res = evaluate_batch_readiness(
            input.sources.batches,
            input.org_id,
            book,
            input.posting_period,
            input.policy_version,
            input.as_of_date,
            max_pages,
        );
        res.snapshot.required = required_set.contains(&ReadinessProviderKind::PostingBatch);
        record_boundary_date_drift(&res.snapshot, input.as_of_date, &mut source_errors);
        confirmed_batch_groups = Some((res.confirmed_group_count, res.expected_group_count));
        providers.push(res.snapshot);
        exceptions.extend(res.exceptions);
    }
    push_provider!(
        ReadinessProviderKind::OriginalMatching,
        input.sources.originals.is_some(),
        evaluate_original_readiness(
            input.sources.originals,
            input.org_id,
            book,
            input.posting_period,
            input.policy_version,
            input.as_of_date,
            max_pages,
        )
    );
    push_provider!(
        ReadinessProviderKind::ExternalExchange,
        input.sources.exchange.is_some(),
        evaluate_exchange_readiness(
            input.sources.exchange,
            input.org_id,
            book,
            input.posting_period,
            input.policy_version,
            input.as_of_date,
            input.sources.evaluated_at_ms,
            input.sources.max_receipt_age_secs,
            max_pages,
        )
    );

    exceptions.extend(input.extra_exceptions);
    push_blocking_source_error_exceptions(
        &source_errors,
        &readonly_legacy_findings,
        &mut exceptions,
    )?;

    let mut readiness = evaluate_readiness(
        input.org_id,
        book,
        input.posting_period,
        input.policy_version,
        input.snapshot_version,
        providers,
        exceptions,
        input.acknowledgements,
        input.permissions,
    )?;

    let has_blocking_source_error = source_errors.iter().any(|e| e.blocks_close);
    let has_refresh_required = source_errors.iter().any(|e| e.refresh_required);
    let has_readonly_legacy = !readonly_legacy_findings.is_empty();
    if has_blocking_source_error || has_refresh_required || has_readonly_legacy {
        readiness.can_execute_close = false;
        readiness
            .allowed_actions
            .retain(|a| *a != ReadinessAction::RunMonthClose);
    }
    if has_blocking_source_error || has_readonly_legacy {
        readiness.all_required_complete = false;
    }
    if has_refresh_required || has_readonly_legacy {
        readiness.refresh_required = true;
    }
    if has_readonly_legacy {
        readiness.origin_confirmed = false;
    }

    Ok(AggregatedMonthCloseReadiness {
        readiness,
        legacy_report_jcs: snap.legacy_report_jcs,
        precheck_snapshot_sha256: snap.snapshot_sha256,
        linked_duplicates,
        standalone_copilot_findings,
        readonly_legacy_findings,
        source_errors,
        duplicate_shift_deliveries,
        confirmed_batch_groups,
        dag_executed: false,
        exceptions_auto_approved: false,
    })
}
