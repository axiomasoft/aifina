//! Paged primary-document draft readiness adapter contract (`J04b`).
//!
//! Keeps `aifina-ledger` completely decoupled from `aifina-docs` while enforcing the invariant
//! that a draft clears from month-close readiness ONLY after a sealed posting group is confirmed
//! (`!posting_group_id.is_empty() && sealed_entry_count > 0`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use super::{
    ExceptionStatus, ProviderReadinessSnapshot, ProviderState, ReadBoundary, ReadinessException,
    ReadinessProviderKind,
};
use crate::domain::month_close::precheck::PrecheckSeverity;

/// Canonical read-only queue route for unposted primary documents.
pub const DRAFT_QUEUE_ROUTE: &str = "docs.workbench.drafts";
/// Default safety cap against non-terminating cursor loops.
pub const DEFAULT_MAX_DRAFT_PAGES: usize = 64;

/// Observed lifecycle state of a primary document version in the close period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DraftVersionStatus {
    /// Editable unposted draft.
    Draft,
    /// Posting initiated but sealed journal group is not yet confirmed.
    PendingPostingGroup,
    /// Document sealed together with a verified journal posting group.
    PostedConfirmed {
        /// Non-empty posting group identifier.
        posting_group_id: String,
        /// Count of sealed journal entries in the group (must be `> 0` to clear).
        sealed_entry_count: usize,
    },
    /// Document cancelled prior to posting.
    Cancelled,
}

impl DraftVersionStatus {
    /// True iff this version no longer blocks month-close readiness.
    #[must_use]
    pub fn is_cleared(&self) -> bool {
        match self {
            Self::Cancelled => true,
            Self::PostedConfirmed {
                posting_group_id,
                sealed_entry_count,
            } => !posting_group_id.trim().is_empty() && *sealed_entry_count > 0,
            Self::Draft | Self::PendingPostingGroup => false,
        }
    }
}

/// Actionable transition exposed for one draft queue entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DraftTransition {
    /// Navigate to the primary-document draft queue to edit/post the draft.
    OpenDraftQueue,
    /// Inspect the unconfirmed posting group status before retrying.
    InspectPendingGroup,
    /// No further action required.
    None,
}

impl DraftTransition {
    /// Canonical wire label for this draft transition.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenDraftQueue => "OPEN_DRAFT_QUEUE",
            Self::InspectPendingGroup => "INSPECT_PENDING_GROUP",
            Self::None => "NONE",
        }
    }
}

/// Single document entry returned by a paged draft queue reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftQueueItem {
    /// Primary document identifier (`doc_...`).
    pub doc_id: String,
    /// Current version status.
    pub version_status: DraftVersionStatus,
    /// Optimistic revision number of the document draft.
    pub draft_revision: i64,
    /// Queue link referencing this document.
    pub queue_ref: String,
    /// Role responsible for resolving this draft.
    pub assignee_role: String,
    /// Safe transition available to the operator.
    pub available_transition: DraftTransition,
}

/// One page read from the draft queue within the requested scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftQueuePage {
    /// Document entries on this page.
    pub items: Vec<DraftQueueItem>,
    /// Next page cursor (`None` when this is the final page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Monotonic watermark reported for this read.
    pub watermark: String,
    /// Immutable snapshot version reported for this read.
    pub snapshot_version: String,
    /// Total expected items across all pages, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_total: Option<u64>,
    /// Civil cutoff date (`YYYY-MM-DD`).
    pub as_of_date: String,
}

/// Neutral read-only port exposing paged primary-document drafts for month-close readiness.
pub trait DraftQueuePort {
    /// Reads one page of drafts for `(org_id, book_code, posting_period, policy_version)`.
    fn read_draft_page(
        &self,
        org_id: &str,
        book_code: &str,
        posting_period: &str,
        policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<DraftQueuePage, ProblemDetails>;
}

/// Combined provider snapshot and exceptions produced by evaluating the draft queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftReadinessResult {
    /// Provider snapshot for `MonthCloseReadinessV2`.
    pub snapshot: ProviderReadinessSnapshot,
    /// Blocking exceptions for drafts without a confirmed sealed posting group.
    pub exceptions: Vec<ReadinessException>,
    /// Available operator transition keyed by `exception_id`.
    pub transitions: BTreeMap<String, DraftTransition>,
}

fn unavailable_result(
    policy_version: &str,
    as_of_date: &str,
    state: ProviderState,
    code: &str,
    note: String,
) -> DraftReadinessResult {
    let role = ReadinessProviderKind::DocumentDrafts
        .default_assignee_role()
        .to_owned();
    let details_redacted = matches!(state, ProviderState::Forbidden { .. });
    DraftReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::DocumentDrafts,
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
            case_ref: (!details_redacted).then(|| DRAFT_QUEUE_ROUTE.to_owned()),
            assignee_role: role.clone(),
            details_redacted,
        },
        exceptions: vec![ReadinessException {
            exception_id: format!("drafts-{code}"),
            provider: ReadinessProviderKind::DocumentDrafts,
            severity: PrecheckSeverity::Blocking,
            code: code.to_owned(),
            object_ref: DRAFT_QUEUE_ROUTE.to_owned(),
            assignee_role: role,
            case_ref: (!details_redacted).then(|| DRAFT_QUEUE_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: if details_redacted { None } else { Some(note) },
        }],
        transitions: BTreeMap::new(),
    }
}

