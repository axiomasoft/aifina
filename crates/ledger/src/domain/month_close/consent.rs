//! Versioned (`v2`) month-close consent, confirmation, and receipt contract (`J05a`).
//!
//! Separates read-only readiness inspection from explicit close confirmation and durable receipt
//! lookup. Binds every confirmation to exact `(org, actor, book, period, policy_version,
//! expected_predecessor_run_id, budget, readiness_snapshot_digest, financial_fingerprint,
//! warning_acknowledgements)` so stale checks, mutated bodies under a reused key, policy drift,
//! and unknown legacy v1 origins fail closed before any write while historical receipts stay
//! readable without confirming a new run.

use std::collections::BTreeSet;

use aifina_core::{
    CurrencyCode, JournalEntryId, PrefixedUlid, ProblemDetails, WireMoney, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use serde::{Deserialize, Serialize};

use super::precheck::PrecheckSeverity;
use super::readiness::{
    ExceptionStatus, MonthCloseReadinessV2, ReadinessPermissions, WarningAcknowledgement,
    validate_readiness_v2,
};
use super::{CloseRunStatus, month_close_err};
use crate::domain::coa::BookScope;
use crate::ports::month_close::{CloseRunOutcomeKind, MonthCloseReceipt};

/// Contract schema version for v2 close consent and receipt payloads.
pub const CLOSE_CONSENT_SCHEMA_V2: &str = "2";
/// Legacy v1 contract version tag lacking readiness, budget, and policy-epoch metadata.
pub const LEGACY_CLOSE_SCHEMA_V1: &str = "1";
/// Diagnostic tag attached to downgraded legacy receipts whose origin metadata is absent.
pub const LEGACY_ORIGIN_UNKNOWN: &str = "legacy_v1_origin_unknown";

/// Budget snapshot bound to a month-close check or confirmation (exact L0 `WireMoney`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BudgetSliceRef {
    /// Immutable budget revision label (e.g. `v1`, `v2`).
    pub budget_version: String,
    /// Planned amount in canonical wire money (`{"currency":"RUB","minor":"10000000"}`).
    pub plan_amount: WireMoney,
    /// Actual amount in canonical wire money (`{"currency":"RUB","minor":"6000000"}`).
    pub actual_amount: WireMoney,
}

impl BudgetSliceRef {
    /// Validates currency consistency and returns `actual - plan` in exact minor units.
    pub fn variance_amount(
        &self,
        expected_currency: CurrencyCode,
    ) -> Result<WireMoney, ProblemDetails> {
        if self.plan_amount.currency != expected_currency
            || self.actual_amount.currency != expected_currency
        {
            return Err(month_close_err(
                "aifina.ledger.currency_mismatch",
                format!(
                    "budget currency ({}/{}) must match functional currency {expected_currency}",
                    self.plan_amount.currency, self.actual_amount.currency
                ),
                422,
            ));
        }
        let diff = self
            .actual_amount
            .minor
            .checked_sub(self.plan_amount.minor)
            .ok_or_else(|| {
                month_close_err(
                    "aifina.ledger.overflow",
                    "budget variance exceeds signed 64-bit minor units",
                    422,
                )
            })?;
        Ok(WireMoney {
            currency: expected_currency,
            minor: diff,
        })
    }
}

/// Read-only month-close check request produced before explicit user confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseCheckRequestV2 {
    /// Schema version (`"2"`).
    pub schema_version: String,
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Book scope (`RSBU` / `MGMT`).
    pub book_code: BookScope,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// December year-end reformation flag.
    pub is_year_reformation: bool,
    /// Active policy/context version (e.g. `p7`).
    pub policy_version: String,
    /// Budget slice evaluated with this check.
    pub budget: BudgetSliceRef,
    /// Exact readiness slice digest verified for this check.
    pub readiness_snapshot_digest: String,
    /// Financial input fingerprint (`MonthCloseFingerprintInput::compute_sha256`).
    pub financial_fingerprint: String,
}

