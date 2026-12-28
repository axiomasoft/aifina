//! Pure evaluator, warning-acknowledgement guard, validator, and v1 downgrade for `MonthCloseReadinessV2`.

use aifina_core::{ProblemDetails, jcs_sha256_hex};
use std::collections::BTreeSet;

use super::{
    ExceptionStatus, LEGACY_V1_MISSING_COMPLETENESS, MonthCloseReadinessV2,
    ProviderReadinessSnapshot, ProviderState, READINESS_SCHEMA_V2, ReadBoundary, ReadinessAction,
    ReadinessException, ReadinessPermissions, ReadinessProviderKind, WarningAcknowledgement,
};
use crate::domain::month_close::month_close_err;
use crate::domain::month_close::precheck::{PrecheckReport, PrecheckSeverity};

/// Computes the canonical snapshot digest binding `(org, book, period, policy_version, snapshot_version, providers, exceptions)`.
pub fn compute_readiness_digest(
    org_id: &str,
    book_code: &str,
    posting_period: &str,
    policy_version: &str,
    snapshot_version: &str,
    providers: &[ProviderReadinessSnapshot],
    exceptions: &[ReadinessException],
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&serde_json::json!({
        "schemaVersion": READINESS_SCHEMA_V2,
        "orgId": org_id,
        "bookCode": book_code,
        "postingPeriod": posting_period,
        "policyVersion": policy_version,
        "snapshotVersion": snapshot_version,
        "providers": providers,
        "exceptions": exceptions,
    }))
    .map_err(|e| month_close_err("aifina.ledger.readiness_digest_failed", e.to_string(), 500))
}

/// Evaluates readiness from provider snapshots, exceptions, warning acknowledgements, and caller permissions.
#[expect(clippy::too_many_arguments, reason = "pure readiness evaluator inputs")]
pub fn evaluate_readiness(
    org_id: &str,
    book_code: &str,
    posting_period: &str,
    policy_version: &str,
    snapshot_version: &str,
    providers: Vec<ProviderReadinessSnapshot>,
    mut exceptions: Vec<ReadinessException>,
    acknowledgements: Vec<WarningAcknowledgement>,
    perms: ReadinessPermissions,
) -> Result<MonthCloseReadinessV2, ProblemDetails> {
    let digest = compute_readiness_digest(
        org_id,
        book_code,
        posting_period,
        policy_version,
        snapshot_version,
        &providers,
        &exceptions,
    )?;

    let mut accepted_acks = Vec::new();
    for ack in acknowledgements {
        if let Some(exc) = exceptions
            .iter_mut()
            .find(|e| e.exception_id == ack.exception_id)
        {
            if validate_ack_matches(exc, &ack, policy_version, &digest).is_ok() {
                exc.status = ExceptionStatus::AcknowledgedWarning;
                accepted_acks.push(ack);
            } else if exc.severity == PrecheckSeverity::Warning {
                exc.status = ExceptionStatus::SupersededByNewSlice;
            }
        }
    }

    let mut blocking = false;
    let mut all_required_complete = !providers.is_empty();
    let mut has_unknown_outcome = false;
    let mut has_open_warning = false;
    let mut seen_providers = BTreeSet::new();

    for p in &providers {
        seen_providers.insert(p.provider);
        if matches!(p.state, ProviderState::UnknownOutcome { .. }) {
            has_unknown_outcome = true;
        }
        if p.required {
            let boundary_incomplete = !p.boundary.page_complete
                || p.boundary
                    .expected_count
                    .is_some_and(|exp| p.boundary.observed_count < exp);
            let policy_drift = p.policy_version != policy_version;
            let state_complete = p.state.is_ready()
                || matches!(
                    p.state,
                    ProviderState::HasFindings {
                        blocking_count: 0,
                        ..
                    }
                );
            if boundary_incomplete || policy_drift || !state_complete {
                all_required_complete = false;
            }
            if boundary_incomplete || policy_drift || p.state.is_blocking_when_required() {
                blocking = true;
            }
        }
    }

    for exc in &exceptions {
        if exc.severity == PrecheckSeverity::Blocking && exc.status != ExceptionStatus::Resolved {
            blocking = true;
        }
        if exc.severity == PrecheckSeverity::Warning
            && matches!(
                exc.status,
                ExceptionStatus::Open | ExceptionStatus::SupersededByNewSlice
            )
        {
            has_open_warning = true;
        }
    }

    let can_execute_close = all_required_complete && !blocking && !has_open_warning;
    let allowed_actions = compute_allowed_actions(
        perms,
        can_execute_close,
        has_open_warning,
        has_unknown_outcome,
    );

    Ok(MonthCloseReadinessV2 {
        schema_version: READINESS_SCHEMA_V2.to_owned(),
        org_id: org_id.to_owned(),
        book_code: book_code.to_owned(),
        posting_period: posting_period.to_owned(),
        policy_version: policy_version.to_owned(),
        snapshot_version: snapshot_version.to_owned(),
        snapshot_digest: digest,
        can_execute_close,
        all_required_complete,
        refresh_required: false,
        origin_confirmed: !seen_providers.is_empty(),
        providers,
        exceptions,
        acknowledgements: accepted_acks,
        allowed_actions,
    })
}

