//! Paged confirmed posting batch readiness contract (`J04e`).
//!
//! Decouples `aifina-ledger` from `aifina-docs` while mirroring the live `BatchRowOutcome`
//! variants from `aifina-docs::storage::posting_batch` (`B55b`). Verifies unique confirmed
//! sealed posting group counts against the expected batch size (e.g. `46/47` -> `47/47`) and
//! surfaces every refused/open row by name without mutating the source batch.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use super::{
    ExceptionStatus, ProviderReadinessSnapshot, ProviderState, ReadBoundary, ReadinessException,
    ReadinessProviderKind,
};
use crate::domain::month_close::precheck::PrecheckSeverity;

/// Canonical read-only route for confirmed posting batch cases.
pub const POSTING_BATCH_ROUTE: &str = "docs.posting.batch";
/// Default safety cap against non-terminating cursor loops.
pub const DEFAULT_MAX_BATCH_PAGES: usize = 64;

/// Safe next transition exposed for a posting batch exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BatchTransition {
    /// Open the refused batch row for manual correction and separate confirmation.
    OpenBatchRow,
    /// Resolve period lock refusal before retrying the affected document.
    ResolvePeriodLock,
    /// Review revision drift and reconfirm the updated draft version.
    ReconfirmVersion,
    /// Restore revoked posting ability under the current policy epoch.
    RestorePermission,
    /// Re-run readiness check after correcting the last failed row.
    RetryAfterFix,
    /// Row is posted with a verified sealed journal group.
    None,
}

impl BatchTransition {
    /// Canonical wire label for this posting batch transition.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenBatchRow => "OPEN_BATCH_ROW",
            Self::ResolvePeriodLock => "RESOLVE_PERIOD_LOCK",
            Self::ReconfirmVersion => "RECONFIRM_VERSION",
            Self::RestorePermission => "RESTORE_PERMISSION",
            Self::RetryAfterFix => "RETRY_AFTER_FIX",
            Self::None => "NONE",
        }
    }
}

fn resolve_transition(explicit: BatchTransition, fallback: BatchTransition) -> BatchTransition {
    match explicit {
        BatchTransition::None => fallback,
        other => other,
    }
}

/// Neutral outcome for one document inside a confirmed posting batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BatchItemOutcome {
    /// Document and sealed journal group committed atomically.
    Posted {
        /// Committed posting group identifier (must be non-empty).
        posting_group_id: String,
        /// Number of verified sealed journal entries (must be `> 0`).
        sealed_entry_count: usize,
    },
    /// Document refused because its economic period is closed.
    PeriodClosed {
        /// Blocking calendar period (`YYYY-MM`).
        period: String,
        /// Stable refusal code.
        code: String,
    },
    /// Document revision drifted from the confirmed snapshot.
    VersionDrift {
        /// Confirmed revision.
        expected_revision: i64,
        /// Actual observed revision, when present.
        actual_revision: Option<i64>,
    },
    /// Stopped because caller role or permission was revoked mid-batch.
    StoppedRevoked {
        /// Stable revocation code.
        code: String,
    },
    /// Document was not yet posted.
    Open {
        /// Optional reason when left open after interruption.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Document failed without partial ledger effects.
    Failed {
        /// Stable error code.
        code: String,
    },
}

impl BatchItemOutcome {
    /// Returns the verified posting group ID iff this outcome counts as a confirmed sealed group.
    #[must_use]
    pub fn confirmed_group_id(&self) -> Option<&str> {
        match self {
            Self::Posted {
                posting_group_id,
                sealed_entry_count,
            } if !posting_group_id.trim().is_empty() && *sealed_entry_count > 0 => {
                Some(posting_group_id.trim())
            }
            _ => None,
        }
    }
}