/// Explicit caller confirmation bound to one exact check, predecessor, and retry key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseConfirmationV2 {
    /// Schema version (strictly `"2"`).
    pub schema_version: String,
    /// Caller idempotency / operation key (`C1`, `C2`, ...).
    pub intent_key: String,
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Confirming actor identifier.
    pub actor_id: String,
    /// Book scope (`RSBU` / `MGMT`).
    pub book_code: BookScope,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Expected functional currency for the period and budget amounts.
    pub functional_currency: CurrencyCode,
    /// December year-end reformation flag.
    pub is_year_reformation: bool,
    /// Policy version seen at confirmation time (`p7`, `p8`, ...).
    pub expected_policy_version: String,
    /// Expected currently active close run ID (`None` for first close `M1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_predecessor_run_id: Option<PrefixedUlid>,
    /// Budget slice confirmed by the caller.
    pub budget: BudgetSliceRef,
    /// Exact `MonthCloseReadinessV2::snapshot_digest` confirmed by the caller.
    pub readiness_snapshot_digest: String,
    /// Financial input fingerprint (`MonthCloseFingerprintInput::compute_sha256`).
    pub financial_fingerprint: String,
    /// Warning acknowledgements bound to this exact `(policy_version, readiness_snapshot_digest)`.
    #[serde(default)]
    pub warning_acknowledgements: Vec<WarningAcknowledgement>,
    /// Optional audit note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_reason: Option<String>,
}

impl CloseConfirmationV2 {
    /// Computes the canonical SHA-256 digest of the confirmation body excluding `intent_key`.
    pub fn body_digest(&self) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(&serde_json::json!({
            "schemaVersion": self.schema_version,
            "orgId": self.org_id,
            "actorId": self.actor_id,
            "bookCode": self.book_code,
            "postingPeriod": self.posting_period,
            "functionalCurrency": self.functional_currency,
            "isYearReformation": self.is_year_reformation,
            "expectedPolicyVersion": self.expected_policy_version,
            "expectedPredecessorRunId": self.expected_predecessor_run_id,
            "budget": self.budget,
            "readinessSnapshotDigest": self.readiness_snapshot_digest,
            "financialFingerprint": self.financial_fingerprint,
            "warningAcknowledgements": self.warning_acknowledgements,
            "auditReason": self.audit_reason,
        }))
        .map_err(|e| month_close_err("aifina.ledger.close_digest_failed", e.to_string(), 500))
    }

    /// Computes the composite input digest covering financial inputs, budget, policy epoch,
    /// readiness snapshot digest, and warning acknowledgements (prevents false noop on drift).
    pub fn composite_input_digest(&self) -> Result<String, ProblemDetails> {
        jcs_sha256_hex(&serde_json::json!({
            "schemaVersion": CLOSE_CONSENT_SCHEMA_V2,
            "bookCode": self.book_code,
            "postingPeriod": self.posting_period,
            "isYearReformation": self.is_year_reformation,
            "financialFingerprint": self.financial_fingerprint,
            "policyVersion": self.expected_policy_version,
            "budget": self.budget,
            "readinessSnapshotDigest": self.readiness_snapshot_digest,
            "warningAcknowledgements": self.warning_acknowledgements,
        }))
        .map_err(|e| month_close_err("aifina.ledger.close_digest_failed", e.to_string(), 500))
    }

    /// Serializes this confirmation as canonical RFC 8785 JCS.
    pub fn to_jcs(&self) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(self).map_err(|e| {
            month_close_err("aifina.ledger.close_serialize_failed", e.to_string(), 500)
        })
    }
}

/// Immutable v2 receipt readable by original key or run ID without confirming a new run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseReceiptV2 {
    /// Contract schema version (`"2"`).
    pub schema_version: String,
    /// False for downgraded legacy v1 runs lacking readiness/budget/policy metadata.
    pub origin_confirmed: bool,
    /// Receipt identifier.
    pub receipt_id: String,
    /// Original idempotency / intent key.
    pub intent_key: String,
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// SHA-256 of the confirmed request body excluding `intent_key`.
    pub body_digest: String,
    /// Composite digest including budget, policy version, readiness digest, and acks.
    pub composite_input_digest: String,
    /// Financial input fingerprint.
    pub financial_fingerprint: String,
    /// Close run identifier (`mcr_...`).
    pub close_run_id: PrefixedUlid,
    /// Replaced predecessor run ID, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_run_id: Option<PrefixedUlid>,
    /// Lifecycle status of the run (historical `SUPERSEDED` stays readable).
    pub status: CloseRunStatus,
    /// Execution outcome classification.
    pub outcome: CloseRunOutcomeKind,
    /// Policy version active when this run executed.
    pub policy_version: String,
    /// Bound budget slice (`None` on downgraded legacy v1 runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetSliceRef>,
    /// Exact `actual - plan` variance (`None` on downgraded legacy v1 runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_variance: Option<WireMoney>,
    /// Readiness snapshot digest verified before execution (`None` on legacy v1 runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readiness_snapshot_digest: Option<String>,
    /// Number of prior close entries reversed via Red Storno.
    pub reversed_entry_count: usize,
    /// Sealed entry IDs emitted by this run.
    pub emitted_entry_ids: Vec<JournalEntryId>,
    /// True iff returned via stored-receipt replay without running again.
    pub replayed_without_new_run: bool,
    /// True iff caller must perform a fresh v2 check before any new write.
    pub refresh_required: bool,
    /// Diagnostic warnings (e.g. `legacy_v1_origin_unknown`).
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl CloseReceiptV2 {
    /// Serializes this receipt as canonical RFC 8785 JCS.
    pub fn to_jcs(&self) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(self).map_err(|e| {
            month_close_err("aifina.ledger.close_serialize_failed", e.to_string(), 500)
        })
    }
}

