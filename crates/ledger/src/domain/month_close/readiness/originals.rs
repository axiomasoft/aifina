//! Paged original/duplicate pair resolution readiness contract (`J04f`).
//!
//! Decouples `aifina-ledger` from `aifina-store-sqlite` / `aifina-docs` while mirroring the live
//! `PairResolutionRecord` fields from `engines::ocr::pair_resolution` (`B59b`). Surfaces exact
//! `i128` minor-unit differences (e.g. `125001` vs `125000` -> `1 minor`) and side-by-side
//! comparison links before any choice is made, and keeps competing or stale choices blocking.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{CurrencyCode, ProblemDetails};
use serde::{Deserialize, Serialize};

use super::{
    ExceptionStatus, ProviderReadinessSnapshot, ProviderState, ReadBoundary, ReadinessException,
    ReadinessProviderKind,
};
use crate::domain::month_close::precheck::PrecheckSeverity;

/// Canonical read-only route for side-by-side original pair comparison.
pub const ORIGINAL_MATCH_ROUTE: &str = "ocr.pairs.resolution";
/// Default safety cap against non-terminating cursor loops.
pub const DEFAULT_MAX_ORIGINAL_PAGES: usize = 64;

/// Safe next transition exposed for an original pair exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OriginalTransition {
    /// Open side-by-side comparison of both versions before selecting an authoritative basis.
    CompareBothVersions,
    /// Inspect a competing confirmed choice without overwriting it.
    InspectCompetingDecision,
    /// Re-verify pair resolution after a document revision changed.
    ReverifyResolution,
    /// Pair has a current confirmed resolution.
    None,
}

impl OriginalTransition {
    /// Canonical wire label for this original pair transition.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CompareBothVersions => "COMPARE_BOTH_VERSIONS",
            Self::InspectCompetingDecision => "INSPECT_COMPETING_DECISION",
            Self::ReverifyResolution => "REVERIFY_RESOLUTION",
            Self::None => "NONE",
        }
    }
}

fn resolve_transition(
    explicit: OriginalTransition,
    fallback: OriginalTransition,
) -> OriginalTransition {
    match explicit {
        OriginalTransition::None => fallback,
        other => other,
    }
}

/// Immutable snapshot of one side of a near-match or duplicate original pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OriginalSideVersion {
    /// Document identifier (`doc_...`).
    pub doc_id: String,
    /// Observed document revision.
    pub revision: i64,
    /// Opaque arrival channel label (e.g. `SCAN`, `EDO`).
    pub source_channel: String,
    /// ISO 4217 currency code.
    pub currency: CurrencyCode,
    /// Total amount in integer minor units (zero float).
    pub total_minor: i64,
    /// Signed document date (`YYYY-MM-DD`).
    pub signed_date: String,
}

/// Resolution lifecycle state for one canonical document pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PairResolutionState {
    /// No decision recorded yet; both versions must remain visible before selection.
    UnresolvedConflict,
    /// Competing decision was observed; operator must re-read and inspect without overwriting.
    CompetingChoice {
        /// Document ID of the winning persisted choice.
        winning_doc_id: String,
        /// Revision locked by the winning choice.
        winning_revision: i64,
        /// Competing document ID rejected by the winning choice.
        competing_doc_id: String,
    },
    /// Confirmed immutable decision bound to one of the two sides and an audit record.
    Resolved {
        /// Selected authoritative document ID.
        chosen_doc_id: String,
        /// Revision verified at decision time.
        chosen_revision: i64,
        /// Actor who confirmed the decision.
        actor_id: String,
        /// Policy epoch active at decision time.
        policy_epoch: u64,
        /// Audit record identifier.
        audit_id: String,
    },
}

