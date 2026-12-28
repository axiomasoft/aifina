//! Paged expected shift handover readiness contract (`J04d`).
//!
//! Collects the verifiable list of missing expected points and undelivered part keys per seller
//! and business day without depending on external operational crates. Deduplicates delivered
//! points and part keys so a repeated delivery for one point NEVER masks a missing point or part.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use super::{
    ExceptionStatus, ProviderReadinessSnapshot, ProviderState, ReadBoundary, ReadinessException,
    ReadinessProviderKind,
};
use crate::domain::month_close::precheck::PrecheckSeverity;

/// Canonical read-only route for expected shift handover cases.
pub const SHIFT_HANDOVER_ROUTE: &str = "shifts.handover.expected";
/// Default safety cap against non-terminating cursor loops.
pub const DEFAULT_MAX_SHIFT_PAGES: usize = 64;

/// Unique key identifying an expected shift point for one seller and business day.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShiftPointKey {
    /// Seller identifier (opaque, product-agnostic).
    pub seller_id: String,
    /// Civil business date (`YYYY-MM-DD`).
    pub business_date: String,
    /// Operational point or shift identifier within the seller and day.
    pub point_id: String,
}

impl ShiftPointKey {
    /// Canonical object reference string `seller:date:point`.
    #[must_use]
    pub fn object_ref(&self) -> String {
        format!(
            "{}:{}:{}",
            self.seller_id, self.business_date, self.point_id
        )
    }
}

/// Safe next transition exposed for an expected shift exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ShiftTransition {
    /// Request or retry delivery of missing shift part(s) using the original source key.
    DeliverMissingPart,
    /// Open shift handover case to investigate the missing point or source outage.
    OpenShiftCase,
    /// Review repeated delivery keys without masking other missing points.
    ReconcileDuplicate,
    /// Point and all expected parts are confirmed delivered.
    None,
}

impl ShiftTransition {
    /// Canonical wire label for this shift transition.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeliverMissingPart => "DELIVER_MISSING_PART",
            Self::OpenShiftCase => "OPEN_SHIFT_CASE",
            Self::ReconcileDuplicate => "RECONCILE_DUPLICATE",
            Self::None => "NONE",
        }
    }
}

fn resolve_transition(explicit: ShiftTransition, fallback: ShiftTransition) -> ShiftTransition {
    match explicit {
        ShiftTransition::None => fallback,
        other => other,
    }
}

/// Expected shift point definition included in the slice manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpectedShiftPoint {
    /// Unique `(seller_id, business_date, point_id)` key.
    pub key: ShiftPointKey,
    /// Part keys expected for this point (empty means the point record itself must be present).
    #[serde(default)]
    pub expected_part_keys: Vec<String>,
    /// Original idempotency/reconciliation key within caller scope.
    pub source_key: String,
    /// Link to the shift handover case.
    pub case_ref: String,
    /// Role responsible for delivering this point.
    pub assignee_role: String,
    /// Optional explicit transition when this expected point is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_transition: Option<ShiftTransition>,
}

/// Delivered shift point record observed within a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveredShiftRecord {
    /// Unique `(seller_id, business_date, point_id)` key.
    pub key: ShiftPointKey,
    /// Delivered part keys reported by this record (duplicates are deduplicated per point).
    #[serde(default)]
    pub delivered_part_keys: Vec<String>,
    /// Original source key for read-only reconciliation.
    pub source_key: String,
    /// Link to the shift handover case.
    pub case_ref: String,
    /// Role responsible for this shift point.
    pub assignee_role: String,
    /// Safe transition available to the operator.
    pub available_transition: ShiftTransition,
}

/// One page returned by an expected shift handover reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShiftHandoverPage {
    /// Expected points manifest entries visible on this page.
    #[serde(default)]
    pub expected_points: Vec<ExpectedShiftPoint>,
    /// Delivered shift point records on this page (may contain repeats across or within pages).
    pub items: Vec<DeliveredShiftRecord>,
    /// Next pagination cursor (`None` when this is the final page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Monotonic watermark reported for this read.
    pub watermark: String,
    /// Immutable snapshot version identifier.
    pub snapshot_version: String,
    /// Expected total unique points across all pages, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_total: Option<u64>,
    /// Civil cutoff date (`YYYY-MM-DD`).
    pub as_of_date: String,
}