/// Admission outcome when comparing a confirmation against stored state and readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseAdmissionDecision {
    /// All checks passed; execute a new run referencing `predecessor_run_id`.
    ExecuteNew {
        /// Predecessor run to supersede, if any.
        predecessor_run_id: Option<PrefixedUlid>,
        /// Composite input digest to persist on the new receipt.
        composite_input_digest: String,
    },
    /// Same `intent_key` and identical body digest; return stored receipt with zero new effects.
    ReplayStoredReceipt {
        /// Stored receipt marked `replayed_without_new_run = true`.
        receipt: Box<CloseReceiptV2>,
    },
    /// Different `intent_key` with identical composite inputs, policy, and current readiness.
    NoopExistingCurrent {
        /// Existing current receipt returned without adding journal entries.
        receipt: Box<CloseReceiptV2>,
    },
}

/// Rejects writes targeting an unsupported contract version while keeping read-only lookup hint.
pub fn reject_incompatible_write_version(schema_version: &str) -> Result<(), ProblemDetails> {
    if schema_version == CLOSE_CONSENT_SCHEMA_V2 {
        return Ok(());
    }
    Err(month_close_err(
        "aifina.ledger.unsupported_close_version",
        format!(
            "unsupported close consent schemaVersion `{schema_version}`; read-only lookup by original intentKey remains available"
        ),
        422,
    ))
}

/// Reads a stored receipt without confirming a new launch (requires view right and org match).
pub fn read_stored_receipt(
    receipt: &CloseReceiptV2,
    caller_org: &str,
    perms: ReadinessPermissions,
) -> Result<CloseReceiptV2, ProblemDetails> {
    if !perms.can_view || receipt.org_id != caller_org {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_RECEIPT_ACCESS_DENIED",
            403,
        ));
    }
    let mut out = receipt.clone();
    out.replayed_without_new_run = true;
    Ok(out)
}

