//! Pure state machine for primary-document draft review handoff and return-with-reason (`Z220`).
//!
//! Tracks a single active revision per case key (`P`), preserves prior return reasons and both
//! submission/return dates, rejects stale late responses (`v1` after `v2`), forbids self-review
//! by the draft author, rejects posting receipts as handoff acknowledgements, and never posts
//! the underlying `DRAFT` document.

use aifina_core::{DocumentId, OrgId, ProblemDetails, WireMoney};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Submit or revise a primary-document draft for reviewer inspection.
pub const SUBMIT: &str = "docs.handoff.submit";
/// Return a specific draft line with a mandatory reason for revision.
pub const RETURN: &str = "docs.handoff.return";
/// Read current or historical handoff revision state without mutating it.
pub const GET: &str = "docs.handoff.get";
/// Canonical receipt kind confirming reviewer handoff receipt (never a posting receipt).
pub const HANDOFF_ACK: &str = "HANDOFF_ACK";

fn invalid(code: &str, msg: impl Into<String>, status: u16) -> ProblemDetails {
    ProblemDetails::from_code(code, msg.into())
        .with_status(status)
        .with_retryable(false)
}

/// Lifecycle status of a draft handoff case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HandoffStatus {
    /// Submitted to the reviewer and awaiting decision.
    Submitted,
    /// Returned to the author with a line-level reason for revision.
    Returned,
}

/// Recorded reviewer return for a specific draft revision and line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReturnEvent {
    /// Revision returned by the reviewer.
    pub revision: i64,
    /// Document line number that requires correction.
    pub line_no: u32,
    /// Mandatory reviewer reason for returning the line.
    pub reason: String,
    /// Actor ID of the independent reviewer.
    pub returned_by: String,
    /// Date/timestamp when the revision was returned.
    pub returned_at: String,
}

/// Immutable snapshot of a submitted draft revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionSnapshot {
    /// Monotonic draft revision number (`1`, `2`, ...).
    pub revision: i64,
    /// Actor ID of the author who submitted this revision.
    pub submitted_by: String,
    /// Date/timestamp when this revision was submitted.
    pub submitted_at: String,
    /// Delivery/attempt key for idempotent replay checks.
    pub delivery_key: String,
    /// Document total in canonical minor-unit wire format.
    pub total: WireMoney,
    /// Warehouse reference per line number (`"1"`, `"2"`, ...).
    pub line_warehouses: BTreeMap<String, String>,
}

/// Persisted handoff record stored inside `doc_header.ext["reviewHandoff"]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftHandoffState {
    /// Case/handoff correlation key (e.g. `P`).
    pub case_key: String,
    /// Owning organization ID.
    pub org_id: OrgId,
    /// Target `DRAFT` document ID.
    pub doc_id: DocumentId,
    /// Author actor ID (cannot self-return as reviewer).
    pub author_id: String,
    /// Last reviewer actor ID, if returned.
    pub reviewer_id: Option<String>,
    /// Intended reviewer role key.
    pub recipient_role: String,
    /// Current total in canonical minor-unit wire format.
    pub total: WireMoney,
    /// Current authoritative revision (`v2` supersedes `v1`).
    pub current_revision: i64,
    /// Current handoff lifecycle status.
    pub status: HandoffStatus,
    /// Current warehouse reference per line number.
    pub line_warehouses: BTreeMap<String, String>,
    /// Submission date/timestamp for the current revision.
    pub submitted_at: String,
    /// Receipt kind confirming handoff (`HANDOFF_ACK` only).
    pub last_receipt_kind: String,
    /// All return events preserved across revisions.
    pub returned_events: Vec<ReturnEvent>,
    /// Immutable submission history across revisions.
    pub history: Vec<RevisionSnapshot>,
}