fn compute_allowed_actions(
    perms: ReadinessPermissions,
    can_execute_close: bool,
    has_open_warning: bool,
    has_unknown_outcome: bool,
) -> Vec<ReadinessAction> {
    let mut allowed_actions = Vec::new();
    if perms.can_view {
        allowed_actions.push(ReadinessAction::RefreshReadiness);
        if has_unknown_outcome {
            allowed_actions.push(ReadinessAction::ReconcileByOriginalKey);
        }
    }
    if perms.can_acknowledge_warning && has_open_warning {
        allowed_actions.push(ReadinessAction::AcknowledgeWarning);
    }
    if perms.can_run_close && can_execute_close {
        allowed_actions.push(ReadinessAction::RunMonthClose);
    }
    allowed_actions
}

fn validate_ack_matches(
    exc: &ReadinessException,
    ack: &WarningAcknowledgement,
    current_policy_version: &str,
    current_digest: &str,
) -> Result<(), ProblemDetails> {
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
    if ack.author_id.trim().is_empty() || ack.reason.trim().is_empty() {
        return Err(month_close_err(
            "aifina.validation.invalid_payload",
            "warning acknowledgement requires non-empty authorId and reason",
            422,
        ));
    }
    if ack.policy_version != current_policy_version || ack.snapshot_digest != current_digest {
        return Err(month_close_err(
            "aifina.ledger.stale_acknowledgement",
            format!(
                "acknowledgement for `{}` does not match active policy/snapshot",
                exc.exception_id
            ),
            409,
        ));
    }
    Ok(())
}