/// One row read from a confirmed posting batch page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostingBatchRow {
    /// Batch identifier.
    pub batch_id: String,
    /// Document identifier (`doc_...`).
    pub doc_id: String,
    /// Optional upstream row key used for reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    /// Durable outcome for this row.
    pub outcome: BatchItemOutcome,
    /// Link to the batch row case.
    pub case_ref: String,
    /// Role responsible for remediating a refused row.
    pub assignee_role: String,
    /// Safe transition available to the operator.
    pub available_transition: BatchTransition,
}

/// One page returned by a posting batch reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostingBatchPage {
    /// Batch identifier for this slice.
    pub batch_id: String,
    /// Expected count of confirmed sealed posting groups in the full batch (e.g. `47`).
    pub expected_group_count: u64,
    /// Rows on this page.
    pub items: Vec<PostingBatchRow>,
    /// Next pagination cursor (`None` when this is the last page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Monotonic watermark reported for this read.
    pub watermark: String,
    /// Immutable snapshot version identifier.
    pub snapshot_version: String,
    /// Expected total row count across all pages, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_total: Option<u64>,
    /// Civil cutoff date (`YYYY-MM-DD`).
    pub as_of_date: String,
}

/// Neutral read-only port exposing paged confirmed posting batch outcomes.
pub trait PostingBatchPort {
    /// Reads one page for `(org_id, book_code, posting_period, policy_version)`.
    fn read_batch_page(
        &self,
        org_id: &str,
        book_code: &str,
        posting_period: &str,
        policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<PostingBatchPage, ProblemDetails>;
}

/// Output snapshot, exceptions, and verified group counters from batch readiness evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchReadinessResult {
    /// Provider snapshot for `MonthCloseReadinessV2`.
    pub snapshot: ProviderReadinessSnapshot,
    /// Blocking exceptions for named row refusals, counter mismatches, or page gaps.
    pub exceptions: Vec<ReadinessException>,
    /// Available operator transition keyed by `exception_id`.
    pub transitions: BTreeMap<String, BatchTransition>,
    /// Unique confirmed sealed posting group count observed across all pages.
    pub confirmed_group_count: u64,
    /// Expected confirmed sealed posting group count declared for the batch.
    pub expected_group_count: u64,
}

fn unavailable_result(
    policy_version: &str,
    as_of_date: &str,
    state: ProviderState,
    code: &str,
    note: String,
) -> BatchReadinessResult {
    let role = ReadinessProviderKind::PostingBatch
        .default_assignee_role()
        .to_owned();
    let details_redacted = matches!(state, ProviderState::Forbidden { .. });
    let exception_id = format!("batch-{code}");
    let mut transitions = BTreeMap::new();
    let resolution_note = if details_redacted {
        None
    } else {
        let transition = BatchTransition::RetryAfterFix;
        transitions.insert(exception_id.clone(), transition);
        Some(format!("{note} [transition={}]", transition.as_str()))
    };
    BatchReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::PostingBatch,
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
            case_ref: (!details_redacted).then(|| POSTING_BATCH_ROUTE.to_owned()),
            assignee_role: role.clone(),
            details_redacted,
        },
        exceptions: vec![ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::PostingBatch,
            severity: PrecheckSeverity::Blocking,
            code: code.to_owned(),
            object_ref: POSTING_BATCH_ROUTE.to_owned(),
            assignee_role: role,
            case_ref: (!details_redacted).then(|| POSTING_BATCH_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note,
        }],
        transitions,
        confirmed_group_count: 0,
        expected_group_count: 0,
    }
}

