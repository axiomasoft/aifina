//! Paged external exchange receipt readiness contract (`J04g`).
//!
//! Decouples `aifina-ledger` from `aifina-api` / `aifina-store-sqlite` while mirroring the live
//! `edo.deliveries` (`jobId`, `deliveryKey`, `state`, `deliveryConfirmed`, `envelopeState`,
//! `lastExchangeAt`) and `edo.history` (`effectiveState`, `requiresReconciliation`) contracts
//! (`B63a`/`B63b`). Tracks the last delivery stage and receipt age, reconciles unknown outcomes
//! strictly by original `delivery_key` without resending, and turns a subsequent operator
//! refusal into a distinct blocking finding with the same dispatch count.

use std::collections::BTreeSet;

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

use super::{
    ExceptionStatus, ProviderReadinessSnapshot, ProviderState, ReadBoundary, ReadinessException,
    ReadinessProviderKind,
};
use crate::domain::month_close::precheck::PrecheckSeverity;

/// Canonical read-only view route for external exchange history and receipts.
pub const EXTERNAL_EXCHANGE_ROUTE: &str = "edo.history";
/// Default safety cap against non-terminating cursor loops.
pub const DEFAULT_MAX_EXCHANGE_PAGES: usize = 64;

/// Safe next transition exposed for an external exchange exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExchangeTransition {
    /// Re-read status using the original `delivery_key` without resending content.
    ReconcileByOriginalKey,
    /// Inspect the distinct operator refusal or discrepancy recorded for this key.
    InspectOperatorRefusal,
    /// Reconcile conflicting equal-rank or unknown operator event states.
    ReconcileAmbiguousOrder,
    /// Refresh delivery status because the receipt is pending or older than policy allows.
    RefreshExchangeStatus,
    /// Confirmed fresh operator receipt with no open obstacles.
    None,
}

impl ExchangeTransition {
    /// Stable uppercase transition token for diagnostic notes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReconcileByOriginalKey => "RECONCILE_BY_ORIGINAL_KEY",
            Self::InspectOperatorRefusal => "INSPECT_OPERATOR_REFUSAL",
            Self::ReconcileAmbiguousOrder => "RECONCILE_AMBIGUOUS_ORDER",
            Self::RefreshExchangeStatus => "REFRESH_EXCHANGE_STATUS",
            Self::None => "NONE",
        }
    }
}

/// Last observed delivery and operator receipt stage for one exchange key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExchangeDeliveryStage {
    /// Queued locally or awaiting operator confirmation (`deliveryConfirmed = false`).
    Queued {
        /// Durable delivery job identifier.
        job_id: String,
        /// Whether operator delivery has been confirmed (always `false` while queued).
        delivery_confirmed: bool,
    },
    /// Response was lost after dispatch; reconcile by original `delivery_key` without resend.
    UnknownOutcome {
        /// Durable delivery job identifier.
        job_id: String,
        /// Last known successful exchange timestamp (UTC epoch ms), if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_exchange_at_ms: Option<i64>,
    },
    /// Operator confirmed acceptance/delivery with a durable receipt.
    Accepted {
        /// Operator receipt identifier.
        receipt_id: String,
        /// UTC epoch milliseconds when the acceptance receipt was recorded.
        confirmed_at_ms: i64,
    },
    /// Distinct operator refusal, rejection, discrepancy, or annulment.
    ///
    /// Replaces `UnknownOutcome` on subsequent read without triggering a new dispatch.
    Refused {
        /// Operator refusal receipt identifier.
        receipt_id: String,
        /// Machine-readable operator refusal or discrepancy code.
        reason_code: String,
        /// UTC epoch milliseconds when the refusal was recorded.
        recorded_at_ms: i64,
    },
    /// History reported equal-rank conflicting outcomes or an unknown state.
    AmbiguousOrder {
        /// Distinct observed state tokens requiring explicit reconciliation.
        observed_states: Vec<String>,
    },
}

impl ExchangeDeliveryStage {
    /// Stable uppercase stage token for structured diagnostic notes.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Queued { .. } => "QUEUED",
            Self::UnknownOutcome { .. } => "UNKNOWN_OUTCOME",
            Self::Accepted { .. } => "ACCEPTED",
            Self::Refused { .. } => "REFUSED",
            Self::AmbiguousOrder { .. } => "AMBIGUOUS_ORDER",
        }
    }
}

