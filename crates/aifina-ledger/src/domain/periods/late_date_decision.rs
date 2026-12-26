//! Separate versioned (`v2`) date-decision contract (`D1`) for late primary documents (`J10a`).
//!
//! Decouples three distinct actions:
//! 1. Recording an explicit date decision (`D1`) with policy, reason, epoch, and document version.
//!    A `D1` receipt **never** confirms a posting group (`group_confirmed == false`,
//!    `posting_group_id == None`).
//! 2. Admitting a posting **by reference** to a stored `D1` receipt under a separate intent key.
//! 3. Re-checking / read-only comparison within the caller's current rights.
//!
//! Refusals never silently move the posting month and return a structured methodologist handoff.

use aifina_core::{
    BusinessDate, DocumentId, JournalEntryId, PrefixedUlid, ProblemDetails, WireMoney,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::domain::coa::BookScope;
use crate::domain::settlement::PeriodLockState;

/// Schema version for the separated late-document date-decision contract (`D1`).
pub const LATE_DATE_DECISION_SCHEMA_V2: &str = "2";
/// Legacy schema tag for `PostLateDocumentCommand` payloads without a `D1` decision.
pub const LEGACY_LATE_DOC_SCHEMA_V1: &str = "1";
/// Command key for recording a `D1` date decision without confirming a posting group.
pub const LATE_DATE_DECISION_CMD: &str = "ledger.period.decide_late_date";
/// Command key for posting a late document by explicit reference to a stored `D1` receipt.
pub const LATE_DOC_POST_BY_DECISION_CMD: &str = "ledger.period.post_late_document_v2";

/// Resolution chosen by an authorized human actor for a late primary document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LateDateResolution {
    /// Admit posting on `economic_date` in a `SoftClosed` period (explicit override).
    AdmitOriginalPeriod,
    /// Redirect posting to an open date (`first_open_date`), leaving the original month untouched.
    RedirectOpenPeriod,
    /// Stop without posting and require a separate two-actor period reopen decision.
    RequireReopen,
    /// Stop without mutating the period and escalate to the methodologist.
    RejectToMethodologist,
}

/// Separated permissions for reading source comparison, deciding dates (`D1`), and posting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LateDateDecisionPermissions {
    /// Caller may read the source document and comparison view (`ledger.entry.read`).
    pub can_read_source: bool,
    /// Caller may record a `D1` date decision (`ledger.period.decide_date`).
    pub can_decide_date: bool,
    /// Caller may post a late document by reference (`ledger.entry.post`).
    pub can_post_late_document: bool,
}

impl LateDateDecisionPermissions {
    /// Builds separated permissions from active ability keys.
    #[must_use]
    pub fn from_abilities(abilities: &[&str]) -> Self {
        Self {
            can_read_source: abilities.contains(&"ledger.entry.read"),
            can_decide_date: abilities.contains(&"ledger.period.decide_date"),
            can_post_late_document: abilities.contains(&"ledger.entry.post"),
        }
    }
}

/// Command `D1` recording an explicit date and basis decision for a late external part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LateDocumentDateDecisionCommand {
    /// Contract schema version (strictly `"2"`).
    pub schema_version: String,
    /// Idempotency key for `D1` itself (must differ from any subsequent posting key).
    pub intent_key: String,
    /// Organization identifier (`org_...`).
    pub org_id: String,
    /// Authenticated human actor recording the decision.
    pub actor_id: String,
    /// Target accounting book (`RSBU` or `MGMT`; never `SHARED`).
    pub book_code: BookScope,
    /// Primary document identifier.
    pub document_id: DocumentId,
    /// External part key (e.g. shift / subledger document part identifier).
    pub external_part_key: String,
    /// Original economic event date.
    pub economic_date: BusinessDate,
    /// Date when the late external part was received.
    pub received_on: BusinessDate,
    /// Date explicitly selected by this decision.
    pub selected_date: BusinessDate,
    /// Policy / context version active when the decision was taken (e.g. `"p7"`).
    pub policy_version: String,
    /// Non-empty audit reason justifying the chosen date.
    pub reason: String,
    /// Expected period lock epoch of the economic month (`>= 1`).
    pub expected_period_epoch: i64,
    /// Expected revision/version of the source document or external part.
    pub expected_document_version: String,
    /// Signed net amount (`positive = expense`, `negative = revenue`) in exact L0 wire money.
    pub amount: WireMoney,
    /// Chosen routing resolution.
    pub resolution: LateDateResolution,
    /// Optional reference to a separately consumed reopen approval (for traceability only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopen_approval_id: Option<PrefixedUlid>,
}

