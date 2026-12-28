//! Paged subledger import reconciliation readiness contract (`J04c`).
//!
//! Keeps `aifina-ledger` completely decoupled from external bridge crates while checking all three
//! total pairs (`receivables`, `unapplied_cash`, `excess`) at the exact boundary cursor `H`.
//! A 1-minor-unit difference or tail advance to `H+1` keeps the case open without advancing ACK.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{CurrencyCode, ProblemDetails};
use serde::{Deserialize, Serialize};

use super::{
    ExceptionStatus, ProviderReadinessSnapshot, ProviderState, ReadBoundary, ReadinessException,
    ReadinessProviderKind,
};
use crate::domain::month_close::precheck::PrecheckSeverity;

/// Canonical read-only route for import reconciliation cases.
pub const IMPORT_RECON_ROUTE: &str = "bridges.import.reconciliation";
/// Default safety cap against non-terminating cursor loops.
pub const DEFAULT_MAX_IMPORT_PAGES: usize = 64;

/// Pair of expected vs observed integer minor-unit totals in one currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TotalPair {
    /// Logical pair identifier (e.g. `open_receivables`, `unapplied_cash`, `excess`).
    pub label: String,
    /// ISO 4217 currency code.
    pub currency: CurrencyCode,
    /// Expected minor units at boundary cursor `H`.
    pub expected_minor: i64,
    /// Observed ledger minor units at boundary cursor `H`.
    pub observed_minor: i64,
}

impl TotalPair {
    /// Exact signed difference `observed - expected` computed in `i128` (zero overflow, zero float).
    #[must_use]
    pub fn diff_minor(&self) -> i128 {
        i128::from(self.observed_minor) - i128::from(self.expected_minor)
    }

    /// True iff expected and observed totals match exactly to the last minor unit.
    #[must_use]
    pub fn is_balanced(&self) -> bool {
        self.diff_minor() == 0
    }
}

/// Safe next transition exposed for an import stream exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ImportTransition {
    /// Open reconciliation case for the mismatched total pair(s).
    OpenReconciliation,
    /// Catch up and run a fresh reconciliation for the advanced tail cursor (`H+1`).
    CatchUpToTail,
    /// Resolve open quarantine items before re-running reconciliation.
    ResolveQuarantine,
    /// Stream is balanced at the current tail cursor.
    None,
}

impl ImportTransition {
    /// Canonical wire label for this import transition.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenReconciliation => "OPEN_RECONCILIATION",
            Self::CatchUpToTail => "CATCH_UP_TO_TAIL",
            Self::ResolveQuarantine => "RESOLVE_QUARANTINE",
            Self::None => "NONE",
        }
    }
}

/// One scoped import stream reconciliation record covering all three total pairs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportStreamRecord {
    /// Logical stream identifier.
    pub stream_id: String,
    /// ISO 4217 currency checked by this record.
    pub currency: CurrencyCode,
    /// Inclusive boundary cursor `H` covered by this reconciliation.
    pub boundary_cursor: i64,
    /// Latest known source tail cursor (e.g. `H` or `H+1`).
    pub source_tail_cursor: i64,
    /// Last acknowledged cursor (never mutated by readiness checks).
    pub ack_cursor: i64,
    /// Count of open unresolved quarantine records for this stream.
    pub open_quarantine_count: u64,
    /// Pair 1: open receivables total reconciliation.
    pub receivables_pair: TotalPair,
    /// Pair 2: unapplied cash total reconciliation.
    pub unapplied_cash_pair: TotalPair,
    /// Pair 3: excess amount total reconciliation.
    pub excess_pair: TotalPair,
    /// Link to the reconciliation case.
    pub case_ref: String,
    /// Role responsible for resolving exceptions on this stream.
    pub assignee_role: String,
    /// Safe transition available to the operator.
    pub available_transition: ImportTransition,
}

/// One page returned by an import reconciliation reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportReconciliationPage {
    /// Stream records on this page.
    pub items: Vec<ImportStreamRecord>,
    /// Next pagination cursor (`None` when this is the last page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Monotonic watermark reported for this read.
    pub watermark: String,
    /// Immutable snapshot version identifier.
    pub snapshot_version: String,
    /// Expected total record count across all pages, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_total: Option<u64>,
    /// Civil cutoff date (`YYYY-MM-DD`).
    pub as_of_date: String,
}

/// Neutral read-only port exposing paged import reconciliation records.
pub trait ImportReconciliationPort {
    /// Reads one page for `(org_id, book_code, posting_period, policy_version)`.
    fn read_import_page(
        &self,
        org_id: &str,
        book_code: &str,
        posting_period: &str,
        policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<ImportReconciliationPage, ProblemDetails>;
}

/// Output snapshot and exceptions from evaluating import reconciliation readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReadinessResult {
    /// Provider snapshot for `MonthCloseReadinessV2`.
    pub snapshot: ProviderReadinessSnapshot,
    /// Blocking exceptions for mismatches, tail advances, quarantines, or gaps.
    pub exceptions: Vec<ReadinessException>,
    /// Available operator transition keyed by `exception_id`.
    pub transitions: BTreeMap<String, ImportTransition>,
}