/// One scoped external exchange delivery/receipt record returned by a reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExchangeReceiptRecord {
    /// Original idempotency / delivery key used for dedup and reconciliation.
    pub delivery_key: String,
    /// Envelope identifier (`doc_...`).
    pub envelope_id: String,
    /// Linked primary document identifier, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    /// Opaque exchange operator code.
    pub operator_code: String,
    /// Last observed delivery / receipt stage.
    pub delivery_stage: ExchangeDeliveryStage,
    /// Last successful exchange timestamp reported for the mailbox (UTC epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exchange_at_ms: Option<i64>,
    /// Whether the adapter permits re-sending (must be `false` for unknown/queued/refused keys).
    pub resend_allowed: bool,
    /// Observed dispatch count for this `delivery_key` (duplicate send if `> 1`).
    pub send_count: u64,
    /// Read-only case link for inspecting the envelope, delivery, and history.
    pub case_ref: String,
    /// Role responsible for clearing an obstacle in this record.
    pub assignee_role: String,
    /// Safe transition available to the caller.
    pub available_transition: ExchangeTransition,
}

impl ExchangeReceiptRecord {
    /// Returns the age in whole seconds relative to `evaluated_at_ms` using the most relevant
    /// receipt or exchange timestamp (`None` if no timestamp is known).
    #[must_use]
    pub fn age_secs(&self, evaluated_at_ms: i64) -> Option<i64> {
        let ts = match &self.delivery_stage {
            ExchangeDeliveryStage::Accepted {
                confirmed_at_ms, ..
            } => Some(*confirmed_at_ms),
            ExchangeDeliveryStage::Refused { recorded_at_ms, .. } => Some(*recorded_at_ms),
            ExchangeDeliveryStage::UnknownOutcome {
                last_exchange_at_ms,
                ..
            } => (*last_exchange_at_ms).or(self.last_exchange_at_ms),
            ExchangeDeliveryStage::Queued { .. } | ExchangeDeliveryStage::AmbiguousOrder { .. } => {
                self.last_exchange_at_ms
            }
        };
        ts.map(|t| evaluated_at_ms.saturating_sub(t).max(0) / 1000)
    }

    fn note(&self, evaluated_at_ms: i64, extra: &str) -> String {
        let age = self
            .age_secs(evaluated_at_ms)
            .map_or_else(|| "unknown".to_owned(), |s| s.to_string());
        let last_ex = self
            .last_exchange_at_ms
            .map_or_else(|| "never".to_owned(), |t| t.to_string());
        format!(
            "stage={};key={};envelopeId={};sendCount={};ageSecs={age};lastExchangeAtMs={last_ex};resendAllowed={};transition={}{extra}",
            self.delivery_stage.label(),
            self.delivery_key,
            self.envelope_id,
            self.send_count,
            self.resend_allowed,
            self.available_transition.as_str(),
        )
    }
}

/// One page returned by an external exchange receipt reader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExchangeReceiptPage {
    /// Delivery/receipt records on this page.
    pub items: Vec<ExchangeReceiptRecord>,
    /// Next pagination cursor (`None` on final page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Monotonic watermark reported for this read.
    pub watermark: String,
    /// Immutable snapshot version identifier.
    pub snapshot_version: String,
    /// Expected total unique delivery keys across all pages, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_total: Option<u64>,
    /// Civil cutoff date (`YYYY-MM-DD`).
    pub as_of_date: String,
}

/// Neutral read-only port exposing paged external exchange delivery/receipt records.
pub trait ExternalExchangePort {
    /// Reads one page for `(org_id, book_code, posting_period, policy_version)`.
    fn read_exchange_page(
        &self,
        org_id: &str,
        book_code: &str,
        posting_period: &str,
        policy_version: &str,
        cursor: Option<&str>,
    ) -> Result<ExchangeReceiptPage, ProblemDetails>;
}