/// Neutral read-only port exposing paged expected shift handovers.
pub trait ShiftHandoverPort {
    /// Reads one page for `(org_id, book_code, posting_period, policy_version)`.
    fn read_shift_page(
        &self,
        org_id: &str,
        book_code: &str,
        posting_period: &str,
        policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<ShiftHandoverPage, ProblemDetails>;
}

/// Output snapshot, exceptions, and duplicate keys from evaluating expected shift readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShiftReadinessResult {
    /// Provider snapshot for `MonthCloseReadinessV2`.
    pub snapshot: ProviderReadinessSnapshot,
    /// Blocking exceptions for missing points, missing parts, gaps, or source unavailability.
    pub exceptions: Vec<ReadinessException>,
    /// Available operator transition keyed by `exception_id`.
    pub transitions: BTreeMap<String, ShiftTransition>,
    /// Object references for which duplicate delivery records were observed (deduplicated).
    pub duplicate_deliveries: Vec<String>,
}

fn unavailable_result(
    policy_version: &str,
    as_of_date: &str,
    state: ProviderState,
    code: &str,
    note: String,
) -> ShiftReadinessResult {
    let role = ReadinessProviderKind::ShiftHandover
        .default_assignee_role()
        .to_owned();
    let details_redacted = matches!(state, ProviderState::Forbidden { .. });
    let exception_id = format!("shift-{code}");
    let mut transitions = BTreeMap::new();
    let resolution_note = if details_redacted {
        None
    } else {
        let transition = ShiftTransition::OpenShiftCase;
        transitions.insert(exception_id.clone(), transition);
        Some(format!("{note} [transition={}]", transition.as_str()))
    };
    ShiftReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::ShiftHandover,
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
            case_ref: (!details_redacted).then(|| SHIFT_HANDOVER_ROUTE.to_owned()),
            assignee_role: role.clone(),
            details_redacted,
        },
        exceptions: vec![ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::ShiftHandover,
            severity: PrecheckSeverity::Blocking,
            code: code.to_owned(),
            object_ref: SHIFT_HANDOVER_ROUTE.to_owned(),
            assignee_role: role,
            case_ref: (!details_redacted).then(|| SHIFT_HANDOVER_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note,
        }],
        transitions,
        duplicate_deliveries: Vec::new(),
    }
}

/// Aggregated delivery state for one unique shift point key.
struct ObservedShiftState {
    parts: BTreeSet<String>,
    delivery_count: u64,
    source_key: String,
    case_ref: String,
    assignee_role: String,
    available_transition: ShiftTransition,
}

