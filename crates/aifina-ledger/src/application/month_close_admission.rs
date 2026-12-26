//! Under-lock admission gate for `MonthCloseDAG` (`J05c`).
//!
//! Re-verifies J03 permissions, period lock/epoch, predecessor, policy version, live multi-source
//! readiness, external import boundary shifts, and warning acknowledgements **under the period
//! lock and before any fingerprint fast-return or DAG launch**.

use aifina_core::{ProblemDetails, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

use crate::application::month_close_dag::MonthCloseDagOrchestrator;
use crate::application::month_close_post::verify_role_accounts;
use crate::domain::coa::BookScope;
use crate::domain::month_close::consent::{
    CLOSE_CONSENT_SCHEMA_V2, CloseAdmissionDecision, CloseConfirmationV2, CloseReceiptV2,
    reject_incompatible_write_version, validate_close_confirmation,
};
use crate::domain::month_close::precheck::PrecheckAuditEngine;
use crate::domain::month_close::readiness::{
    AggregatedMonthCloseReadiness, ReadBoundary, ReadinessAggregationInput, ReadinessPermissions,
    ReadinessProviderKind, aggregate_month_close_readiness,
};
use crate::domain::month_close::{
    CloseRunStatus, MonthCloseFingerprintInput, month_close_err, period_end_date,
};
use crate::domain::periods::period_lock_state_machine::PeriodLockStateMachine;
use crate::ports::month_close::{CloseRunOutcomeKind, MonthCloseRepository, RunMonthCloseCommand};

/// Command-intake gate allowing rollback verification without lifting period locks manually.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseIntakeGate {
    /// Normal operation: confirmed close commands are admitted.
    Open,
    /// Rollback / maintenance mode: reject new write commands while preserving read-only inspection.
    Closed {
        /// Operator-visible reason why command intake is closed.
        reason: String,
    },
}

/// Separate record emitted when an external import boundary shifts before close execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LateExternalImportRecord {
    /// Organization ID (`org_...`).
    pub org_id: String,
    /// Book scope (`RSBU` / `MGMT`).
    pub book_code: BookScope,
    /// Posting period (`YYYY-MM`).
    pub posting_period: String,
    /// Provider whose boundary shifted (always `SubledgerImport`).
    pub provider: ReadinessProviderKind,
    /// Boundary confirmed by the caller prior to launch.
    pub confirmed_boundary: ReadBoundary,
    /// Fresh boundary observed under the period lock.
    pub observed_boundary: ReadBoundary,
    /// Original confirmation intent key.
    pub intent_key: String,
    /// Detection timestamp (UTC epoch ms).
    pub detected_at_ms: i64,
}

/// Refusal returned when under-lock admission stops execution before fast-return or DAG launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseAdmissionRejection {
    /// Actionable RFC 9457 error instructing the caller to refresh readiness and reconfirm.
    pub problem: ProblemDetails,
    /// Populated when the refusal was caused by a shifted external import boundary.
    pub late_import: Option<LateExternalImportRecord>,
}

impl CloseAdmissionRejection {
    /// Wraps a standard `ProblemDetails` refusal with no separate late-import record.
    #[must_use]
    pub fn from_problem(problem: ProblemDetails) -> Self {
        Self {
            problem,
            late_import: None,
        }
    }
}

impl From<ProblemDetails> for CloseAdmissionRejection {
    fn from(problem: ProblemDetails) -> Self {
        Self::from_problem(problem)
    }
}

/// Outcome of a confirmed month-close admission under the period lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseAdmissionOutcome {
    /// Executed fresh or superseded a prior run through `MonthCloseDAG`.
    Executed {
        /// Durable v2 receipt binding budget, policy, readiness, and emitted entries.
        receipt: Box<CloseReceiptV2>,
        /// Live aggregated readiness verified under lock.
        readiness: Box<AggregatedMonthCloseReadiness>,
    },
    /// Same `intent_key` and identical body digest returned the stored receipt with 0 new effects.
    ReplayedStored {
        /// Stored v2 receipt marked `replayed_without_new_run = true`.
        receipt: Box<CloseReceiptV2>,
    },
    /// Different `intent_key` passed every under-lock check and matched the active composite state.
    NoopCurrent {
        /// Existing current receipt returned with 0 new journal entries.
        receipt: Box<CloseReceiptV2>,
        /// Live aggregated readiness verified under lock.
        readiness: Box<AggregatedMonthCloseReadiness>,
    },
}