/// Validates a v2 close confirmation against current scope, permissions, readiness, predecessor,
/// idempotency history, and composite drift rules before any database write.
#[expect(
    clippy::too_many_arguments,
    reason = "pure admission validator binding all explicit safety inputs"
)]
pub fn validate_close_confirmation(
    cmd: &CloseConfirmationV2,
    readiness: &MonthCloseReadinessV2,
    caller_org: &str,
    caller_actor: &str,
    current_policy_version: &str,
    perms: ReadinessPermissions,
    active_predecessor: Option<&PrefixedUlid>,
    existing_by_key: Option<&CloseReceiptV2>,
    active_receipt: Option<&CloseReceiptV2>,
) -> Result<CloseAdmissionDecision, ProblemDetails> {
    reject_incompatible_write_version(&cmd.schema_version)?;
    if cmd.org_id != caller_org || cmd.actor_id != caller_actor {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_ACTOR_OR_ORG_MISMATCH",
            403,
        ));
    }
    if !perms.can_run_close {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_RUN_PERMISSION_REQUIRED",
            403,
        ));
    }
    if cmd.intent_key.trim().is_empty() {
        return Err(month_close_err(
            "aifina.validation.invalid_payload",
            "intentKey must be non-empty",
            422,
        ));
    }
    let _variance = cmd.budget.variance_amount(cmd.functional_currency)?;
    let body_digest = cmd.body_digest()?;

    if let Some(existing) = existing_by_key {
        if existing.org_id != caller_org {
            return Err(month_close_err(
                "aifina.auth.permission_denied",
                "ERR_CLOSE_RECEIPT_ORG_MISMATCH",
                403,
            ));
        }
        if !existing.origin_confirmed {
            return Err(month_close_err(
                "aifina.ledger.legacy_origin_unknown",
                "historical v1 run lacks verified metadata; read-only receipt remains available",
                409,
            ));
        }
        if existing.body_digest != body_digest {
            return Err(month_close_err(
                "aifina.idempotency.payload_mismatch",
                "reused intentKey carries a different confirmation payload",
                409,
            ));
        }
        let mut replayed = existing.clone();
        replayed.replayed_without_new_run = true;
        return Ok(CloseAdmissionDecision::ReplayStoredReceipt {
            receipt: Box::new(replayed),
        });
    }

    if cmd.expected_policy_version != current_policy_version
        || readiness.policy_version != current_policy_version
    {
        return Err(month_close_err(
            "aifina.ledger.policy_epoch_changed",
            "policy version changed; refresh readiness and reconfirm",
            409,
        ));
    }

    validate_readiness_v2(
        readiness,
        caller_org,
        cmd.book_code.as_str(),
        &cmd.posting_period,
    )?;

    if readiness.snapshot_digest != cmd.readiness_snapshot_digest {
        return Err(month_close_err(
            "aifina.ledger.readiness_stale",
            "readiness snapshot changed since confirmation; refresh and reconfirm",
            409,
        ));
    }

    let mut seen_ack_ids = BTreeSet::new();
    for ack in &cmd.warning_acknowledgements {
        if ack.author_id.trim().is_empty() || ack.reason.trim().is_empty() {
            return Err(month_close_err(
                "aifina.validation.invalid_payload",
                "warning acknowledgement requires non-empty authorId and reason",
                422,
            ));
        }
        if !seen_ack_ids.insert(ack.exception_id.as_str()) {
            return Err(month_close_err(
                "aifina.validation.invalid_payload",
                format!(
                    "duplicate warning acknowledgement for `{}`",
                    ack.exception_id
                ),
                422,
            ));
        }
        if ack.policy_version != current_policy_version
            || ack.snapshot_digest != readiness.snapshot_digest
        {
            return Err(month_close_err(
                "aifina.ledger.stale_acknowledgement",
                format!(
                    "acknowledgement `{}` does not match active policy/readiness slice",
                    ack.exception_id
                ),
                409,
            ));
        }
        let exc = readiness
            .exceptions
            .iter()
            .find(|e| e.exception_id == ack.exception_id)
            .ok_or_else(|| {
                month_close_err(
                    "aifina.ledger.exception_not_found",
                    format!("unknown exception `{}`", ack.exception_id),
                    404,
                )
            })?;
        if exc.severity == PrecheckSeverity::Blocking {
            return Err(month_close_err(
                "aifina.ledger.cannot_waive_blocking",
                format!(
                    "blocking exception `{}` cannot be waived by warning acknowledgement",
                    exc.exception_id
                ),
                409,
            ));
        }
    }

    if !readiness.can_execute_close {
        return Err(month_close_err(
            "aifina.ledger.readiness_blocked",
            "readiness contains blocking obstacles or unacknowledged warnings",
            409,
        ));
    }

    for exc in &readiness.exceptions {
        if exc.status == ExceptionStatus::AcknowledgedWarning
            && !readiness
                .acknowledgements
                .iter()
                .any(|a| a.exception_id == exc.exception_id)
        {
            return Err(month_close_err(
                "aifina.ledger.acknowledgement_mismatch",
                format!(
                    "acknowledged warning `{}` lacks matching readiness acknowledgement",
                    exc.exception_id
                ),
                409,
            ));
        }
    }
    if cmd.warning_acknowledgements.len() != readiness.acknowledgements.len()
        || !readiness
            .acknowledgements
            .iter()
            .all(|r_ack| cmd.warning_acknowledgements.contains(r_ack))
        || !cmd
            .warning_acknowledgements
            .iter()
            .all(|c_ack| readiness.acknowledgements.contains(c_ack))
    {
        return Err(month_close_err(
            "aifina.ledger.acknowledgement_mismatch",
            "confirmation warningAcknowledgements must match accepted readiness acknowledgements",
            409,
        ));
    }

    if cmd.expected_predecessor_run_id.as_ref() != active_predecessor {
        return Err(month_close_err(
            "aifina.ledger.predecessor_mismatch",
            "expected predecessor run does not match active close run",
            409,
        ));
    }

    let composite = cmd.composite_input_digest()?;
    if let Some(active) = active_receipt {
        if active.org_id != caller_org {
            return Err(month_close_err(
                "aifina.auth.permission_denied",
                "ERR_CLOSE_RECEIPT_ORG_MISMATCH",
                403,
            ));
        }
        // Only confirmed v2 runs whose composite inputs, policy version, and readiness digest
        // match the fresh confirmation qualify for a no-op fast return. Legacy v1 runs or changed
        // reconciliation/budget slices with equal financial fingerprint proceed to ExecuteNew.
        if active.origin_confirmed
            && active.composite_input_digest == composite
            && active.policy_version == current_policy_version
            && active.readiness_snapshot_digest.as_deref()
                == Some(readiness.snapshot_digest.as_str())
        {
            let mut noop = active.clone();
            noop.replayed_without_new_run = true;
            return Ok(CloseAdmissionDecision::NoopExistingCurrent {
                receipt: Box::new(noop),
            });
        }
    }

    Ok(CloseAdmissionDecision::ExecuteNew {
        predecessor_run_id: active_predecessor.cloned(),
        composite_input_digest: composite,
    })
}