fn row_refusal(row: &PostingBatchRow) -> Option<(&'static str, BatchTransition, String)> {
    let src = row
        .source_key
        .as_deref()
        .map(|k| format!(" (sourceKey={k})"))
        .unwrap_or_default();
    match &row.outcome {
        BatchItemOutcome::Posted {
            posting_group_id,
            sealed_entry_count,
        } if !posting_group_id.trim().is_empty() && *sealed_entry_count > 0 => None,
        BatchItemOutcome::Posted {
            posting_group_id,
            sealed_entry_count,
        } => Some((
            "BATCH_UNCONFIRMED_GROUP",
            BatchTransition::OpenBatchRow,
            format!("group `{posting_group_id}` has {sealed_entry_count} sealed entries{src}"),
        )),
        BatchItemOutcome::PeriodClosed { period, code } => Some((
            "BATCH_PERIOD_CLOSED",
            BatchTransition::ResolvePeriodLock,
            format!("period `{period}` closed ({code}){src}"),
        )),
        BatchItemOutcome::VersionDrift {
            expected_revision,
            actual_revision,
        } => Some((
            "BATCH_VERSION_DRIFT",
            BatchTransition::ReconfirmVersion,
            format!("expected rev {expected_revision}, actual {actual_revision:?}{src}"),
        )),
        BatchItemOutcome::StoppedRevoked { code } => Some((
            "BATCH_STOPPED_REVOKED",
            BatchTransition::RestorePermission,
            format!("stopped due to revoked permission ({code}){src}"),
        )),
        BatchItemOutcome::Open { reason } => Some((
            "BATCH_ROW_OPEN",
            BatchTransition::OpenBatchRow,
            format!(
                "row remains open ({}){src}",
                reason.as_deref().unwrap_or("unattempted")
            ),
        )),
        BatchItemOutcome::Failed { code } => Some((
            "BATCH_ROW_FAILED",
            BatchTransition::RetryAfterFix,
            format!("posting failed ({code}){src}"),
        )),
    }
}