/// Output snapshot and exceptions from evaluating external exchange readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExchangeReadinessResult {
    /// Provider snapshot for `MonthCloseReadinessV2`.
    pub snapshot: ProviderReadinessSnapshot,
    /// Blocking exceptions for unknown outcomes, refusals, stale/pending receipts, or gaps.
    pub exceptions: Vec<ReadinessException>,
}

fn unavailable_result(
    policy_version: &str,
    as_of_date: &str,
    state: ProviderState,
    code: &str,
    note: String,
) -> ExchangeReadinessResult {
    let role = ReadinessProviderKind::ExternalExchange
        .default_assignee_role()
        .to_owned();
    let details_redacted = matches!(state, ProviderState::Forbidden { .. });
    ExchangeReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::ExternalExchange,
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
            case_ref: (!details_redacted).then(|| EXTERNAL_EXCHANGE_ROUTE.to_owned()),
            assignee_role: role.clone(),
            details_redacted,
        },
        exceptions: vec![ReadinessException {
            exception_id: format!("exchange-{code}"),
            provider: ReadinessProviderKind::ExternalExchange,
            severity: PrecheckSeverity::Blocking,
            code: code.to_owned(),
            object_ref: EXTERNAL_EXCHANGE_ROUTE.to_owned(),
            assignee_role: role,
            case_ref: (!details_redacted).then(|| EXTERNAL_EXCHANGE_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: if details_redacted { None } else { Some(note) },
        }],
    }
}

fn push_exc(
    out: &mut Vec<ReadinessException>,
    rec: &ExchangeReceiptRecord,
    id_prefix: &str,
    code: &str,
    note: String,
) {
    out.push(ReadinessException {
        exception_id: format!("exchange-{id_prefix}-{}", rec.delivery_key),
        provider: ReadinessProviderKind::ExternalExchange,
        severity: PrecheckSeverity::Blocking,
        code: code.to_owned(),
        object_ref: rec.delivery_key.clone(),
        assignee_role: rec.assignee_role.clone(),
        case_ref: Some(rec.case_ref.clone()),
        finding_ref: None,
        status: ExceptionStatus::Open,
        resolution_note: Some(note),
    });
}

fn check_record(
    rec: &ExchangeReceiptRecord,
    evaluated_at_ms: i64,
    max_receipt_age_secs: i64,
    out: &mut Vec<ReadinessException>,
) -> Option<String> {
    if rec.send_count > 1 {
        push_exc(
            out,
            rec,
            "duplicate-send",
            "EXCHANGE_DUPLICATE_SEND",
            rec.note(evaluated_at_ms, ";reason=multiple_dispatches"),
        );
    }
    match &rec.delivery_stage {
        ExchangeDeliveryStage::Queued {
            job_id,
            delivery_confirmed,
        } => {
            push_exc(
                out,
                rec,
                "pending",
                "EXCHANGE_DELIVERY_PENDING",
                rec.note(
                    evaluated_at_ms,
                    &format!(";jobId={job_id};deliveryConfirmed={delivery_confirmed}"),
                ),
            );
            None
        }
        ExchangeDeliveryStage::UnknownOutcome { job_id, .. } => {
            push_exc(
                out,
                rec,
                "unknown",
                "EXCHANGE_OUTCOME_UNKNOWN",
                rec.note(
                    evaluated_at_ms,
                    &format!(";jobId={job_id};reconcileByKey=true"),
                ),
            );
            Some(rec.delivery_key.clone())
        }
        ExchangeDeliveryStage::Refused {
            receipt_id,
            reason_code,
            ..
        } => {
            push_exc(
                out,
                rec,
                "refused",
                "EXCHANGE_OPERATOR_REFUSED",
                rec.note(
                    evaluated_at_ms,
                    &format!(";receiptId={receipt_id};reasonCode={reason_code}"),
                ),
            );
            None
        }
        ExchangeDeliveryStage::AmbiguousOrder { observed_states } => {
            let states = observed_states.join(",");
            push_exc(
                out,
                rec,
                "ambiguous",
                "EXCHANGE_AMBIGUOUS_ORDER",
                rec.note(
                    evaluated_at_ms,
                    &format!(";observedStates={states};requiresReconciliation=true"),
                ),
            );
            None
        }
        ExchangeDeliveryStage::Accepted {
            receipt_id,
            confirmed_at_ms,
        } => {
            if receipt_id.trim().is_empty() {
                push_exc(
                    out,
                    rec,
                    "invalid-receipt",
                    "EXCHANGE_RECEIPT_INVALID",
                    rec.note(evaluated_at_ms, ";reason=empty_receipt_id"),
                );
                return None;
            }
            let age_secs = evaluated_at_ms.saturating_sub(*confirmed_at_ms).max(0) / 1000;
            if max_receipt_age_secs >= 0 && age_secs > max_receipt_age_secs {
                push_exc(
                    out,
                    rec,
                    "stale",
                    "EXCHANGE_RECEIPT_STALE",
                    rec.note(
                        evaluated_at_ms,
                        &format!(";receiptId={receipt_id};maxAgeSecs={max_receipt_age_secs}"),
                    ),
                );
            }
            None
        }
    }
}