fn check_expected_points(
    expected: &BTreeMap<ShiftPointKey, ExpectedShiftPoint>,
    observed: &BTreeMap<ShiftPointKey, ObservedShiftState>,
    out: &mut Vec<ReadinessException>,
    transitions: &mut BTreeMap<String, ShiftTransition>,
) {
    for (key, exp) in expected {
        let obj_ref = key.object_ref();
        match observed.get(key) {
            None => {
                let transition = resolve_transition(
                    exp.available_transition.unwrap_or(ShiftTransition::None),
                    ShiftTransition::OpenShiftCase,
                );
                let exception_id = format!("shift-missing-{obj_ref}");
                transitions.insert(exception_id.clone(), transition);
                let missing_parts: Vec<&str> =
                    exp.expected_part_keys.iter().map(String::as_str).collect();
                let note = if missing_parts.is_empty() {
                    format!(
                        "expected shift point missing (sourceKey={}) [transition={}]",
                        exp.source_key,
                        transition.as_str()
                    )
                } else {
                    format!(
                        "expected shift point missing; undelivered parts [{}] (sourceKey={}) [transition={}]",
                        missing_parts.join(","),
                        exp.source_key,
                        transition.as_str()
                    )
                };
                out.push(ReadinessException {
                    exception_id,
                    provider: ReadinessProviderKind::ShiftHandover,
                    severity: PrecheckSeverity::Blocking,
                    code: "SHIFT_POINT_MISSING".to_owned(),
                    object_ref: obj_ref,
                    assignee_role: exp.assignee_role.clone(),
                    case_ref: Some(exp.case_ref.clone()),
                    finding_ref: None,
                    status: ExceptionStatus::Open,
                    resolution_note: Some(note),
                });
            }
            Some(obs) => {
                let missing_parts: Vec<&str> = exp
                    .expected_part_keys
                    .iter()
                    .filter(|p| !obs.parts.contains(p.as_str()))
                    .map(String::as_str)
                    .collect();
                if !missing_parts.is_empty() {
                    let exp_fallback = resolve_transition(
                        exp.available_transition.unwrap_or(ShiftTransition::None),
                        ShiftTransition::DeliverMissingPart,
                    );
                    let transition = resolve_transition(obs.available_transition, exp_fallback);
                    let exception_id = format!("shift-part-missing-{obj_ref}");
                    transitions.insert(exception_id.clone(), transition);
                    let dup_suffix = if obs.delivery_count > 1 {
                        format!("; {} duplicate deliveries ignored", obs.delivery_count - 1)
                    } else {
                        String::new()
                    };
                    out.push(ReadinessException {
                        exception_id,
                        provider: ReadinessProviderKind::ShiftHandover,
                        severity: PrecheckSeverity::Blocking,
                        code: "SHIFT_PART_MISSING".to_owned(),
                        object_ref: obj_ref,
                        assignee_role: obs.assignee_role.clone(),
                        case_ref: Some(obs.case_ref.clone()),
                        finding_ref: None,
                        status: ExceptionStatus::Open,
                        resolution_note: Some(format!(
                            "missing part keys [{}] (sourceKey={}){dup_suffix} [transition={}]",
                            missing_parts.join(","),
                            obs.source_key,
                            transition.as_str()
                        )),
                    });
                }
            }
        }
    }
}