impl CloseAdmissionOutcome {
    /// Borrows the resulting [`CloseReceiptV2`] regardless of branch.
    #[must_use]
    pub fn receipt(&self) -> &CloseReceiptV2 {
        match self {
            Self::Executed { receipt, .. }
            | Self::ReplayedStored { receipt }
            | Self::NoopCurrent { receipt, .. } => receipt,
        }
    }
}

/// Full input bundle for under-lock confirmed month-close execution (`J05c`).
pub struct ConfirmedMonthCloseInput<'a> {
    /// Rollback intake gate (when closed, rejects writes without touching period locks).
    pub intake_gate: CloseIntakeGate,
    /// Explicit v2 caller confirmation bound to exact policy, readiness, budget, and predecessor.
    pub confirmation: CloseConfirmationV2,
    /// Authenticated caller organization ID.
    pub caller_org: &'a str,
    /// Authenticated caller actor ID.
    pub caller_actor: &'a str,
    /// Active policy/context version (`p7`, `p8`, ...).
    pub current_policy_version: &'a str,
    /// Separated J03 permissions for the authenticated caller.
    pub permissions: ReadinessPermissions,
    /// Period lock epoch observed when readiness was checked.
    pub expected_period_epoch: i64,
    /// Previously stored receipt matching `confirmation.intent_key`, if any.
    pub existing_by_key: Option<&'a CloseReceiptV2>,
    /// Currently active v2 receipt for `(book, period)`, if any (`None` for legacy v1 runs).
    pub active_receipt: Option<&'a CloseReceiptV2>,
    /// External import boundary confirmed by the caller; compared against the live boundary under lock.
    pub confirmed_import_boundary: Option<ReadBoundary>,
    /// Live multi-source readiness input re-evaluated under lock before fingerprint fast-return.
    pub readiness_input: ReadinessAggregationInput<'a>,
}