/// Evaluates all pages of a confirmed posting batch without mutating sources.
///
/// Deduplicates rows by `(batch_id, doc_id)` and confirmed groups by `posting_group_id` so
/// repeats can never inflate `46` confirmed groups to `47`.
pub fn evaluate_batch_readiness(
    port: Option<&dyn PostingBatchPort>,
    org_id: &str,
    book_code: &str,
    posting_period: &str,
    policy_version: &str,
    as_of_date: &str,
    max_pages: usize,
) -> BatchReadinessResult {
    let Some(port) = port else {
        return unavailable_result(
            policy_version,
            as_of_date,
            ProviderState::Unavailable {
                reason_code: "batch_adapter_disconnected".to_owned(),
            },
            "BATCH_ADAPTER_DISCONNECTED",
            "Posting batch adapter is not attached; group count cannot be verified".to_owned(),
        );
    };

    let role = ReadinessProviderKind::PostingBatch
        .default_assignee_role()
        .to_owned();
    let mut cursor: Option<String> = None;
    let mut seen_cursors = BTreeSet::new();
    let mut seen_rows = BTreeSet::new();
    let mut confirmed_groups = BTreeSet::new();
    let mut rows = Vec::new();
    let mut expected_group_count = 0_u64;
    let mut expected_total: Option<u64> = None;
    let mut watermark = String::new();
    let mut snapshot_version = String::new();
    let mut cutoff_date = as_of_date.to_owned();
    let mut page_complete = true;
    let mut gap_note: Option<String> = None;

    for _ in 0..max_pages.max(1) {
        let page = match port.read_batch_page(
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
                        "BATCH_READ_ERROR",
                        err.detail,
                    );
                }
                if rows.is_empty() && cursor.is_none() {
                    return unavailable_result(
                        policy_version,
                        as_of_date,
                        ProviderState::Unavailable {
                            reason_code: err.code.clone(),
                        },
                        "BATCH_READ_ERROR",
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
        expected_group_count = expected_group_count.max(page.expected_group_count);
        if let Some(exp) = page.expected_total {
            expected_total = Some(expected_total.map_or(exp, |prev| prev.max(exp)));
        }
        for row in page.items {
            if seen_rows.insert((row.batch_id.clone(), row.doc_id.clone())) {
                if let Some(gid) = row.outcome.confirmed_group_id() {
                    confirmed_groups.insert(gid.to_owned());
                }
                rows.push(row);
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

    let observed_rows = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    if expected_total.is_some_and(|exp| observed_rows < exp) {
        page_complete = false;
        if gap_note.is_none() {
            gap_note = Some(format!(
                "observed {observed_rows} batch rows below expected total"
            ));
        }
    }

    let confirmed_count = u64::try_from(confirmed_groups.len()).unwrap_or(u64::MAX);
    let mut exceptions = Vec::new();
    let mut transitions = BTreeMap::new();
    for row in &rows {
        if let Some((code, fallback, note)) = row_refusal(row) {
            let transition = resolve_transition(row.available_transition, fallback);
            let exception_id = format!("batch-{}-{}", row.batch_id, row.doc_id);
            transitions.insert(exception_id.clone(), transition);
            exceptions.push(ReadinessException {
                exception_id,
                provider: ReadinessProviderKind::PostingBatch,
                severity: PrecheckSeverity::Blocking,
                code: code.to_owned(),
                object_ref: row.doc_id.clone(),
                assignee_role: row.assignee_role.clone(),
                case_ref: Some(row.case_ref.clone()),
                finding_ref: None,
                status: ExceptionStatus::Open,
                resolution_note: Some(format!("{note} [transition={}]", transition.as_str())),
            });
        }
    }
    if confirmed_count < expected_group_count {
        let transition = BatchTransition::OpenBatchRow;
        let exception_id = "batch-group-count-mismatch".to_owned();
        transitions.insert(exception_id.clone(), transition);
        exceptions.push(ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::PostingBatch,
            severity: PrecheckSeverity::Blocking,
            code: "BATCH_GROUP_COUNT_MISMATCH".to_owned(),
            object_ref: POSTING_BATCH_ROUTE.to_owned(),
            assignee_role: role.clone(),
            case_ref: Some(POSTING_BATCH_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: Some(format!(
                "confirmed {confirmed_count} of {expected_group_count} expected sealed posting groups [transition={}]",
                transition.as_str()
            )),
        });
    }

    let open_count = u32::try_from(exceptions.len()).unwrap_or(u32::MAX);
    let boundary_expected =
        Some(expected_total.map_or(expected_group_count, |t| t.max(expected_group_count)));
    let state = if !page_complete {
        let transition = BatchTransition::RetryAfterFix;
        let exception_id = "batch-incomplete-page".to_owned();
        transitions.insert(exception_id.clone(), transition);
        let note = gap_note
            .map(|g| format!("{g} [transition={}]", transition.as_str()))
            .or_else(|| Some(format!("[transition={}]", transition.as_str())));
        exceptions.push(ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::PostingBatch,
            severity: PrecheckSeverity::Blocking,
            code: "BATCH_PAGE_INCOMPLETE".to_owned(),
            object_ref: POSTING_BATCH_ROUTE.to_owned(),
            assignee_role: role.clone(),
            case_ref: Some(POSTING_BATCH_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: note,
        });
        ProviderState::IncompletePage {
            observed_count: confirmed_count,
            expected_count: boundary_expected,
        }
    } else if open_count > 0 {
        ProviderState::HasFindings {
            blocking_count: open_count,
            warning_count: 0,
        }
    } else if confirmed_count == 0 && expected_group_count == 0 {
        ProviderState::ConfirmedZero
    } else {
        ProviderState::Clear
    };

    BatchReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::PostingBatch,
            required: true,
            policy_version: policy_version.to_owned(),
            boundary: ReadBoundary {
                watermark,
                snapshot_version,
                page_complete,
                expected_count: boundary_expected,
                observed_count: confirmed_count,
                as_of_date: cutoff_date,
            },
            state,
            count: u64::from(open_count),
            case_ref: Some(POSTING_BATCH_ROUTE.to_owned()),
            assignee_role: role,
            details_redacted: false,
        },
        exceptions,
        transitions,
        confirmed_group_count: confirmed_count,
        expected_group_count,
    }
}