/// Evaluates all pages from `port` (or fails visibly when disconnected / `None`).
///
/// Never mutates the source queue. Incomplete pagination, repeated cursors, or missing sealed
/// posting groups always remain blocking.
pub fn evaluate_draft_readiness(
    port: Option<&dyn DraftQueuePort>,
    org_id: &str,
    book_code: &str,
    posting_period: &str,
    policy_version: &str,
    as_of_date: &str,
    max_pages: usize,
) -> DraftReadinessResult {
    let Some(port) = port else {
        return unavailable_result(
            policy_version,
            as_of_date,
            ProviderState::Unavailable {
                reason_code: "draft_adapter_disconnected".to_owned(),
            },
            "DRAFT_ADAPTER_DISCONNECTED",
            "Draft queue adapter is not attached; check cannot confirm zero drafts".to_owned(),
        );
    };

    let role = ReadinessProviderKind::DocumentDrafts
        .default_assignee_role()
        .to_owned();
    let mut cursor: Option<String> = None;
    let mut seen_cursors = BTreeSet::new();
    let mut seen_docs = BTreeSet::new();
    let mut items = Vec::new();
    let mut watermark = String::new();
    let mut snapshot_version = String::new();
    let mut expected_total: Option<u64> = None;
    let mut page_complete = true;
    let mut cutoff_date = as_of_date.to_owned();
    let mut gap_note: Option<String> = None;

    for _ in 0..max_pages.max(1) {
        let page = match port.read_draft_page(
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
                        "DRAFT_QUEUE_ERROR",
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
                        "DRAFT_QUEUE_ERROR",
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
        for item in page.items {
            if seen_docs.insert(item.doc_id.clone()) {
                items.push(item);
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
            gap_note = Some(format!("observed {observed} drafts below expected total"));
        }
    }

    let mut exceptions = Vec::new();
    let mut transitions = BTreeMap::new();
    for item in &items {
        if !item.version_status.is_cleared() {
            let (code, fallback_transition, note) = match &item.version_status {
                DraftVersionStatus::Draft => (
                    "DRAFT_UNPOSTED",
                    DraftTransition::OpenDraftQueue,
                    format!("unposted draft rev {}", item.draft_revision),
                ),
                DraftVersionStatus::PendingPostingGroup => (
                    "UNCONFIRMED_POSTING_GROUP",
                    DraftTransition::InspectPendingGroup,
                    format!(
                        "draft rev {} awaiting confirmed posting group",
                        item.draft_revision
                    ),
                ),
                DraftVersionStatus::PostedConfirmed {
                    posting_group_id,
                    sealed_entry_count,
                } => (
                    "UNCONFIRMED_POSTING_GROUP",
                    DraftTransition::InspectPendingGroup,
                    format!(
                        "posting group `{posting_group_id}` has {sealed_entry_count} sealed entries"
                    ),
                ),
                DraftVersionStatus::Cancelled => unreachable!(),
            };
            let transition = match item.available_transition {
                DraftTransition::None => fallback_transition,
                explicit => explicit,
            };
            let exception_id = format!("draft-{}", item.doc_id);
            transitions.insert(exception_id.clone(), transition);
            exceptions.push(ReadinessException {
                exception_id,
                provider: ReadinessProviderKind::DocumentDrafts,
                severity: PrecheckSeverity::Blocking,
                code: code.to_owned(),
                object_ref: item.doc_id.clone(),
                assignee_role: item.assignee_role.clone(),
                case_ref: Some(item.queue_ref.clone()),
                finding_ref: None,
                status: ExceptionStatus::Open,
                resolution_note: Some(format!("{note} [transition={}]", transition.as_str())),
            });
        }
    }

    let open_count = u32::try_from(exceptions.len()).unwrap_or(u32::MAX);
    let state = if !page_complete {
        exceptions.push(ReadinessException {
            exception_id: "drafts-incomplete-page".to_owned(),
            provider: ReadinessProviderKind::DocumentDrafts,
            severity: PrecheckSeverity::Blocking,
            code: "DRAFT_PAGE_INCOMPLETE".to_owned(),
            object_ref: DRAFT_QUEUE_ROUTE.to_owned(),
            assignee_role: role.clone(),
            case_ref: Some(DRAFT_QUEUE_ROUTE.to_owned()),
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

    DraftReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::DocumentDrafts,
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
            case_ref: Some(DRAFT_QUEUE_ROUTE.to_owned()),
            assignee_role: role,
            details_redacted: false,
        },
        exceptions,
        transitions,
    }
}