fn unavailable_result(
    policy_version: &str,
    as_of_date: &str,
    state: ProviderState,
    code: &str,
    note: String,
) -> ImportReadinessResult {
    let role = ReadinessProviderKind::SubledgerImport
        .default_assignee_role()
        .to_owned();
    let details_redacted = matches!(state, ProviderState::Forbidden { .. });
    ImportReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::SubledgerImport,
            required: true,
            policy_version: policy_version.to_owned(),
            boundary: ReadBoundary {
                watermark: "unavailable".to_owned(),
                snapshot_version: "none".to_owned(),
                page_complete: false,
                expected_count: None,
                observed_count: 0,
                as_of_date: as_of_date.to_owned(),
            },
            state,
            count: 0,
            case_ref: (!details_redacted).then(|| IMPORT_RECON_ROUTE.to_owned()),
            assignee_role: role.clone(),
            details_redacted,
        },
        exceptions: vec![ReadinessException {
            exception_id: format!("import-{code}"),
            provider: ReadinessProviderKind::SubledgerImport,
            severity: PrecheckSeverity::Blocking,
            code: code.to_owned(),
            object_ref: IMPORT_RECON_ROUTE.to_owned(),
            assignee_role: role,
            case_ref: (!details_redacted).then(|| IMPORT_RECON_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: if details_redacted { None } else { Some(note) },
        }],
        transitions: BTreeMap::new(),
    }
}

fn resolve_transition(declared: ImportTransition, fallback: ImportTransition) -> ImportTransition {
    match declared {
        ImportTransition::None => fallback,
        explicit => explicit,
    }
}

fn check_stream_record(
    rec: &ImportStreamRecord,
    out: &mut Vec<ReadinessException>,
    transitions: &mut BTreeMap<String, ImportTransition>,
) {
    let object_key = format!("{}:{}", rec.stream_id, rec.currency);
    if rec.open_quarantine_count > 0 {
        let transition = resolve_transition(
            rec.available_transition,
            ImportTransition::ResolveQuarantine,
        );
        let exception_id = format!("import-quarantine-{object_key}");
        transitions.insert(exception_id.clone(), transition);
        out.push(ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::SubledgerImport,
            severity: PrecheckSeverity::Blocking,
            code: "IMPORT_QUARANTINE_OPEN".to_owned(),
            object_ref: object_key.clone(),
            assignee_role: rec.assignee_role.clone(),
            case_ref: Some(rec.case_ref.clone()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: Some(format!(
                "{} open quarantine item(s) at cursor {} [transition={}]",
                rec.open_quarantine_count,
                rec.boundary_cursor,
                transition.as_str()
            )),
        });
    }
    if rec.boundary_cursor < 0 || rec.source_tail_cursor > rec.boundary_cursor {
        let transition =
            resolve_transition(rec.available_transition, ImportTransition::CatchUpToTail);
        let exception_id = format!("import-tail-{object_key}");
        transitions.insert(exception_id.clone(), transition);
        out.push(ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::SubledgerImport,
            severity: PrecheckSeverity::Blocking,
            code: "IMPORT_TAIL_ADVANCED".to_owned(),
            object_ref: object_key.clone(),
            assignee_role: rec.assignee_role.clone(),
            case_ref: Some(rec.case_ref.clone()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: Some(format!(
                "reconciled cursor {} behind tail {} (ack {} unchanged) [transition={}]",
                rec.boundary_cursor,
                rec.source_tail_cursor,
                rec.ack_cursor,
                transition.as_str()
            )),
        });
    }
    for pair in [
        &rec.receivables_pair,
        &rec.unapplied_cash_pair,
        &rec.excess_pair,
    ] {
        let diff = pair.diff_minor();
        if diff != 0 {
            let transition = resolve_transition(
                rec.available_transition,
                ImportTransition::OpenReconciliation,
            );
            let exception_id = format!("import-pair-{object_key}-{}", pair.label);
            transitions.insert(exception_id.clone(), transition);
            out.push(ReadinessException {
                exception_id,
                provider: ReadinessProviderKind::SubledgerImport,
                severity: PrecheckSeverity::Blocking,
                code: "IMPORT_TOTAL_MISMATCH".to_owned(),
                object_ref: format!("{object_key}:{}", pair.label),
                assignee_role: rec.assignee_role.clone(),
                case_ref: Some(rec.case_ref.clone()),
                finding_ref: None,
                status: ExceptionStatus::Open,
                resolution_note: Some(format!(
                    "{} diff {} minor (observed {} vs expected {} {}) at cursor {} [transition={}]",
                    pair.label,
                    diff,
                    pair.observed_minor,
                    pair.expected_minor,
                    pair.currency,
                    rec.boundary_cursor,
                    transition.as_str()
                )),
            });
        }
    }
}