impl LateDocumentDateDecisionCommand {
    /// Validates structural invariants before authorization or state checks.
    pub fn validate_shape(&self) -> Result<(), ProblemDetails> {
        if self.schema_version != LATE_DATE_DECISION_SCHEMA_V2 {
            return Err(decision_err(
                "aifina.ledger.unsupported_date_decision_version",
                format!(
                    "expected schemaVersion `{LATE_DATE_DECISION_SCHEMA_V2}`, got `{}`",
                    self.schema_version
                ),
                422,
            ));
        }
        if self.book_code == BookScope::Shared {
            return Err(decision_err(
                "aifina.ledger.invalid_book_scope",
                "RSBU or MGMT book scope required",
                422,
            ));
        }
        if self.intent_key.trim().is_empty()
            || self.org_id.trim().is_empty()
            || self.actor_id.trim().is_empty()
            || self.external_part_key.trim().is_empty()
            || self.policy_version.trim().is_empty()
            || self.reason.trim().is_empty()
            || self.expected_document_version.trim().is_empty()
        {
            return Err(decision_err(
                "aifina.validation.invalid_payload",
                "intentKey, orgId, actorId, externalPartKey, policyVersion, reason, and expectedDocumentVersion must be non-empty",
                422,
            ));
        }
        if self.expected_period_epoch < 1 || self.amount.minor == 0 {
            return Err(decision_err(
                "aifina.validation.invalid_payload",
                "expectedPeriodEpoch must be >= 1 and amount minor must be non-zero",
                422,
            ));
        }
        if self.received_on < self.economic_date {
            return Err(decision_err(
                "aifina.ledger.invalid_date_decision",
                "receivedOn cannot precede economicDate",
                422,
            ));
        }
        if self.selected_date < self.economic_date {
            return Err(decision_err(
                "aifina.ledger.invalid_date_decision",
                "selectedDate cannot precede economicDate",
                422,
            ));
        }
        Ok(())
    }

    /// Canonical SHA-256 digest of the `D1` body excluding `intent_key`.
    pub fn body_digest(&self) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(&json!({
            "schemaVersion": self.schema_version,
            "orgId": self.org_id,
            "actorId": self.actor_id,
            "bookCode": self.book_code,
            "documentId": self.document_id,
            "externalPartKey": self.external_part_key,
            "economicDate": self.economic_date,
            "receivedOn": self.received_on,
            "selectedDate": self.selected_date,
            "policyVersion": self.policy_version,
            "reason": self.reason,
            "expectedPeriodEpoch": self.expected_period_epoch,
            "expectedDocumentVersion": self.expected_document_version,
            "amount": self.amount,
            "resolution": self.resolution,
            "reopenApprovalId": self.reopen_approval_id,
        }))
        .map_err(|e| {
            decision_err(
                "aifina.ledger.date_decision_digest_failed",
                e.to_string(),
                500,
            )
        })
    }

    /// Serializes this command as canonical RFC 8785 JCS.
    pub fn to_jcs(&self) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(self).map_err(|e| {
            decision_err(
                "aifina.ledger.date_decision_serialize_failed",
                e.to_string(),
                500,
            )
        })
    }
}