/// Evaluates all pages of expected shift handovers without mutating sources.
///
/// Deduplicates delivered points by `(seller_id, business_date, point_id)` and part keys per
/// point so a repeat of one point/part never conceals a gap in another point/part.
pub fn evaluate_shift_readiness(
    port: Option<&dyn ShiftHandoverPort>,
    org_id: &str,
    book_code: &str,
    posting_period: &str,
    policy_version: &str,
    as_of_date: &str,
    max_pages: usize,
) -> ShiftReadinessResult {
    let Some(port) = port else {
        return unavailable_result(
            policy_version,
            as_of_date,
            ProviderState::Unavailable {
                reason_code: "shift_adapter_disconnected".to_owned(),
            },
            "SHIFT_ADAPTER_DISCONNECTED",
            "Shift handover adapter is not attached; missing shifts cannot equal zero".to_owned(),
        );
    };

    let role = ReadinessProviderKind::ShiftHandover
        .default_assignee_role()
        .to_owned();
    let mut cursor: Option<String> = None;
    let mut seen_cursors = BTreeSet::new();
    let mut expected_map: BTreeMap<ShiftPointKey, ExpectedShiftPoint> = BTreeMap::new();
    let mut observed_map: BTreeMap<ShiftPointKey, ObservedShiftState> = BTreeMap::new();
    let mut watermark = String::new();
    let mut snapshot_version = String::new();
    let mut expected_total: Option<u64> = None;
    let mut page_complete = true;
    let mut cutoff_date = as_of_date.to_owned();
    let mut gap_note: Option<String> = None;

    for _ in 0..max_pages.max(1) {
        let page = match port.read_shift_page(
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
                        "SHIFT_HANDOVER_ERROR",
                        err.detail,
                    );
                }
                if expected_map.is_empty() && observed_map.is_empty() && cursor.is_none() {
                    return unavailable_result(
                        policy_version,
                        as_of_date,
                        ProviderState::Unavailable {
                            reason_code: err.code.clone(),
                        },
                        "SHIFT_HANDOVER_ERROR",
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
        for exp in page.expected_points {
            expected_map
                .entry(exp.key.clone())
                .and_modify(|existing| {
                    for part in &exp.expected_part_keys {
                        if !existing.expected_part_keys.contains(part) {
                            existing.expected_part_keys.push(part.clone());
                        }
                    }
                    if existing.available_transition.is_none() {
                        existing.available_transition = exp.available_transition;
                    }
                })
                .or_insert(exp);
        }
        for rec in page.items {
            let entry = observed_map
                .entry(rec.key)
                .or_insert_with(|| ObservedShiftState {
                    parts: BTreeSet::new(),
                    delivery_count: 0,
                    source_key: rec.source_key,
                    case_ref: rec.case_ref,
                    assignee_role: rec.assignee_role,
                    available_transition: rec.available_transition,
                });
            if entry.available_transition == ShiftTransition::None
                && rec.available_transition != ShiftTransition::None
            {
                entry.available_transition = rec.available_transition;
            }
            entry.delivery_count += 1;
            for part in rec.delivered_part_keys {
                entry.parts.insert(part);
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

    let manifest_len = u64::try_from(expected_map.len()).unwrap_or(u64::MAX);
    let expected_count_effective = match expected_total {
        Some(exp) => Some(exp.max(manifest_len)),
        None if manifest_len > 0 => Some(manifest_len),
        None => None,
    };
    let observed_unique = u64::try_from(observed_map.len()).unwrap_or(u64::MAX);
    let covered_count = if expected_map.is_empty() {
        observed_unique
    } else {
        manifest_len
    };
    if expected_total.is_some_and(|exp| covered_count < exp) && page_complete {
        page_complete = false;
        gap_note = Some(format!(
            "observed {covered_count} shift points below expected total"
        ));
    }

    let mut exceptions = Vec::new();
    let mut transitions = BTreeMap::new();
    check_expected_points(
        &expected_map,
        &observed_map,
        &mut exceptions,
        &mut transitions,
    );

    let duplicate_deliveries: Vec<String> = observed_map
        .iter()
        .filter(|(_, obs)| obs.delivery_count > 1)
        .map(|(k, _)| k.object_ref())
        .collect();

    let open_count = u32::try_from(exceptions.len()).unwrap_or(u32::MAX);
    let state = if !page_complete {
        let transition = ShiftTransition::OpenShiftCase;
        let exception_id = "shift-incomplete-page".to_owned();
        transitions.insert(exception_id.clone(), transition);
        let note = gap_note
            .map(|g| format!("{g} [transition={}]", transition.as_str()))
            .or_else(|| Some(format!("[transition={}]", transition.as_str())));
        exceptions.push(ReadinessException {
            exception_id,
            provider: ReadinessProviderKind::ShiftHandover,
            severity: PrecheckSeverity::Blocking,
            code: "SHIFT_PAGE_INCOMPLETE".to_owned(),
            object_ref: SHIFT_HANDOVER_ROUTE.to_owned(),
            assignee_role: role.clone(),
            case_ref: Some(SHIFT_HANDOVER_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: note,
        });
        ProviderState::IncompletePage {
            observed_count: observed_unique,
            expected_count: expected_count_effective,
        }
    } else if open_count > 0 {
        ProviderState::HasFindings {
            blocking_count: open_count,
            warning_count: 0,
        }
    } else if observed_unique == 0 && expected_map.is_empty() {
        ProviderState::ConfirmedZero
    } else {
        ProviderState::Clear
    };

    ShiftReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::ShiftHandover,
            required: true,
            policy_version: policy_version.to_owned(),
            boundary: ReadBoundary {
                watermark,
                snapshot_version,
                page_complete,
                expected_count: expected_count_effective,
                observed_count: observed_unique,
                as_of_date: cutoff_date,
            },
            state,
            count: u64::from(open_count),
            case_ref: Some(SHIFT_HANDOVER_ROUTE.to_owned()),
            assignee_role: role,
            details_redacted: false,
        },
        exceptions,
        transitions,
        duplicate_deliveries,
    }
}