/// Evaluates all pages of external exchange delivery/receipt records without mutating sources.
///
/// Deduplicates by `delivery_key`, checks receipt freshness against explicit
/// `max_receipt_age_secs`, keeps unknown outcomes and operator refusals distinct, and leaves
/// disconnected or incomplete mandatory reads blocking (never `ConfirmedZero`).
#[expect(
    clippy::too_many_arguments,
    reason = "explicit read scope, freshness cutoff, and page safety limit without hidden defaults"
)]
pub fn evaluate_exchange_readiness(
    port: Option<&dyn ExternalExchangePort>,
    org_id: &str,
    book_code: &str,
    posting_period: &str,
    policy_version: &str,
    as_of_date: &str,
    evaluated_at_ms: i64,
    max_receipt_age_secs: i64,
    max_pages: usize,
) -> ExchangeReadinessResult {
    let Some(port) = port else {
        return unavailable_result(
            policy_version,
            as_of_date,
            ProviderState::Unavailable {
                reason_code: "exchange_adapter_disconnected".to_owned(),
            },
            "EXCHANGE_ADAPTER_DISCONNECTED",
            "External exchange adapter is not attached; missing receipts cannot equal zero"
                .to_owned(),
        );
    };

    let role = ReadinessProviderKind::ExternalExchange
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
        let page = match port.read_exchange_page(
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
                        "EXCHANGE_READ_ERROR",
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
                        "EXCHANGE_READ_ERROR",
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
            if seen_keys.insert(rec.delivery_key.clone()) {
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
            gap_note = Some(format!(
                "observed {observed} deliveries below expected total"
            ));
        }
    }

    let mut exceptions = Vec::new();
    let mut single_unknown_key = None;
    let mut unknown_count = 0_usize;
    for rec in &items {
        if let Some(key) = check_record(rec, evaluated_at_ms, max_receipt_age_secs, &mut exceptions)
        {
            unknown_count += 1;
            if unknown_count == 1 {
                single_unknown_key = Some(key);
            }
        }
    }

    let open_count = u32::try_from(exceptions.len()).unwrap_or(u32::MAX);
    let state = if !page_complete {
        exceptions.push(ReadinessException {
            exception_id: "exchange-incomplete-page".to_owned(),
            provider: ReadinessProviderKind::ExternalExchange,
            severity: PrecheckSeverity::Blocking,
            code: "EXCHANGE_PAGE_INCOMPLETE".to_owned(),
            object_ref: EXTERNAL_EXCHANGE_ROUTE.to_owned(),
            assignee_role: role.clone(),
            case_ref: Some(EXTERNAL_EXCHANGE_ROUTE.to_owned()),
            finding_ref: None,
            status: ExceptionStatus::Open,
            resolution_note: gap_note,
        });
        ProviderState::IncompletePage {
            observed_count: observed,
            expected_count: expected_total,
        }
    } else if unknown_count >= 1
        && let Some(source_key) = single_unknown_key
    {
        ProviderState::UnknownOutcome { source_key }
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

    ExchangeReadinessResult {
        snapshot: ProviderReadinessSnapshot {
            provider: ReadinessProviderKind::ExternalExchange,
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
            case_ref: Some(EXTERNAL_EXCHANGE_ROUTE.to_owned()),
            assignee_role: role,
            details_redacted: false,
        },
        exceptions,
    }
}