/// Immutable receipt returned by `D1`. It **never** confirms a posting group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LateDocumentDateDecisionReceipt {
    /// Contract schema version (`"2"`).
    pub schema_version: String,
    /// Unique identifier for this date decision (`drf_...`).
    pub decision_id: PrefixedUlid,
    /// Original `D1` idempotency key.
    pub intent_key: String,
    /// Organization identifier.
    pub org_id: String,
    /// Actor who recorded the decision.
    pub actor_id: String,
    /// Target book.
    pub book_code: BookScope,
    /// Primary document identifier.
    pub document_id: DocumentId,
    /// External part key bound to this decision.
    pub external_part_key: String,
    /// Original economic event date.
    pub economic_date: BusinessDate,
    /// Receipt date of the late external part.
    pub received_on: BusinessDate,
    /// Selected effective date.
    pub selected_date: BusinessDate,
    /// Target posting period (`YYYY-MM`) of `selected_date`.
    pub target_period: String,
    /// Policy version active at decision time.
    pub policy_version: String,
    /// Audit reason recorded with the decision.
    pub reason: String,
    /// Period lock epoch of the economic month bound to this decision.
    pub bound_period_epoch: i64,
    /// Expected document / external part version bound to this decision.
    pub expected_document_version: String,
    /// Exact signed amount bound to this decision.
    pub amount: WireMoney,
    /// Chosen resolution.
    pub resolution: LateDateResolution,
    /// SHA-256 of the command body excluding `intent_key`.
    pub body_digest: String,
    /// Canonical SHA-256 binding `decision_id` to all immutable decision fields.
    pub decision_digest: String,
    /// Economic period lock state observed when the decision was recorded.
    pub period_state_at_decision: PeriodLockState,
    /// Always `false`: a `D1` date-selection receipt never confirms a posting group.
    pub group_confirmed: bool,
    /// Always `None`: posting occurs only via a separate posting-by-reference command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posting_group_id: Option<JournalEntryId>,
    /// True when returned via `intent_key` replay without creating a second decision.
    pub replayed_without_new_decision: bool,
    /// Decision creation timestamp (UTC epoch ms).
    pub decided_at_ms: i64,
}

impl LateDocumentDateDecisionReceipt {
    /// Verifies the core `J10a` invariant that a `D1` receipt never confirms a posting group.
    pub fn verify_does_not_confirm_group(&self) -> Result<(), ProblemDetails> {
        if self.group_confirmed || self.posting_group_id.is_some() {
            return Err(decision_err(
                "aifina.ledger.date_decision_must_not_confirm_group",
                "a D1 date-selection receipt cannot confirm a posting group",
                409,
            ));
        }
        Ok(())
    }

    /// Serializes this receipt as canonical RFC 8785 JCS.
    pub fn to_jcs(&self) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(self).map_err(|e| {
            decision_err(
                "aifina.ledger.date_decision_serialize_failed",
                e.to_string(),
                500,
            )
        })
    }
}

/// Separate command admitting posting **by reference** to a stored `D1` receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LateDocumentPostByDecisionCommand {
    /// Contract schema version (strictly `"2"`).
    pub schema_version: String,
    /// Distinct idempotency key for posting (must differ from `decision.intent_key`).
    pub posting_intent_key: String,
    /// Organization identifier.
    pub org_id: String,
    /// Authenticated human actor requesting posting.
    pub actor_id: String,
    /// Target book.
    pub book_code: BookScope,
    /// Primary document identifier.
    pub document_id: DocumentId,
    /// External part key.
    pub external_part_key: String,
    /// Reference to the stored `D1` decision ID.
    pub decision_id: PrefixedUlid,
    /// Expected `LateDocumentDateDecisionReceipt::decision_digest`.
    pub expected_decision_digest: String,
    /// Policy version observed at posting time.
    pub expected_policy_version: String,
    /// Economic period lock epoch observed at posting time.
    pub expected_period_epoch: i64,
    /// Expected document / external part version at posting time.
    pub expected_document_version: String,
    /// Exact signed amount (`positive = expense`, `negative = revenue`).
    pub amount: WireMoney,
    /// Posting audit reason.
    pub reason: String,
    /// Token confirming a separate re-check ran prior to posting.
    pub recheck_token: String,
}

/// Escalation payload emitted when a decision or posting is refused without changing the month.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DateDecisionMethodologistHandoff {
    /// Organization identifier.
    pub org_id: String,
    /// Primary document identifier.
    pub document_id: DocumentId,
    /// External part key.
    pub external_part_key: String,
    /// Original economic event date.
    pub economic_date: BusinessDate,
    /// Policy version at refusal time.
    pub policy_version: String,
    /// Caller's stated reason or refusal summary.
    pub reason: String,
    /// Stable RFC 9457 error code causing the halt.
    pub blocking_code: String,
    /// Economic period lock state left untouched by the refusal.
    pub period_state_unchanged: PeriodLockState,
}