/// Validates and records a warning acknowledgement against the current readiness report.
///
/// Rejects callers lacking `can_acknowledge_warning` (`403`) without mutating state,
/// waiving blocking exceptions (`409`), missing author/reason (`422`),
/// or acknowledgements bound to a different policy version or snapshot digest (`409`).
pub fn apply_warning_acknowledgement(
    report: &mut MonthCloseReadinessV2,
    ack: WarningAcknowledgement,
    perms: ReadinessPermissions,
) -> Result<(), ProblemDetails> {
    if !perms.can_acknowledge_warning {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_WARNING_ACK_PERMISSION_REQUIRED",
            403,
        ));
    }
    let exc = report
        .exceptions
        .iter_mut()
        .find(|e| e.exception_id == ack.exception_id)
        .ok_or_else(|| {
            month_close_err(
                "aifina.ledger.exception_not_found",
                format!("unknown exception `{}`", ack.exception_id),
                404,
            )
        })?;
    validate_ack_matches(exc, &ack, &report.policy_version, &report.snapshot_digest)?;
    exc.status = ExceptionStatus::AcknowledgedWarning;
    report.acknowledgements.push(ack);
    let has_blocking_exc = report
        .exceptions
        .iter()
        .any(|e| e.severity == PrecheckSeverity::Blocking && e.status != ExceptionStatus::Resolved);
    let has_open_warn = report.exceptions.iter().any(|e| {
        e.severity == PrecheckSeverity::Warning
            && matches!(
                e.status,
                ExceptionStatus::Open | ExceptionStatus::SupersededByNewSlice
            )
    });
    let has_blocking_provider = report.providers.iter().any(|p| {
        p.required
            && (!p.boundary.page_complete
                || p.boundary
                    .expected_count
                    .is_some_and(|exp| p.boundary.observed_count < exp)
                || p.policy_version != report.policy_version
                || p.state.is_blocking_when_required())
    });
    let has_unknown_outcome = report
        .providers
        .iter()
        .any(|p| matches!(p.state, ProviderState::UnknownOutcome { .. }));
    report.can_execute_close = report.all_required_complete
        && !report.refresh_required
        && report.origin_confirmed
        && !has_blocking_exc
        && !has_open_warn
        && !has_blocking_provider;
    report.allowed_actions = compute_allowed_actions(
        perms,
        report.can_execute_close,
        has_open_warn,
        has_unknown_outcome,
    );
    Ok(())
}

/// Validates a v2 readiness payload against caller org, book, period, schema version,
/// and canonical `snapshot_digest` integrity.
pub fn validate_readiness_v2<'a>(
    report: &'a MonthCloseReadinessV2,
    expected_org: &str,
    expected_book: &str,
    expected_period: &str,
) -> Result<&'a MonthCloseReadinessV2, ProblemDetails> {
    if report.schema_version != READINESS_SCHEMA_V2 {
        return Err(month_close_err(
            "aifina.ledger.unsupported_readiness_version",
            format!(
                "expected readiness schema version {READINESS_SCHEMA_V2}, got {}",
                report.schema_version
            ),
            422,
        ));
    }
    if report.org_id != expected_org {
        return Err(month_close_err(
            "aifina.auth.permission_denied",
            "ERR_READINESS_ORG_MISMATCH",
            403,
        ));
    }
    if report.book_code != expected_book || report.posting_period != expected_period {
        return Err(month_close_err(
            "aifina.ledger.readiness_context_mismatch",
            format!(
                "readiness scope {}/{} does not match {expected_book}/{expected_period}",
                report.book_code, report.posting_period
            ),
            409,
        ));
    }
    let baseline_exceptions: Vec<ReadinessException> = report
        .exceptions
        .iter()
        .cloned()
        .map(|mut exc| {
            if exc.severity == PrecheckSeverity::Warning {
                match exc.status {
                    ExceptionStatus::AcknowledgedWarning => {
                        let has_valid_ack = report.acknowledgements.iter().any(|ack| {
                            ack.exception_id == exc.exception_id
                                && validate_ack_matches(
                                    &exc,
                                    ack,
                                    &report.policy_version,
                                    &report.snapshot_digest,
                                )
                                .is_ok()
                        });
                        if has_valid_ack {
                            exc.status = ExceptionStatus::Open;
                        }
                    }
                    ExceptionStatus::SupersededByNewSlice => {
                        exc.status = ExceptionStatus::Open;
                    }
                    ExceptionStatus::Open | ExceptionStatus::Resolved => {}
                }
            }
            exc
        })
        .collect();
    let expected_digest = compute_readiness_digest(
        &report.org_id,
        &report.book_code,
        &report.posting_period,
        &report.policy_version,
        &report.snapshot_version,
        &report.providers,
        &baseline_exceptions,
    )?;
    if report.snapshot_digest != expected_digest {
        return Err(month_close_err(
            "aifina.ledger.readiness_digest_mismatch",
            "ERR_READINESS_DIGEST_MISMATCH",
            409,
        ));
    }
    Ok(report)
}