/// Input payload for submitting or revising a draft handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitRequest {
    /// Case/handoff key (e.g. `P`).
    pub case_key: String,
    /// Monotonic draft revision (`1`, `2`, ...).
    pub revision: i64,
    /// Recipient reviewer role (defaults to `chief_accountant`).
    #[serde(default = "default_recipient_role")]
    pub recipient_role: String,
    /// Document total in canonical minor-unit wire format.
    pub total: WireMoney,
    /// Warehouse reference per line number.
    pub line_warehouses: BTreeMap<String, String>,
    /// Date/timestamp of submission.
    pub submitted_at: String,
    /// Idempotent delivery key for this revision attempt.
    pub delivery_key: String,
    /// Receipt kind supplied by caller; only `HANDOFF_ACK` is valid.
    #[serde(default = "default_receipt_kind")]
    pub receipt_kind: String,
}

fn default_recipient_role() -> String {
    "chief_accountant".to_owned()
}

fn default_receipt_kind() -> String {
    HANDOFF_ACK.to_owned()
}

/// Input payload for returning a draft revision line with a reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReturnRequest {
    /// Expected current revision (`CAS`).
    pub expected_revision: i64,
    /// Line number to return (e.g. `2`).
    pub line_no: u32,
    /// Mandatory reviewer reason.
    pub reason: String,
    /// Date/timestamp of return.
    pub returned_at: String,
}

/// Reject posting receipts or unknown acknowledgement kinds as handoff confirmation.
pub fn verify_receipt_kind(kind: &str) -> Result<(), ProblemDetails> {
    if kind != HANDOFF_ACK {
        return Err(invalid(
            "aifina.docs.handoff_wrong_receipt_kind",
            format!("Expected {HANDOFF_ACK}, got `{kind}`; posting receipt cannot confirm handoff"),
            422,
        ));
    }
    Ok(())
}

fn validate_non_empty(val: &str, field: &str) -> Result<String, ProblemDetails> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Err(invalid(
            "aifina.validation.invalid_payload",
            format!("{field} must not be empty"),
            422,
        ));
    }
    Ok(trimmed.to_owned())
}

impl DraftHandoffState {
    /// Apply a submit or revision transition, returning `(state, replayed)`.
    ///
    /// - Late older revision (`req.revision < current_revision`) returns `409`.
    /// - Exact replay of `current_revision` returns `(self, true)` with zero new effects.
    /// - Conflicting payload at `current_revision` returns `409`.
    /// - Newer revision preserves prior `returned_events` and both dates.
    pub fn apply_submit(
        existing: Option<Self>,
        org_id: OrgId,
        doc_id: DocumentId,
        actor_id: &str,
        req: SubmitRequest,
    ) -> Result<(Self, bool), ProblemDetails> {
        verify_receipt_kind(&req.receipt_kind)?;
        let case_key = validate_non_empty(&req.case_key, "caseKey")?;
        let recipient_role = validate_non_empty(&req.recipient_role, "recipientRole")?;
        let submitted_at = validate_non_empty(&req.submitted_at, "submittedAt")?;
        let delivery_key = validate_non_empty(&req.delivery_key, "deliveryKey")?;
        let author = validate_non_empty(actor_id, "actorId")?;
        if req.revision <= 0 {
            return Err(invalid(
                "aifina.validation.invalid_payload",
                "revision must be positive",
                422,
            ));
        }
        if req.total.minor < 0 {
            return Err(invalid(
                "aifina.validation.invalid_payload",
                "total must be non-negative",
                422,
            ));
        }
        if req.line_warehouses.is_empty() {
            return Err(invalid(
                "aifina.validation.invalid_payload",
                "lineWarehouses must not be empty",
                422,
            ));
        }
        let snapshot = RevisionSnapshot {
            revision: req.revision,
            submitted_by: author.clone(),
            submitted_at: submitted_at.clone(),
            delivery_key,
            total: req.total,
            line_warehouses: req.line_warehouses.clone(),
        };

        let Some(mut state) = existing else {
            return Ok((
                Self {
                    case_key,
                    org_id,
                    doc_id,
                    author_id: author,
                    reviewer_id: None,
                    recipient_role,
                    total: req.total,
                    current_revision: req.revision,
                    status: HandoffStatus::Submitted,
                    line_warehouses: req.line_warehouses,
                    submitted_at,
                    last_receipt_kind: HANDOFF_ACK.to_owned(),
                    returned_events: Vec::new(),
                    history: vec![snapshot],
                },
                false,
            ));
        };

        if state.org_id != org_id || state.doc_id != doc_id || state.case_key != case_key {
            return Err(invalid(
                "aifina.docs.handoff_conflict",
                "Handoff identity (org, document, or caseKey) does not match existing case",
                409,
            ));
        }
        if req.revision < state.current_revision {
            return Err(invalid(
                "aifina.docs.handoff_stale_revision",
                format!(
                    "Late revision v{} rejected; current revision is v{}",
                    req.revision, state.current_revision
                ),
                409,
            ));
        }
        if req.revision == state.current_revision {
            let same = state.history.last().is_some_and(|prev| prev == &snapshot);
            if same {
                return Ok((state, true));
            }
            return Err(invalid(
                "aifina.docs.handoff_conflict",
                format!("Conflicting payload for revision v{}", req.revision),
                409,
            ));
        }

        state.current_revision = req.revision;
        state.recipient_role = recipient_role;
        state.total = req.total;
        state.line_warehouses = req.line_warehouses;
        state.submitted_at = submitted_at;
        state.status = HandoffStatus::Submitted;
        state.last_receipt_kind = HANDOFF_ACK.to_owned();
        state.history.push(snapshot);
        Ok((state, false))
    }