/// Structured refusal combining an RFC 9457 problem with an optional methodologist handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LateDateDecisionRefusal {
    /// Actionable RFC 9457 error.
    pub problem: ProblemDetails,
    /// Present when the caller must escalate without automatic month mutation.
    pub handoff: Option<DateDecisionMethodologistHandoff>,
}

/// Outcome of recording a `D1` date decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LateDateDecisionOutcome {
    /// Newly recorded `D1` decision (`group_confirmed == false`).
    Recorded {
        /// Stored receipt.
        receipt: Box<LateDocumentDateDecisionReceipt>,
    },
    /// Same `intent_key` and identical body digest returned the existing `D1` receipt.
    ReplayedStored {
        /// Stored receipt with `replayed_without_new_decision = true`.
        receipt: Box<LateDocumentDateDecisionReceipt>,
    },
}

impl LateDateDecisionOutcome {
    /// Borrows the resulting receipt.
    #[must_use]
    pub fn receipt(&self) -> &LateDocumentDateDecisionReceipt {
        match self {
            Self::Recorded { receipt } | Self::ReplayedStored { receipt } => receipt,
        }
    }
}

/// Read-only comparison payload for deferred edits rejected after close (`Z166`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LateDocumentComparisonView {
    /// Primary document identifier.
    pub document_id: DocumentId,
    /// External part key.
    pub external_part_key: String,
    /// Version submitted by the second device.
    pub local_version: String,
    /// Confirmed version stored on the primary host.
    pub confirmed_version: String,
    /// Associated `D1` decision ID, if already recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_id: Option<PrefixedUlid>,
    /// Resolution recorded by `D1`, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<LateDateResolution>,
    /// Current lock state of the economic period.
    pub period_state: PeriodLockState,
    /// Next permitted correction route.
    pub allowed_next_action: String,
}

fn decision_err(code: &'static str, detail: impl Into<String>, status: u16) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into()).with_status(status)
}

fn month_key(date: BusinessDate) -> String {
    format!("{:04}-{:02}", date.inner().year(), date.inner().month())
}

fn refuse_with_handoff(
    cmd: &LateDocumentDateDecisionCommand,
    code: &'static str,
    detail: impl Into<String>,
    status: u16,
    current_state: PeriodLockState,
) -> LateDateDecisionRefusal {
    let detail_str = detail.into();
    LateDateDecisionRefusal {
        problem: decision_err(code, detail_str.clone(), status),
        handoff: Some(DateDecisionMethodologistHandoff {
            org_id: cmd.org_id.clone(),
            document_id: cmd.document_id.clone(),
            external_part_key: cmd.external_part_key.clone(),
            economic_date: cmd.economic_date,
            policy_version: cmd.policy_version.clone(),
            reason: format!("{}: {detail_str}", cmd.reason),
            blocking_code: code.to_owned(),
            period_state_unchanged: current_state,
        }),
    }
}

fn refuse_problem(problem: ProblemDetails) -> LateDateDecisionRefusal {
    LateDateDecisionRefusal {
        problem,
        handoff: None,
    }
}