/// Executes under-lock admission checks and, when admitted, runs `MonthCloseDAG`.
pub(crate) async fn execute_confirmed_under_lock<R: MonthCloseRepository>(
    repo: &mut R,
    input: ConfirmedMonthCloseInput<'_>,
    now_ms: i64,
) -> Result<CloseAdmissionOutcome, CloseAdmissionRejection> {
    if let CloseIntakeGate::Closed { reason } = &input.intake_gate {
        return Err(CloseAdmissionRejection::from_problem(month_close_err(
            "aifina.ledger.close_intake_closed",
            format!("month-close command intake is closed: {reason}"),
            503,
        )));
    }

    let cmd = &input.confirmation;
    reject_incompatible_write_version(&cmd.schema_version)?;
    if cmd.org_id != input.caller_org || cmd.actor_id != input.caller_actor {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_ACTOR_OR_ORG_MISMATCH",
            403,
        )
        .into());
    }
    if !input.permissions.can_run_close {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_CLOSE_RUN_PERMISSION_REQUIRED",
            403,
        )
        .into());
    }
    let (bk, pp) = (cmd.book_code, cmd.posting_period.as_str());
    if !matches!(bk, BookScope::Rsbu | BookScope::Mgmt) {
        return Err(
            month_close_err("aifina.ledger.invalid_book_scope", "RSBU/MGMT only", 422).into(),
        );
    }
    if cmd.is_year_reformation && !pp.ends_with("-12") {
        return Err(month_close_err(
            "aifina.ledger.year_reformation_requires_december",
            "Dec only",
            422,
        )
        .into());
    }
    if cmd.intent_key.trim().is_empty() {
        return Err(month_close_err(
            "aifina.validation.invalid_payload",
            "intentKey must be non-empty",
            422,
        )
        .into());
    }
    let end = period_end_date(pp)?;
    let budget_variance = cmd.budget.variance_amount(cmd.functional_currency)?;
    let body_digest = cmd.body_digest()?;

    // Acquire period lock and inspect active run before any decision.
    let prior = repo.lock_and_load_active_close_run(bk, pp).await?;

    // Exact intent_key replay returns the stored receipt without launching the DAG.
    if let Some(existing) = input.existing_by_key {
        if existing.org_id != input.caller_org {
            return Err(month_close_err(
                "aifina.auth.permission_denied",
                "ERR_CLOSE_RECEIPT_ORG_MISMATCH",
                403,
            )
            .into());
        }
        if !existing.origin_confirmed {
            return Err(month_close_err(
                "aifina.ledger.legacy_origin_unknown",
                "historical v1 run lacks verified metadata; read-only receipt remains available",
                409,
            )
            .into());
        }
        if existing.body_digest != body_digest {
            return Err(month_close_err(
                "aifina.idempotency.payload_mismatch",
                "reused intentKey carries a different confirmation payload",
                409,
            )
            .into());
        }
        let mut replayed = existing.clone();
        replayed.replayed_without_new_run = true;
        return Ok(CloseAdmissionOutcome::ReplayedStored {
            receipt: Box::new(replayed),
        });
    }

    // Re-verify period lock state and epoch CAS under lock.
    let (lock_state, current_epoch) = repo.read_book_period_state(bk, pp).await?;
    let _ = PeriodLockStateMachine::verify_close_admission(
        lock_state,
        current_epoch,
        input.expected_period_epoch,
    )?;

    // Resolve policy, roles, bundle, currency, and live financial fingerprint under lock.
    let pol = repo.resolve_month_close_policy(bk, end).await?;
    verify_role_accounts(repo, bk, &pol, end, now_ms).await?;
    let b = repo.load_month_close_bundle(bk, pp, end).await?;
    if b.license_admission_epoch.is_none_or(|v| v <= 0) {
        return Err(month_close_err(
            "aifina.license.admission_required",
            "Month close requires a captured license admission epoch",
            403,
        )
        .into());
    }
    if let Some(debt) = b.live_precheck.subledger_debt {
        return Err(debt.refusal().into());
    }
    let cur = b.functional_currency;
    if cmd.functional_currency != cur {
        return Err(month_close_err(
            "aifina.ledger.currency_mismatch",
            format!(
                "org functional currency is `{cur}`, caller supplied `{}`",
                cmd.functional_currency
            ),
            422,
        )
        .into());
    }
    let sub_d = jcs_sha256_hex(&b.stage_data).map_err(|e| {
        month_close_err("aifina.ledger.close_fingerprint_failed", e.to_string(), 500)
    })?;
    let live_fp = MonthCloseFingerprintInput {
        book_code: bk,
        posting_period: pp.to_owned(),
        is_year_reformation: cmd.is_year_reformation,
        regular_watermark_seq: b.regular_watermark_seq,
        regular_entry_count: b.regular_entry_count,
        quarter_vat_turnover: b.quarter_vat_turnover.clone(),
        pack_sha256: pol.pack_sha256.clone(),
        rule_snapshot_hash: pol.rule_snapshot_hash.clone(),
        coa_profile_sha256: b.coa_profile_sha256.clone(),
        fx_rates_digest: b.fx_rates_digest.clone(),
        payroll_register_digest: b.payroll.register_version_digest.clone(),
        subledger_inputs_digest: sub_d,
    }
    .compute_sha256()?;

    let sd = b.stage_data.into_minor_units(cur)?;
    let live_precheck = PrecheckAuditEngine::from_sources(
        pp,
        end,
        pol.transit_max_business_days,
        &sd.precheck,
        b.live_precheck,
        &sd.assets,
    );

    // Re-evaluate multi-source readiness under lock BEFORE any fingerprint fast-return.
    let mut readiness_in = input.readiness_input;
    if readiness_in.org_id != input.caller_org || readiness_in.permissions != input.permissions {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_READINESS_SCOPE_OR_PERMS_MISMATCH",
            403,
        )
        .into());
    }
    if readiness_in.book_code != bk
        || readiness_in.posting_period != pp
        || readiness_in.policy_version != input.current_policy_version
    {
        return Err(month_close_err(
            "aifina.ledger.readiness_context_mismatch",
            "readiness input book, period, or policyVersion does not match under-lock context",
            409,
        )
        .into());
    }
    readiness_in.ledger_precheck = live_precheck;
    readiness_in.acknowledgements = cmd.warning_acknowledgements.clone();
    let live_readiness = aggregate_month_close_readiness(readiness_in)?;

    // Detect external import boundary shift (or missing provider) before fast-return.
    if let Some(confirmed_boundary) = input.confirmed_import_boundary {
        let Some(live_import) = live_readiness
            .readiness
            .providers
            .iter()
            .find(|p| p.provider == ReadinessProviderKind::SubledgerImport)
        else {
            return Err(month_close_err(
                "aifina.ledger.import_boundary_missing",
                "confirmed external import provider is missing from live readiness under lock; refresh readiness and reconfirm",
                409,
            )
            .into());
        };
        if live_import.boundary != confirmed_boundary {
            let record = LateExternalImportRecord {
                org_id: input.caller_org.to_owned(),
                book_code: bk,
                posting_period: pp.to_owned(),
                provider: ReadinessProviderKind::SubledgerImport,
                confirmed_boundary,
                observed_boundary: live_import.boundary.clone(),
                intent_key: cmd.intent_key.clone(),
                detected_at_ms: now_ms,
            };
            return Err(CloseAdmissionRejection {
                problem: month_close_err(
                    "aifina.ledger.late_external_import_detected",
                    "external import boundary shifted under lock; late input recorded separately, refresh readiness and reconfirm",
                    409,
                ),
                late_import: Some(record),
            });
        }
    }

    if live_fp != cmd.financial_fingerprint {
        return Err(month_close_err(
            "aifina.ledger.financial_fingerprint_drifted",
            "financial inputs changed since confirmation; refresh readiness and reconfirm",
            409,
        )
        .into());
    }

    let active_predecessor = prior.as_ref().map(|r| &r.id);
    let decision = validate_close_confirmation(
        cmd,
        &live_readiness.readiness,
        input.caller_org,
        input.caller_actor,
        input.current_policy_version,
        input.permissions,
        active_predecessor,
        None,
        input.active_receipt,
    )?;

    match decision {
        CloseAdmissionDecision::ReplayStoredReceipt { receipt } => {
            Ok(CloseAdmissionOutcome::ReplayedStored { receipt })
        }
        CloseAdmissionDecision::NoopExistingCurrent { receipt } => {
            if prior
                .as_ref()
                .is_none_or(|p| p.input_fingerprint != live_fp)
            {
                return Err(month_close_err(
                    "aifina.ledger.predecessor_mismatch",
                    "active run fingerprint does not match confirmed receipt; refresh and reconfirm",
                    409,
                )
                .into());
            }
            Ok(CloseAdmissionOutcome::NoopCurrent {
                receipt,
                readiness: Box::new(live_readiness),
            })
        }
        CloseAdmissionDecision::ExecuteNew {
            predecessor_run_id: _,
            composite_input_digest,
        } => {
            let run_cmd = RunMonthCloseCommand {
                book_code: bk,
                posting_period: pp.to_owned(),
                functional_currency: Some(cur),
                is_year_reformation: cmd.is_year_reformation,
                audit_reason: cmd.audit_reason.clone(),
            };
            let dag_receipt = MonthCloseDagOrchestrator::new(repo)
                .execute_superseding(run_cmd, now_ms)
                .await?;
            if dag_receipt.outcome == CloseRunOutcomeKind::NoopAlreadyCurrent {
                return Err(month_close_err(
                    "aifina.ledger.unexpected_noop_outcome",
                    "confirmed execution must not wrap a fingerprint-only noop receipt as Executed",
                    500,
                )
                .into());
            }
            let receipt_v2 = CloseReceiptV2 {
                schema_version: CLOSE_CONSENT_SCHEMA_V2.to_owned(),
                origin_confirmed: true,
                receipt_id: format!("rcp-{}", dag_receipt.close_run_id),
                intent_key: cmd.intent_key.clone(),
                org_id: cmd.org_id.clone(),
                body_digest,
                composite_input_digest,
                financial_fingerprint: dag_receipt.input_fingerprint,
                close_run_id: dag_receipt.close_run_id,
                superseded_run_id: dag_receipt.superseded_run_id,
                status: CloseRunStatus::Succeeded,
                outcome: dag_receipt.outcome,
                policy_version: input.current_policy_version.to_owned(),
                budget: Some(cmd.budget.clone()),
                budget_variance: Some(budget_variance),
                readiness_snapshot_digest: Some(live_readiness.readiness.snapshot_digest.clone()),
                reversed_entry_count: dag_receipt.reversed_entry_count,
                emitted_entry_ids: dag_receipt.emitted_entry_ids,
                replayed_without_new_run: false,
                refresh_required: false,
                warnings: Vec::new(),
            };
            Ok(CloseAdmissionOutcome::Executed {
                receipt: Box::new(receipt_v2),
                readiness: Box::new(live_readiness),
            })
        }
    }
}