    /// Return the current revision for correction by an independent reviewer.
    pub fn apply_return(
        &mut self,
        actor_id: &str,
        req: ReturnRequest,
    ) -> Result<(), ProblemDetails> {
        let reviewer = validate_non_empty(actor_id, "actorId")?;
        let reason = validate_non_empty(&req.reason, "reason")?;
        let returned_at = validate_non_empty(&req.returned_at, "returnedAt")?;
        if req.line_no == 0 {
            return Err(invalid(
                "aifina.validation.invalid_payload",
                "lineNo must be positive",
                422,
            ));
        }
        if reviewer == self.author_id {
            return Err(invalid(
                "aifina.authz.sod_violation",
                "Draft author cannot review or return their own handoff revision",
                403,
            ));
        }
        if req.expected_revision != self.current_revision {
            return Err(invalid(
                "aifina.docs.handoff_stale_revision",
                format!(
                    "Expected revision v{} does not match current revision v{}",
                    req.expected_revision, self.current_revision
                ),
                409,
            ));
        }
        self.reviewer_id = Some(reviewer.clone());
        self.status = HandoffStatus::Returned;
        self.returned_events.push(ReturnEvent {
            revision: req.expected_revision,
            line_no: req.line_no,
            reason,
            returned_by: reviewer,
            returned_at,
        });
        Ok(())
    }