/// Evaluates and emits a `D1` receipt without confirming any posting group.
#[expect(
    clippy::too_many_arguments,
    reason = "pure contract evaluator keeping state explicit without hidden defaults"
)]
pub fn evaluate_date_decision(
    cmd: &LateDocumentDateDecisionCommand,
    caller_org: &str,
    caller_actor: &str,
    permissions: LateDateDecisionPermissions,
    current_policy_version: &str,
    current_state: PeriodLockState,
    current_epoch: i64,
    first_open_date: BusinessDate,
    existing_by_key: Option<&LateDocumentDateDecisionReceipt>,
    existing_for_part: Option<&LateDocumentDateDecisionReceipt>,
    now_ms: i64,
) -> Result<LateDateDecisionOutcome, LateDateDecisionRefusal> {
    cmd.validate_shape().map_err(refuse_problem)?;
    if cmd.org_id != caller_org || cmd.actor_id != caller_actor {
        return Err(refuse_with_handoff(
            cmd,
            "aifina.auth.permission_denied",
            "decision org/actor must match authenticated caller",
            403,
            current_state,
        ));
    }
    if !permissions.can_decide_date {
        return Err(refuse_with_handoff(
            cmd,
            "aifina.ledger.date_decision_permission_denied",
            "date-decision authority revoked; escalate basis to methodologist",
            403,
            current_state,
        ));
    }
    let body_digest = cmd.body_digest().map_err(refuse_problem)?;

    if let Some(existing) = existing_by_key {
        if existing.org_id != caller_org {
            return Err(refuse_problem(decision_err(
                "aifina.auth.permission_denied",
                "stored decision belongs to a different organization",
                403,
            )));
        }
        existing
            .verify_does_not_confirm_group()
            .map_err(refuse_problem)?;
        if existing.body_digest != body_digest {
            return Err(refuse_with_handoff(
                cmd,
                "aifina.idempotency.payload_mismatch",
                "reused D1 intentKey carries a different payload",
                409,
                current_state,
            ));
        }
        let mut replayed = existing.clone();
        replayed.replayed_without_new_decision = true;
        return Ok(LateDateDecisionOutcome::ReplayedStored {
            receipt: Box::new(replayed),
        });
    }

    if let Some(conflict) = existing_for_part
        && conflict.org_id == caller_org
        && conflict.book_code == cmd.book_code
        && conflict.document_id == cmd.document_id
        && conflict.external_part_key == cmd.external_part_key
    {
        return Err(refuse_with_handoff(
            cmd,
            "aifina.ledger.date_decision_already_exists",
            "a D1 decision is already recorded for this external part",
            409,
            current_state,
        ));
    }

    if cmd.policy_version != current_policy_version {
        return Err(refuse_with_handoff(
            cmd,
            "aifina.ledger.policy_version_drift",
            format!(
                "decision policy `{}` does not match active `{current_policy_version}`",
                cmd.policy_version
            ),
            409,
            current_state,
        ));
    }
    if cmd.expected_period_epoch != current_epoch {
        return Err(refuse_with_handoff(
            cmd,
            "aifina.ledger.invalid_period_transition",
            "stale period epoch; refresh state and re-submit D1",
            409,
            current_state,
        ));
    }

    match (current_state, cmd.resolution) {
        (PeriodLockState::BfoApprovedSealed, LateDateResolution::AdmitOriginalPeriod)
        | (PeriodLockState::BfoApprovedSealed, LateDateResolution::RequireReopen) => {
            return Err(refuse_with_handoff(
                cmd,
                "aifina.ledger.sealed_bfo_immutable",
                "ERR_SEALED_BFO_IMMUTABLE: approved financial statement excludes reopening",
                409,
                current_state,
            ));
        }
        (PeriodLockState::HardClosed, LateDateResolution::AdmitOriginalPeriod) => {
            return Err(refuse_with_handoff(
                cmd,
                "aifina.ledger.period_closed",
                "ERR_PERIOD_CLOSED: hard close cannot be bypassed by D1",
                409,
                current_state,
            ));
        }
        (PeriodLockState::Open, LateDateResolution::AdmitOriginalPeriod)
        | (PeriodLockState::SoftClosed, LateDateResolution::AdmitOriginalPeriod) => {
            if cmd.selected_date != cmd.economic_date {
                return Err(refuse_with_handoff(
                    cmd,
                    "aifina.ledger.invalid_date_decision",
                    "AdmitOriginalPeriod requires selectedDate == economicDate",
                    422,
                    current_state,
                ));
            }
        }
        (PeriodLockState::SoftClosed, LateDateResolution::RedirectOpenPeriod)
        | (PeriodLockState::HardClosed, LateDateResolution::RedirectOpenPeriod)
        | (PeriodLockState::BfoApprovedSealed, LateDateResolution::RedirectOpenPeriod) => {
            if cmd.selected_date != first_open_date || first_open_date < cmd.economic_date {
                return Err(refuse_with_handoff(
                    cmd,
                    "aifina.ledger.invalid_date_decision",
                    "RedirectOpenPeriod requires explicit selectedDate == firstOpenDate",
                    422,
                    current_state,
                ));
            }
            if current_state == PeriodLockState::HardClosed
                && cmd.selected_date.inner().year() != cmd.economic_date.inner().year()
            {
                return Err(refuse_with_handoff(
                    cmd,
                    "aifina.ledger.invalid_date_decision",
                    "HardClosed cross-year redirect requires separate reopen approval or sealed year policy",
                    409,
                    current_state,
                ));
            }
            if current_state == PeriodLockState::BfoApprovedSealed
                && first_open_date.inner().year() <= cmd.economic_date.inner().year()
            {
                return Err(refuse_with_handoff(
                    cmd,
                    "aifina.ledger.sealed_bfo_immutable",
                    "ERR_SEALED_BFO_IMMUTABLE: redirect requires next fiscal year",
                    409,
                    current_state,
                ));
            }
        }
        (PeriodLockState::Open, LateDateResolution::RedirectOpenPeriod) => {
            return Err(refuse_with_handoff(
                cmd,
                "aifina.ledger.invalid_date_decision",
                "open period does not require redirecting to a later open date",
                422,
                current_state,
            ));
        }
        (_, LateDateResolution::RequireReopen) => {
            return Err(refuse_with_handoff(
                cmd,
                "aifina.ledger.reopen_required",
                "separate two-actor period reopen decision is required before posting",
                409,
                current_state,
            ));
        }
        (_, LateDateResolution::RejectToMethodologist) => {
            return Err(refuse_with_handoff(
                cmd,
                "aifina.ledger.late_date_rejected_to_methodologist",
                "decision escalated to methodologist without modifying the period",
                409,
                current_state,
            ));
        }
    }

    let decision_id = PrefixedUlid::generate("drf")
        .map_err(|e| refuse_problem(decision_err("aifina.infra.id_error", e.to_string(), 503)))?;
    let target_period = month_key(cmd.selected_date);
    let decision_digest = jcs_sha256_hex(&json!({
        "decisionId": decision_id,
        "bodyDigest": body_digest,
        "targetPeriod": target_period,
        "boundPeriodEpoch": current_epoch,
        "periodStateAtDecision": current_state,
        "groupConfirmed": false,
    }))
    .map_err(|e| {
        refuse_problem(decision_err(
            "aifina.ledger.date_decision_digest_failed",
            e.to_string(),
            500,
        ))
    })?;

    let receipt = LateDocumentDateDecisionReceipt {
        schema_version: LATE_DATE_DECISION_SCHEMA_V2.to_owned(),
        decision_id,
        intent_key: cmd.intent_key.clone(),
        org_id: cmd.org_id.clone(),
        actor_id: cmd.actor_id.clone(),
        book_code: cmd.book_code,
        document_id: cmd.document_id.clone(),
        external_part_key: cmd.external_part_key.clone(),
        economic_date: cmd.economic_date,
        received_on: cmd.received_on,
        selected_date: cmd.selected_date,
        target_period,
        policy_version: cmd.policy_version.clone(),
        reason: cmd.reason.clone(),
        bound_period_epoch: current_epoch,
        expected_document_version: cmd.expected_document_version.clone(),
        amount: cmd.amount,
        resolution: cmd.resolution,
        body_digest,
        decision_digest,
        period_state_at_decision: current_state,
        group_confirmed: false,
        posting_group_id: None,
        replayed_without_new_decision: false,
        decided_at_ms: now_ms,
    };
    Ok(LateDateDecisionOutcome::Recorded {
        receipt: Box::new(receipt),
    })
}