/// One scoped original/duplicate pair record returned by a reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OriginalPairRecord {
    /// Canonical order-independent pair digest.
    pub pair_key: String,
    /// Existing recorded document version.
    pub existing: OriginalSideVersion,
    /// Arriving candidate document version.
    pub candidate: OriginalSideVersion,
    /// Current resolution state.
    pub state: PairResolutionState,
    /// Link to the side-by-side comparison view showing both versions.
    pub compare_ref: String,
    /// Role responsible for reviewing this pair.
    pub assignee_role: String,
    /// Safe transition available to the operator.
    pub available_transition: OriginalTransition,
}

impl OriginalPairRecord {
    /// Exact `existing - candidate` difference in `i128` minor units when currencies match.
    #[must_use]
    pub fn amount_diff_minor(&self) -> Option<i128> {
        (self.existing.currency == self.candidate.currency)
            .then(|| i128::from(self.existing.total_minor) - i128::from(self.candidate.total_minor))
    }

    fn format_version_diff(&self) -> String {
        let diff = match self.amount_diff_minor() {
            Some(d) => format!("diff {d} minor {}", self.existing.currency),
            None => format!(
                "currency mismatch {} vs {}",
                self.existing.currency, self.candidate.currency
            ),
        };
        format!(
            "existing={}@{} ({} {} {}); candidate={}@{} ({} {} {}); {diff}",
            self.existing.doc_id,
            self.existing.revision,
            self.existing.source_channel,
            self.existing.total_minor,
            self.existing.currency,
            self.candidate.doc_id,
            self.candidate.revision,
            self.candidate.source_channel,
            self.candidate.total_minor,
            self.candidate.currency,
        )
    }
}

/// One page returned by an original pair resolution reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OriginalPairPage {
    /// Pair records on this page.
    pub items: Vec<OriginalPairRecord>,
    /// Next pagination cursor (`None` when this is the last page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Monotonic watermark reported for this read.
    pub watermark: String,
    /// Immutable snapshot version identifier.
    pub snapshot_version: String,
    /// Expected total unique pairs across all pages, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_total: Option<u64>,
    /// Civil cutoff date (`YYYY-MM-DD`).
    pub as_of_date: String,
}

/// Neutral read-only port exposing paged original/duplicate pair records.
pub trait OriginalMatchingPort {
    /// Reads one page for `(org_id, book_code, posting_period, policy_version)`.
    fn read_original_pair_page(
        &self,
        org_id: &str,
        book_code: &str,
        posting_period: &str,
        policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<OriginalPairPage, ProblemDetails>;
}

/// Output snapshot and exceptions from evaluating original pair readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginalReadinessResult {
    /// Provider snapshot for `MonthCloseReadinessV2`.
    pub snapshot: ProviderReadinessSnapshot,
    /// Blocking exceptions for unresolved conflicts, competing choices, stale decisions, or gaps.
    pub exceptions: Vec<ReadinessException>,
    /// Available operator transition keyed by `exception_id`.
    pub transitions: BTreeMap<String, OriginalTransition>,
}

fn unavailable_result(
    policy_version: &str,
    as_of_date: &str,
    state: ProviderState,
    code: &str,
    note: String,
) -> OriginalReadinessResult {
    let role = ReadinessProviderKind::OriginalMatching
        .default_assignee_role()
        .to_owned();
    let details_redacted = matches!(state, ProviderState::Forbidden { .. });
    let exception_id = format!("original-{code}");
    let mut transitions = BTreeMap::new();
    let resolution_note = if details_redacted {
        None
    } else {
        let transition = OriginalTransition::ReverifyResolution;
        transitions.insert(exception_id.clone(), transition);
        Some(format!("{note} [transition={}]", transition.as_str()))
    };
    OriginalReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::OriginalMatching,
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
            case_ref: (!details_redacted).then(|| ORIGINAL_MATCH_ROUTE.to_owned()),
            assignee_role: role.clone(),
            details_redacted,
        },
        exceptions: vec![ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::OriginalMatching,
            severity: PrecheckSeverity::Blocking,
            code: code.to_owned(),
            object_ref: ORIGINAL_MATCH_ROUTE.to_owned(),
            assignee_role: role,
            case_ref: (!details_redacted).then(|| ORIGINAL_MATCH_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note,
        }],
        transitions,
    }
}