    /// Build a read-only projection for the current or requested historical revision.
    pub fn project_view(
        &self,
        requested_revision: Option<i64>,
    ) -> Result<serde_json::Value, ProblemDetails> {
        let selected = match requested_revision {
            None => self.history.last(),
            Some(rev) => self.history.iter().find(|s| s.revision == rev),
        }
        .ok_or_else(|| {
            invalid(
                "aifina.resource.not_found",
                "Requested handoff revision not found",
                404,
            )
        })?;
        Ok(serde_json::json!({
            "caseKey": self.case_key,
            "orgId": self.org_id,
            "docId": self.doc_id,
            "documentStatus": "DRAFT",
            "handoffStatus": self.status,
            "authorId": self.author_id,
            "reviewerId": self.reviewer_id,
            "recipientRole": self.recipient_role,
            "currentRevision": self.current_revision,
            "viewedRevision": selected.revision,
            "readOnlySnapshot": requested_revision.is_some_and(|r| r != self.current_revision),
            "receiptKind": self.last_receipt_kind,
            "total": selected.total,
            "lineWarehouses": selected.line_warehouses,
            "submittedAt": selected.submitted_at,
            "currentSubmittedAt": self.submitted_at,
            "returnedEvents": self.returned_events,
            "history": self.history,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::CurrencyCode;

    fn req(rev: i64, wh2: &str, date: &str, key: &str, receipt: &str) -> SubmitRequest {
        let mut wh = BTreeMap::new();
        wh.insert("1".to_owned(), "WH-1".to_owned());
        wh.insert("2".to_owned(), wh2.to_owned());
        SubmitRequest {
            case_key: "P".to_owned(),
            revision: rev,
            recipient_role: "chief_accountant".to_owned(),
            total: WireMoney::new(34_050, CurrencyCode::RUB),
            line_warehouses: wh,
            submitted_at: date.to_owned(),
            delivery_key: key.to_owned(),
            receipt_kind: receipt.to_owned(),
        }
    }

    #[test]
    fn handoff_roundtrip_blocks_late_v1_self_return_and_posting_receipt()
    -> Result<(), ProblemDetails> {
        let org = OrgId::generate();
        let doc = DocumentId::generate();

        let err = DraftHandoffState::apply_submit(
            None,
            org.clone(),
            doc.clone(),
            "author_1",
            req(1, "WH-OLD", "2026-12-20", "dlv-1", "POSTED_RECEIPT"),
        )
        .expect_err("posting receipt must be rejected");
        assert_eq!(err.code, "aifina.docs.handoff_wrong_receipt_kind");

        let (mut st, replayed) = DraftHandoffState::apply_submit(
            None,
            org.clone(),
            doc.clone(),
            "author_1",
            req(1, "WH-OLD", "2026-12-20", "dlv-1", HANDOFF_ACK),
        )?;
        assert!(!replayed);

        let self_err = st
            .apply_return(
                "author_1",
                ReturnRequest {
                    expected_revision: 1,
                    line_no: 2,
                    reason: "self".to_owned(),
                    returned_at: "2026-12-20T12:00:00Z".to_owned(),
                },
            )
            .expect_err("self-return must fail SoD");
        assert_eq!(self_err.code, "aifina.authz.sod_violation");
        assert_eq!(self_err.status, 403);

        st.apply_return(
            "chief_2",
            ReturnRequest {
                expected_revision: 1,
                line_no: 2,
                reason: "Wrong warehouse on line 2".to_owned(),
                returned_at: "2026-12-20T12:30:00Z".to_owned(),
            },
        )?;
        let (st, replayed) = DraftHandoffState::apply_submit(
            Some(st),
            org.clone(),
            doc.clone(),
            "author_1",
            req(2, "WH-NEW", "2026-12-21", "dlv-2", HANDOFF_ACK),
        )?;
        assert!(!replayed);
        assert_eq!(st.current_revision, 2);

        let stale = DraftHandoffState::apply_submit(
            Some(st.clone()),
            org.clone(),
            doc.clone(),
            "author_1",
            req(1, "WH-OLD", "2026-12-20", "dlv-1", HANDOFF_ACK),
        )
        .expect_err("late v1 must not overwrite v2");
        assert_eq!(stale.code, "aifina.docs.handoff_stale_revision");
        assert_eq!(stale.status, 409);

        let (st, replayed) = DraftHandoffState::apply_submit(
            Some(st),
            org,
            doc,
            "author_1",
            req(2, "WH-NEW", "2026-12-21", "dlv-2", HANDOFF_ACK),
        )?;
        assert!(replayed);
        assert_eq!(st.returned_events.len(), 1);
        assert_eq!(st.returned_events[0].line_no, 2);
        let hist = st.project_view(Some(1))?;
        assert_eq!(hist["readOnlySnapshot"], true);
        assert_eq!(hist["currentRevision"], 2);
        assert_eq!(hist["lineWarehouses"]["2"], "WH-OLD");
        Ok(())
    }
}