/// Validates a separate posting-by-reference command against a stored `D1` receipt under lock.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit lock-time verification inputs without ambient state"
)]
pub fn admit_posting_by_decision_ref(
    cmd: &LateDocumentPostByDecisionCommand,
    decision: &LateDocumentDateDecisionReceipt,
    caller_org: &str,
    caller_actor: &str,
    permissions: LateDateDecisionPermissions,
    current_policy_version: &str,
    current_state: PeriodLockState,
    current_epoch: i64,
) -> Result<(), LateDateDecisionRefusal> {
    let handoff = |code: &'static str, detail: &'static str, status: u16| LateDateDecisionRefusal {
        problem: decision_err(code, detail, status),
        handoff: Some(DateDecisionMethodologistHandoff {
            org_id: cmd.org_id.clone(),
            document_id: cmd.document_id.clone(),
            external_part_key: cmd.external_part_key.clone(),
            economic_date: decision.economic_date,
            policy_version: cmd.expected_policy_version.clone(),
            reason: format!("{}: {detail}", cmd.reason),
            blocking_code: code.to_owned(),
            period_state_unchanged: current_state,
        }),
    };

    if cmd.schema_version != LATE_DATE_DECISION_SCHEMA_V2 {
        return Err(handoff(
            "aifina.ledger.unsupported_date_decision_version",
            "posting by decision reference requires schemaVersion 2",
            422,
        ));
    }
    if cmd.org_id != caller_org || cmd.actor_id != caller_actor {
        return Err(handoff(
            "aifina.auth.permission_denied",
            "posting org/actor must match authenticated caller",
            403,
        ));
    }
    if !permissions.can_post_late_document {
        return Err(handoff(
            "aifina.auth.permission_denied",
            "posting permission required separately from D1 date approval",
            403,
        ));
    }
    decision
        .verify_does_not_confirm_group()
        .map_err(refuse_problem)?;
    if cmd.posting_intent_key.trim().is_empty() || cmd.posting_intent_key == decision.intent_key {
        return Err(handoff(
            "aifina.ledger.separate_posting_key_required",
            "postingIntentKey must be non-empty and distinct from D1 intentKey",
            409,
        ));
    }
    if cmd.recheck_token.trim().is_empty() || cmd.reason.trim().is_empty() {
        return Err(handoff(
            "aifina.ledger.recheck_required",
            "explicit recheckToken and audit reason are required before posting",
            422,
        ));
    }
    if decision.org_id != cmd.org_id
        || decision.book_code != cmd.book_code
        || decision.document_id != cmd.document_id
        || decision.external_part_key != cmd.external_part_key
        || decision.decision_id != cmd.decision_id
        || decision.decision_digest != cmd.expected_decision_digest
        || decision.expected_document_version != cmd.expected_document_version
        || decision.amount != cmd.amount
    {
        return Err(handoff(
            "aifina.ledger.date_decision_mismatch",
            "posting command does not match the bound D1 receipt",
            409,
        ));
    }
    if cmd.expected_policy_version != current_policy_version
        || decision.policy_version != current_policy_version
    {
        return Err(handoff(
            "aifina.ledger.policy_version_drift",
            "policy version changed since D1; refresh and obtain a new decision",
            409,
        ));
    }
    if cmd.expected_period_epoch != current_epoch || decision.bound_period_epoch != current_epoch {
        return Err(handoff(
            "aifina.ledger.invalid_period_transition",
            "period epoch changed since D1; refresh and obtain a new decision",
            409,
        ));
    }
    match (current_state, decision.resolution) {
        (PeriodLockState::Open, LateDateResolution::AdmitOriginalPeriod)
        | (PeriodLockState::SoftClosed, LateDateResolution::AdmitOriginalPeriod)
        | (PeriodLockState::SoftClosed, LateDateResolution::RedirectOpenPeriod) => Ok(()),
        (PeriodLockState::HardClosed, LateDateResolution::RedirectOpenPeriod) => {
            if decision.selected_date.inner().year() != decision.economic_date.inner().year() {
                Err(handoff(
                    "aifina.ledger.invalid_date_decision",
                    "HardClosed cross-year redirect requires separate reopen approval or sealed year policy",
                    409,
                ))
            } else {
                Ok(())
            }
        }
        (PeriodLockState::BfoApprovedSealed, LateDateResolution::RedirectOpenPeriod) => {
            if decision.selected_date.inner().year() <= decision.economic_date.inner().year() {
                Err(handoff(
                    "aifina.ledger.sealed_bfo_immutable",
                    "ERR_SEALED_BFO_IMMUTABLE: redirect requires next fiscal year",
                    409,
                ))
            } else {
                Ok(())
            }
        }
        (PeriodLockState::BfoApprovedSealed, _) => Err(handoff(
            "aifina.ledger.sealed_bfo_immutable",
            "ERR_SEALED_BFO_IMMUTABLE",
            409,
        )),
        (PeriodLockState::HardClosed, _) => Err(handoff(
            "aifina.ledger.period_closed",
            "ERR_PERIOD_CLOSED",
            409,
        )),
        (_, LateDateResolution::RequireReopen) | (_, LateDateResolution::RejectToMethodologist) => {
            Err(handoff(
                "aifina.ledger.date_decision_not_postable",
                "D1 resolution does not authorize posting",
                409,
            ))
        }
        (PeriodLockState::Open, LateDateResolution::RedirectOpenPeriod) => Err(handoff(
            "aifina.ledger.invalid_date_decision",
            "open period does not match RedirectOpenPeriod decision",
            409,
        )),
    }
}