/// Downgrades a legacy v1 [`PrecheckReport`] into a non-executable v2 readiness report.
///
/// Forces a fresh v2 check before month-close execution is permitted (rollback-safe).
pub fn legacy_precheck_to_readiness_v2(
    legacy: &PrecheckReport,
    org_id: &str,
    book_code: &str,
    policy_version: &str,
    as_of_date: &str,
    required_external_providers: &[ReadinessProviderKind],
    perms: ReadinessPermissions,
) -> Result<MonthCloseReadinessV2, ProblemDetails> {
    let mut providers = vec![ProviderReadinessSnapshot {
        provider: ReadinessProviderKind::LedgerPrecheck,
        required: true,
        policy_version: policy_version.to_owned(),
        boundary: ReadBoundary {
            watermark: "legacy-v1".to_owned(),
            snapshot_version: "v1".to_owned(),
            page_complete: true,
            expected_count: Some(u64::from(legacy.checks_evaluated)),
            observed_count: u64::from(legacy.checks_evaluated),
            as_of_date: as_of_date.to_owned(),
        },
        state: if legacy.findings.is_empty() {
            ProviderState::ConfirmedZero
        } else {
            ProviderState::HasFindings {
                blocking_count: u32::try_from(
                    legacy
                        .findings
                        .iter()
                        .filter(|f| f.severity == PrecheckSeverity::Blocking)
                        .count(),
                )
                .unwrap_or(u32::MAX),
                warning_count: u32::try_from(
                    legacy
                        .findings
                        .iter()
                        .filter(|f| f.severity == PrecheckSeverity::Warning)
                        .count(),
                )
                .unwrap_or(u32::MAX),
            }
        },
        count: u64::try_from(legacy.findings.len()).unwrap_or(u64::MAX),
        case_ref: None,
        assignee_role: ReadinessProviderKind::LedgerPrecheck
            .default_assignee_role()
            .to_owned(),
        details_redacted: false,
    }];

    for &kind in required_external_providers {
        if kind == ReadinessProviderKind::LedgerPrecheck {
            continue;
        }
        providers.push(ProviderReadinessSnapshot {
            provider: kind,
            required: true,
            policy_version: policy_version.to_owned(),
            boundary: ReadBoundary {
                watermark: "unknown".to_owned(),
                snapshot_version: "v1".to_owned(),
                page_complete: false,
                expected_count: None,
                observed_count: 0,
                as_of_date: as_of_date.to_owned(),
            },
            state: ProviderState::Unavailable {
                reason_code: LEGACY_V1_MISSING_COMPLETENESS.to_owned(),
            },
            count: 0,
            case_ref: None,
            assignee_role: kind.default_assignee_role().to_owned(),
            details_redacted: false,
        });
    }

    let exceptions = legacy
        .findings
        .iter()
        .enumerate()
        .map(|(i, f)| ReadinessException {
            exception_id: format!("legacy-{i}-{}", f.rule_code),
            provider: ReadinessProviderKind::LedgerPrecheck,
            severity: f.severity,
            code: f.rule_code.clone(),
            object_ref: f.object_ref.clone(),
            assignee_role: ReadinessProviderKind::LedgerPrecheck
                .default_assignee_role()
                .to_owned(),
            case_ref: None,
            finding_ref: f.finding_ref.clone(),
            status: ExceptionStatus::Open,
            resolution_note: Some(f.message.clone()),
        })
        .collect();

    let mut report = evaluate_readiness(
        org_id,
        book_code,
        &legacy.posting_period,
        policy_version,
        "legacy-v1",
        providers,
        exceptions,
        Vec::new(),
        perms,
    )?;
    report.can_execute_close = false;
    report.all_required_complete = false;
    report.refresh_required = true;
    report.origin_confirmed = false;
    report
        .allowed_actions
        .retain(|a| *a != ReadinessAction::RunMonthClose);
    Ok(report)
}