/// Evaluates all pages of import reconciliation records without mutating sources or ACK cursors.
pub fn evaluate_import_readiness(
    port: Option<&dyn ImportReconciliationPort>,
    org_id: &str,
    book_code: &str,
    posting_period: &str,
    policy_version: &str,
    as_of_date: &str,
    max_pages: usize,
) -> ImportReadinessResult {
    let Some(port) = port else {
        return unavailable_result(
            policy_version,
            as_of_date,
            ProviderState::Unavailable {
                reason_code: "import_adapter_disconnected".to_owned(),
            },
            "IMPORT_ADAPTER_DISCONNECTED",
            "Import reconciliation adapter is not attached; check cannot confirm balance"
                .to_owned(),
        );
    };

    let role = ReadinessProviderKind::SubledgerImport
        .default_assignee_role()
        .to_owned();
    let mut cursor: Option<String> = None;
    let mut seen_cursors = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut items = Vec::new();
    let mut watermark = String::new();
    let mut snapshot_version = String::new();
    let mut expected_total: Option<u64> = None;
    let mut page_complete = true;
    let mut cutoff_date = as_of_date.to_owned();
    let mut gap_note: Option<String> = None;

    for _ in 0..max_pages.max(1) {
        let page = match port.read_import_page(
            org_id,
            book_code,
            posting_period,
            policy_version,
            cursor.as_deref(),
        ) {
            Ok(p) => p,
            Err(err) => {
                if err.status == 403 {
                    return unavailable_result(
                        policy_version,
                        as_of_date,
                        ProviderState::Forbidden {
                            reason_code: err.code.clone(),
                        },
                        "IMPORT_RECON_ERROR",
                        err.detail,
                    );
                }
                if items.is_empty() && cursor.is_none() {
                    return unavailable_result(
                        policy_version,
                        as_of_date,
                        ProviderState::Unavailable {
                            reason_code: err.code.clone(),
                        },
                        "IMPORT_RECON_ERROR",
                        err.detail,
                    );
                }
                page_complete = false;
                gap_note = Some(format!("page read interrupted: {}", err.code));
                break;
            }
        };

        watermark = page.watermark;
        snapshot_version = page.snapshot_version;
        cutoff_date = page.as_of_date;
        if let Some(exp) = page.expected_total {
            expected_total = Some(expected_total.map_or(exp, |prev| prev.max(exp)));
        }
        for rec in page.items {
            let key = (rec.stream_id.clone(), rec.currency);
            if seen_keys.insert(key) {
                items.push(rec);
            }
        }
        match page.next_cursor {
            Some(next) => {
                if !seen_cursors.insert(next.clone()) {
                    page_complete = false;
                    gap_note = Some("repeated pagination cursor detected".to_owned());
                    break;
                }
                cursor = Some(next);
            }
            None => {
                cursor = None;
                break;
            }
        }
    }

    if cursor.is_some() && page_complete {
        page_complete = false;
        gap_note = Some("pagination exceeded max_pages safety limit".to_owned());
    }

    let observed = u64::try_from(items.len()).unwrap_or(u64::MAX);
    if expected_total.is_some_and(|exp| observed < exp) {
        page_complete = false;
        if gap_note.is_none() {
            gap_note = Some(format!("observed {observed} streams below expected total"));
        }
    }

    let mut exceptions = Vec::new();
    let mut transitions = BTreeMap::new();
    for rec in &items {
        check_stream_record(rec, &mut exceptions, &mut transitions);
    }

    let open_count = u32::try_from(exceptions.len()).unwrap_or(u32::MAX);
    let state = if !page_complete {
        exceptions.push(ReadinessException {
            exception_id: "import-incomplete-page".to_owned(),
            provider: ReadinessProviderKind::SubledgerImport,
            severity: PrecheckSeverity::Blocking,
            code: "IMPORT_PAGE_INCOMPLETE".to_owned(),
            object_ref: IMPORT_RECON_ROUTE.to_owned(),
            assignee_role: role.clone(),
            case_ref: Some(IMPORT_RECON_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: gap_note,
        });
        ProviderState::IncompletePage {
            observed_count: observed,
            expected_count: expected_total,
        }
    } else if open_count > 0 {
        ProviderState::HasFindings {
            blocking_count: open_count,
            warning_count: 0,
        }
    } else if observed == 0 {
        ProviderState::ConfirmedZero
    } else {
        ProviderState::Clear
    };

    ImportReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::SubledgerImport,
            required: true,
            policy_version: policy_version.to_owned(),
            boundary: ReadBoundary {
                watermark,
                snapshot_version,
                page_complete,
                expected_count: expected_total,
                observed_count: observed,
                as_of_date: cutoff_date,
            },
            state,
            count: u64::from(open_count),
            case_ref: Some(IMPORT_RECON_ROUTE.to_owned()),
            assignee_role: role,
            details_redacted: false,
        },
        exceptions,
        transitions,
    }
}