/// Reads a comparison view within the caller's current rights (`Z166`).
///
/// When `can_read_source` is revoked or organization differs, returns `403` without exposing
/// local or confirmed version details.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit read-only comparison inputs without ambient state"
)]
pub fn lookup_decision_for_comparison(
    caller_org: &str,
    permissions: LateDateDecisionPermissions,
    record_org: &str,
    document_id: &DocumentId,
    external_part_key: &str,
    local_version: &str,
    confirmed_version: &str,
    decision: Option<&LateDocumentDateDecisionReceipt>,
    period_state: PeriodLockState,
) -> Result<LateDocumentComparisonView, ProblemDetails> {
    if caller_org != record_org || !permissions.can_read_source {
        return Err(decision_err(
            "aifina.ledger.source_access_revoked",
            "source access revoked; comparison details are closed",
            403,
        ));
    }
    let allowed_next_action = match (period_state, decision.map(|d| d.resolution)) {
        (PeriodLockState::BfoApprovedSealed, _) => "escalate_to_methodologist",
        (PeriodLockState::HardClosed, Some(LateDateResolution::RedirectOpenPeriod))
            if decision.is_some_and(|d| {
                d.selected_date.inner().year() == d.economic_date.inner().year()
            }) =>
        {
            "post_with_decision_ref"
        }
        (PeriodLockState::SoftClosed, Some(LateDateResolution::AdmitOriginalPeriod))
        | (PeriodLockState::SoftClosed, Some(LateDateResolution::RedirectOpenPeriod)) => {
            "post_with_decision_ref"
        }
        (PeriodLockState::HardClosed, _) => "request_reopen_approval",
        (PeriodLockState::SoftClosed, _) => "submit_date_decision",
        (PeriodLockState::Open, _) => "post_in_open_period",
    };
    Ok(LateDocumentComparisonView {
        document_id: document_id.clone(),
        external_part_key: external_part_key.to_owned(),
        local_version: local_version.to_owned(),
        confirmed_version: confirmed_version.to_owned(),
        decision_id: decision.map(|d| d.decision_id.clone()),
        resolution: decision.map(|d| d.resolution),
        period_state,
        allowed_next_action: allowed_next_action.to_owned(),
    })
}