fn check_pair(
    rec: &OriginalPairRecord,
    out: &mut Vec<ReadinessException>,
    transitions: &mut BTreeMap<String, OriginalTransition>,
) -> Option<(String, String)> {
    match &rec.state {
        PairResolutionState::UnresolvedConflict => {
            let transition = resolve_transition(
                rec.available_transition,
                OriginalTransition::CompareBothVersions,
            );
            let exception_id = format!("original-conflict-{}", rec.pair_key);
            transitions.insert(exception_id.clone(), transition);
            out.push(ReadinessException {
                exception_id,
                provider: ReadinessProviderKind::OriginalMatching,
                severity: PrecheckSeverity::Blocking,
                code: "ORIGINAL_PAIR_CONFLICT".to_owned(),
                object_ref: rec.pair_key.clone(),
                assignee_role: rec.assignee_role.clone(),
                case_ref: Some(rec.compare_ref.clone()),
                finding_ref: None,
                status: ExceptionStatus::Open,
                resolution_note: Some(format!(
                    "{} [transition={}]",
                    rec.format_version_diff(),
                    transition.as_str()
                )),
            });
            Some((
                format!(
                    "{}@r{}:{}",
                    rec.candidate.doc_id, rec.candidate.revision, rec.candidate.total_minor
                ),
                format!(
                    "{}@r{}:{}",
                    rec.existing.doc_id, rec.existing.revision, rec.existing.total_minor
                ),
            ))
        }
        PairResolutionState::CompetingChoice {
            winning_doc_id,
            winning_revision,
            competing_doc_id,
        } => {
            let transition = resolve_transition(
                rec.available_transition,
                OriginalTransition::InspectCompetingDecision,
            );
            let exception_id = format!("original-competing-{}", rec.pair_key);
            transitions.insert(exception_id.clone(), transition);
            out.push(ReadinessException {
                exception_id,
                provider: ReadinessProviderKind::OriginalMatching,
                severity: PrecheckSeverity::Blocking,
                code: "ORIGINAL_COMPETING_CHOICE".to_owned(),
                object_ref: rec.pair_key.clone(),
                assignee_role: rec.assignee_role.clone(),
                case_ref: Some(rec.compare_ref.clone()),
                finding_ref: None,
                status: ExceptionStatus::Open,
                resolution_note: Some(format!(
                    "competing choice won by {winning_doc_id}@r{winning_revision} over {competing_doc_id}; {} [transition={}]",
                    rec.format_version_diff(),
                    transition.as_str()
                )),
            });
            Some((
                competing_doc_id.clone(),
                format!("{winning_doc_id}@r{winning_revision}"),
            ))
        }
        PairResolutionState::Resolved {
            chosen_doc_id,
            chosen_revision,
            actor_id,
            audit_id,
            ..
        } => {
            let matching_side = if chosen_doc_id == &rec.existing.doc_id {
                Some(&rec.existing)
            } else if chosen_doc_id == &rec.candidate.doc_id {
                Some(&rec.candidate)
            } else {
                None
            };
            let valid = matching_side.is_some_and(|s| s.revision == *chosen_revision)
                && !actor_id.trim().is_empty()
                && !audit_id.trim().is_empty();
            if !valid {
                let transition = resolve_transition(
                    rec.available_transition,
                    OriginalTransition::ReverifyResolution,
                );
                let exception_id = format!("original-stale-{}", rec.pair_key);
                transitions.insert(exception_id.clone(), transition);
                out.push(ReadinessException {
                    exception_id,
                    provider: ReadinessProviderKind::OriginalMatching,
                    severity: PrecheckSeverity::Blocking,
                    code: "ORIGINAL_RESOLUTION_STALE".to_owned(),
                    object_ref: rec.pair_key.clone(),
                    assignee_role: rec.assignee_role.clone(),
                    case_ref: Some(rec.compare_ref.clone()),
                    finding_ref: None,
                    status: ExceptionStatus::Open,
                    resolution_note: Some(format!(
                        "resolution for {chosen_doc_id}@r{chosen_revision} no longer matches active pair; {} [transition={}]",
                        rec.format_version_diff(),
                        transition.as_str()
                    )),
                });
            }
            None
        }
    }
}