/// Downgrades a legacy v1 [`MonthCloseReceipt`] into a read-only v2 receipt with unknown origin.
pub fn legacy_run_to_receipt_v2(
    legacy: &MonthCloseReceipt,
    org_id: &str,
    status: CloseRunStatus,
    intent_key: &str,
    policy_version: &str,
) -> CloseReceiptV2 {
    CloseReceiptV2 {
        schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
        origin_confirmed: false,
        receipt_id: format!("legacy-rcp-{}", legacy.close_run_id),
        intent_key: intent_key.to_owned(),
        org_id: org_id.to_owned(),
        body_digest: String::new(),
        composite_input_digest: String::new(),
        financial_fingerprint: legacy.input_fingerprint.clone(),
        close_run_id: legacy.close_run_id.clone(),
        superseded_run_id: legacy.superseded_run_id.clone(),
        status,
        outcome: legacy.outcome,
        policy_version: policy_version.to_owned(),
        budget: None,
        budget_variance: None,
        readiness_snapshot_digest: None,
        reversed_entry_count: legacy.reversed_entry_count,
        emitted_entry_ids: legacy.emitted_entry_ids.clone(),
        replayed_without_new_run: true,
        refresh_required: true,
        warnings: vec![LEGACY_ORIGIN_UNKNOWN.to_owned()],
    }
}

/// Verifies `Z164` supersede accounting: every replaced close entry has exactly one reversal,
/// replacement entries are disjoint from prior entries, and source sale entries are never reversed.
pub fn verify_supersede_entry_sets(
    prior_emitted: &[JournalEntryId],
    reversed_targets: &[JournalEntryId],
    replacement_emitted: &[JournalEntryId],
    source_sale_entries: &[JournalEntryId],
) -> Result<(), ProblemDetails> {
    let prior: BTreeSet<&JournalEntryId> = prior_emitted.iter().collect();
    let mut seen_rev: BTreeSet<&JournalEntryId> = BTreeSet::new();
    for target in reversed_targets {
        if !seen_rev.insert(target) {
            return Err(month_close_err(
                "aifina.ledger.duplicate_reversal",
                format!("entry `{target}` was reversed more than once"),
                409,
            ));
        }
    }
    if prior != seen_rev {
        return Err(month_close_err(
            "aifina.ledger.partial_reversal",
            "reversed entry set must match prior close entries exactly 1-to-1",
            409,
        ));
    }
    for sale in source_sale_entries {
        if seen_rev.contains(sale) {
            return Err(month_close_err(
                "aifina.ledger.source_sale_reversed",
                format!("source primary entry `{sale}` must not be reversed on close supersede"),
                409,
            ));
        }
    }
    for repl in replacement_emitted {
        if prior.contains(repl) {
            return Err(month_close_err(
                "aifina.ledger.reused_entry_id",
                format!("replacement entry `{repl}` duplicates a superseded entry"),
                409,
            ));
        }
    }
    Ok(())
}