/// Fails closed when a legacy request omits `D1` on a non-open period, leaving the month untouched.
pub fn reject_legacy_without_decision(
    org_id: &str,
    document_id: &DocumentId,
    external_part_key: &str,
    economic_date: BusinessDate,
    policy_version: &str,
    state: PeriodLockState,
) -> Result<(), LateDateDecisionRefusal> {
    if state == PeriodLockState::Open {
        return Ok(());
    }
    let code = match state {
        PeriodLockState::SoftClosed => "aifina.ledger.late_date_decision_required",
        PeriodLockState::HardClosed => "aifina.ledger.period_closed",
        PeriodLockState::BfoApprovedSealed => "aifina.ledger.sealed_bfo_immutable",
        PeriodLockState::Open => unreachable!(),
    };
    let detail = "legacy request without D1 decision halted; period was not moved automatically";
    Err(LateDateDecisionRefusal {
        problem: decision_err(code, detail, 409),
        handoff: Some(DateDecisionMethodologistHandoff {
            org_id: org_id.to_owned(),
            document_id: document_id.clone(),
            external_part_key: external_part_key.to_owned(),
            economic_date,
            policy_version: policy_version.to_owned(),
            reason: detail.to_owned(),
            blocking_code: code.to_owned(),
            period_state_unchanged: state,
        }),
    })
}