/// Evaluates all pages of original/duplicate pair records without mutating sources.
///
/// Deduplicates pairs by `pair_key` and preserves exact minor-unit differences between both
/// versions until an immutable, revision-current decision is confirmed.
pub fn evaluate_original_readiness(
    port: Option<&dyn OriginalMatchingPort>,
    org_id: &str,
    book_code: &str,
    posting_period: &str,
    policy_version: &str,
    as_of_date: &str,
    max_pages: usize,
) -> OriginalReadinessResult {
    let Some(port) = port else {
        return unavailable_result(
            policy_version,
            as_of_date,
            ProviderState::Unavailable {
                reason_code: "original_adapter_disconnected".to_owned(),
            },
            "ORIGINAL_ADAPTER_DISCONNECTED",
            "Original matching adapter is not attached; pair conflicts cannot equal zero"
                .to_owned(),
        );
    };

    let role = ReadinessProviderKind::OriginalMatching
        .default_assignee_role()
        .to_owned();
    let mut cursor: Option<String> = None;
    let mut seen_cursors = BTreeSet::new();
    let mut seen_pairs = BTreeSet::new();
    let mut items = Vec::new();
    let mut watermark = String::new();
    let mut snapshot_version = String::new();
    let mut expected_total: Option<u64> = None;
    let mut page_complete = true;
    let mut cutoff_date = as_of_date.to_owned();
    let mut gap_note: Option<String> = None;

    for _ in 0..max_pages.max(1) {
        let page = match port.read_original_pair_page(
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
                        "ORIGINAL_MATCH_ERROR",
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
                        "ORIGINAL_MATCH_ERROR",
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
            if seen_pairs.insert(rec.pair_key.clone()) {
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
            gap_note = Some(format!("observed {observed} pairs below expected total"));
        }
    }

    let mut exceptions = Vec::new();
    let mut transitions = BTreeMap::new();
    let mut single_conflict = None;
    let mut conflict_count = 0_usize;
    for rec in &items {
        if let Some(pair) = check_pair(rec, &mut exceptions, &mut transitions) {
            conflict_count += 1;
            if conflict_count == 1 {
                single_conflict = Some(pair);
            }
        }
    }

    let open_count = u32::try_from(exceptions.len()).unwrap_or(u32::MAX);
    let state = if !page_complete {
        let transition = OriginalTransition::ReverifyResolution;
        let exception_id = "original-incomplete-page".to_owned();
        transitions.insert(exception_id.clone(), transition);
        let note = gap_note
            .map(|g| format!("{g} [transition={}]", transition.as_str()))
            .or_else(|| Some(format!("[transition={}]", transition.as_str())));
        exceptions.push(ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::OriginalMatching,
            severity: PrecheckSeverity::Blocking,
            code: "ORIGINAL_PAGE_INCOMPLETE".to_owned(),
            object_ref: ORIGINAL_MATCH_ROUTE.to_owned(),
            assignee_role: role.clone(),
            case_ref: Some(ORIGINAL_MATCH_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: note,
        });
        ProviderState::IncompletePage {
            observed_count: observed,
            expected_count: expected_total,
        }
    } else if open_count == 1
        && let Some((local_version, current_version)) = single_conflict
    {
        ProviderState::VersionConflict {
            local_version,
            current_version,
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

    OriginalReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::OriginalMatching,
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
            case_ref: Some(ORIGINAL_MATCH_ROUTE.to_owned()),
            assignee_role: role,
            details_redacted: false,
        },
        exceptions,
        transitions,
    }
}
