//! Unified 5-phase `EntitlementStateMachine` (`ACTIVE`, `GRACE_FULL`,
//! `LEGACY_STATUTORY_COMPLETION`, `EXPIRED_READ_EXPORT_ONLY`, `READ_ONLY_DETERMINISTIC` +
//! protective `TAMPER_FAIL_CLOSED`), server-side operation classification registry, and
//! RFC 9457 `402` vs `403` separation (`INV-BILL-2`).

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, ProblemViolation};
use aifina_ports::EntitlementMode;
use serde::{Deserialize, Serialize};

use crate::clock_guard::{ClockAnchorCheckInput, ClockGuardVerdict, MonotonicClockGuard};
use crate::envelope_codec::EnvelopePayloadV1;
use crate::hw_quorum_shamir::HwTraitKind;
pub use crate::op_registry::{
    OperationLicenseClass, classify_command_operation, classify_http_operation,
    extract_period_ym_from_epoch_secs, parse_period_ym,
};
use crate::three_plane_evaluator::{ThreePlaneEvaluator, ThreePlaneVerdict};

/// Exact SQL enum values stored in `cp_account_entitlement.plane_a_state` (`DDL 01 §1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlaneAState {
    /// Active valid license.
    Valid,
    /// Active license within `warnBeforeDays` of expiration.
    ExpiringWarn,
    /// Within `graceDays` after `expiresAt` (100% RW open).
    Grace,
    /// Post-grace statutory completion for periods `<= paidThroughPeriod`.
    LegacyStatutoryCompletion,
    /// Commercial expiry read/export-only (`402` on new mutations, `200` on GET/exports).
    ReadOnlyExpired,
    /// Over `maxActiveOrgs` or quota read-only (`402` on new mutations, `200` on GET/exports).
    ReadOnlyOverQuota,
    /// Conflicting payload with identical `envelopeSeq` (`402`/`409` on mutations).
    EnvelopeConflictQuarantine,
    /// Cryptographic signature tamper or clock rollback `> 300s` (`403` fail-closed).
    TamperFailClosed,
}

impl PlaneAState {
    /// Returns the exact SQL check-constraint string in `cp_account_entitlement.plane_a_state`.
    #[must_use]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::Valid => "VALID",
            Self::ExpiringWarn => "EXPIRING_WARN",
            Self::Grace => "GRACE",
            Self::LegacyStatutoryCompletion => "LEGACY_STATUTORY_COMPLETION",
            Self::ReadOnlyExpired => "READ_ONLY_EXPIRED",
            Self::ReadOnlyOverQuota => "READ_ONLY_OVER_QUOTA",
            Self::EnvelopeConflictQuarantine => "ENVELOPE_CONFLICT_QUARANTINE",
            Self::TamperFailClosed => "TAMPER_FAIL_CLOSED",
        }
    }

    /// Parses SQL `plane_a_state` text.
    #[must_use]
    pub fn parse_sql_str(s: &str) -> Option<Self> {
        match s {
            "VALID" => Some(Self::Valid),
            "EXPIRING_WARN" => Some(Self::ExpiringWarn),
            "GRACE" => Some(Self::Grace),
            "LEGACY_STATUTORY_COMPLETION" => Some(Self::LegacyStatutoryCompletion),
            "READ_ONLY_EXPIRED" => Some(Self::ReadOnlyExpired),
            "READ_ONLY_OVER_QUOTA" => Some(Self::ReadOnlyOverQuota),
            "ENVELOPE_CONFLICT_QUARANTINE" => Some(Self::EnvelopeConflictQuarantine),
            "TAMPER_FAIL_CLOSED" => Some(Self::TamperFailClosed),
            _ => None,
        }
    }

    /// Maps `PlaneAState` into the canonical 5-state [`EntitlementMode`] port enum.
    #[must_use]
    pub const fn to_entitlement_mode(self, hw_drift: bool) -> EntitlementMode {
        match self {
            Self::Valid | Self::ExpiringWarn => EntitlementMode::Active,
            Self::Grace => EntitlementMode::GraceFull,
            Self::LegacyStatutoryCompletion => EntitlementMode::LegacyStatutoryCompletion,
            Self::ReadOnlyExpired if !hw_drift => EntitlementMode::ExpiredReadExportOnly,
            Self::ReadOnlyExpired
            | Self::ReadOnlyOverQuota
            | Self::EnvelopeConflictQuarantine
            | Self::TamperFailClosed => EntitlementMode::ReadOnlyDeterministic,
        }
    }
}

/// Full input to evaluate license state & admission.
#[derive(Debug, Clone)]
pub struct EntitlementEvaluationInput<'a> {
    /// Verified `.axlic` payload.
    pub payload: &'a EnvelopePayloadV1,
    /// Current server Unix epoch seconds.
    pub now_secs: i64,
    /// Optional local instance ID to assert against `planeAInstance.instanceId`.
    pub expected_instance_id: Option<&'a str>,
    /// Optional local hardware traits (`3-of-5` check).
    pub local_hw_traits: Option<&'a BTreeMap<HwTraitKind, String>>,
    /// Clock anchor check input.
    pub clock_input: ClockAnchorCheckInput,
    /// Whether `ENVELOPE_CONFLICT_QUARANTINE` is persisted.
    pub persisted_conflict_quarantine: bool,
    /// Whether this org was demoted due to `maxActiveOrgs` quota (without open `close_run`).
    pub over_quota_demoted: bool,
    /// Whether all statutory periods `<= paidThroughPeriod` are already closed/completed.
    pub all_paid_periods_closed: bool,
}

/// Result of evaluating the 5-state license machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementEvaluationResult {
    /// Canonical `cp_account_entitlement.plane_a_state`.
    pub plane_a_state: PlaneAState,
    /// Canonical 5-state port enum.
    pub mode: EntitlementMode,
    /// Validated monotonic clock HWM (to persist in `lic_clock_anchor` + `lic_state`).
    pub next_clock_hwm_secs: i64,
    /// Detailed 3-plane verdict.
    pub verdict: ThreePlaneVerdict,
    /// Machine reason (`VALID`, `WARN_EXPIRING`, `GRACE`, `LEGACY_STATUTORY_COMPLETION`, `HW_DRIFT`, `OVER_QUOTA`, `CONFLICT_QUARANTINE`, `CLOCK_ROLLBACK`, `EXPIRED`).
    pub reason_code: String,
}

/// Unified 5-phase entitlement state machine (`S04.03 §5`, `INV-BILL-2`).
pub struct EntitlementStateMachine;

impl EntitlementStateMachine {
    /// Evaluates clock guard, 3 planes, and transitions into one of the canonical states.
    pub fn evaluate_state(
        input: &EntitlementEvaluationInput<'_>,
    ) -> Result<EntitlementEvaluationResult, ProblemDetails> {
        let verdict = ThreePlaneEvaluator::evaluate(
            input.payload,
            input.now_secs,
            input.expected_instance_id,
            input.local_hw_traits,
        )?;

        let next_clock_hwm_secs = match MonotonicClockGuard::evaluate(&input.clock_input) {
            ClockGuardVerdict::Valid {
                new_hwm_epoch_secs, ..
            } => new_hwm_epoch_secs,
            ClockGuardVerdict::TamperRollbackDetected { hwm_epoch_secs, .. } => {
                return Ok(EntitlementEvaluationResult {
                    plane_a_state: PlaneAState::TamperFailClosed,
                    mode: EntitlementMode::ReadOnlyDeterministic,
                    next_clock_hwm_secs: hwm_epoch_secs,
                    verdict,
                    reason_code: "CLOCK_ROLLBACK".to_owned(),
                });
            }
        };

        if input.persisted_conflict_quarantine {
            return Ok(EntitlementEvaluationResult {
                plane_a_state: PlaneAState::EnvelopeConflictQuarantine,
                mode: EntitlementMode::ReadOnlyDeterministic,
                next_clock_hwm_secs,
                verdict,
                reason_code: "ENVELOPE_CONFLICT_QUARANTINE".to_owned(),
            });
        }

        if verdict.plane_a.hw_drift {
            return Ok(EntitlementEvaluationResult {
                plane_a_state: PlaneAState::ReadOnlyExpired,
                mode: EntitlementMode::ReadOnlyDeterministic,
                next_clock_hwm_secs,
                verdict,
                reason_code: "HW_DRIFT".to_owned(),
            });
        }

        if input.over_quota_demoted {
            return Ok(EntitlementEvaluationResult {
                plane_a_state: PlaneAState::ReadOnlyOverQuota,
                mode: EntitlementMode::ReadOnlyDeterministic,
                next_clock_hwm_secs,
                verdict,
                reason_code: "OVER_QUOTA".to_owned(),
            });
        }

        let (plane_a_state, reason_code) = match verdict.plane_a.expires_at_epoch_secs {
            None => (PlaneAState::Valid, "VALID"),
            Some(exp_ts) if input.now_secs <= exp_ts => {
                if verdict
                    .plane_a
                    .warn_from_epoch_secs
                    .is_some_and(|wf| input.now_secs >= wf)
                {
                    (PlaneAState::ExpiringWarn, "WARN_EXPIRING")
                } else {
                    (PlaneAState::Valid, "VALID")
                }
            }
            Some(_)
                if verdict
                    .plane_a
                    .grace_until_epoch_secs
                    .is_some_and(|gu| input.now_secs <= gu) =>
            {
                (PlaneAState::Grace, "GRACE")
            }
            Some(_) => {
                if verdict.plane_a.paid_through_period.is_some() && !input.all_paid_periods_closed {
                    (
                        PlaneAState::LegacyStatutoryCompletion,
                        "LEGACY_STATUTORY_COMPLETION",
                    )
                } else {
                    (PlaneAState::ReadOnlyExpired, "EXPIRED")
                }
            }
        };

        let mode = plane_a_state.to_entitlement_mode(verdict.plane_a.hw_drift);
        Ok(EntitlementEvaluationResult {
            plane_a_state,
            mode,
            next_clock_hwm_secs,
            verdict,
            reason_code: reason_code.to_owned(),
        })
    }

    /// Checks whether `op` is permitted under `eval_res`.
    /// Uses `target_period_ym` (server-derived from DB/command business date) and `has_open_close_run`
    /// (from `lic_close_run_admission`) for `LEGACY_STATUTORY_COMPLETION`.
    pub fn check_operation_admission(
        eval_res: &EntitlementEvaluationResult,
        op: OperationLicenseClass,
        target_period_ym: Option<&str>,
        has_open_close_run: bool,
        package_published_at_secs: Option<i64>,
        active_tks_orgs_count: u32,
    ) -> Result<(), ProblemDetails> {
        if matches!(op, OperationLicenseClass::EntitlementDiagnostics) {
            return Ok(());
        }

        if eval_res.plane_a_state == PlaneAState::TamperFailClosed {
            return Err(ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                format!(
                    "TAMPER_FAIL_CLOSED ({}): all operations locked pending clock sync / valid re-activation",
                    eval_res.reason_code
                ),
            )
            .with_violations(vec![ProblemViolation {
                field: "planeAState".to_owned(),
                code: "TAMPER_FAIL_CLOSED".to_owned(),
                message: "Node is in TAMPER_FAIL_CLOSED state.".to_owned(),
            }]));
        }

        match op {
            OperationLicenseClass::EntitlementDiagnostics
            | OperationLicenseClass::ReadOrExport
            | OperationLicenseClass::LicenseActivation
            | OperationLicenseClass::ControlPlaneNonCommercial => Ok(()),

            OperationLicenseClass::InstalledPackTaxCalculation => {
                // INV-REGC-9: installed .atcp packs compute indefinitely even if Plane B updatesUntil expired,
                // as long as Plane A is not read-only expired/quarantined.
                match eval_res.mode {
                    EntitlementMode::Active | EntitlementMode::GraceFull => {
                        ThreePlaneEvaluator::require_slot(
                            &eval_res.verdict.plane_c,
                            "app:accounting",
                        )
                    }
                    EntitlementMode::LegacyStatutoryCompletion => {
                        check_statutory_period(eval_res, None, target_period_ym, has_open_close_run)
                    }
                    EntitlementMode::ExpiredReadExportOnly
                    | EntitlementMode::ReadOnlyDeterministic => Err(read_only_grace_expired(
                        eval_res,
                        "commercial writes paused in read-only mode; reads & exports remain 200 OK",
                    )),
                }
            }

            OperationLicenseClass::PlaneBCloudDownloadOrTks => {
                match eval_res.mode {
                    EntitlementMode::Active | EntitlementMode::GraceFull => {}
                    _ => {
                        return Err(read_only_grace_expired(
                            eval_res,
                            "Plane A license expired; Plane B cloud downloads/TKS blocked (offline XML/PDF417 export remains 200 OK)",
                        ));
                    }
                }
                let is_tks = package_published_at_secs.is_none();
                ThreePlaneEvaluator::require_plane_b_for_download_or_tks(
                    &eval_res.verdict.plane_b,
                    package_published_at_secs,
                    is_tks,
                    active_tks_orgs_count,
                )
            }

            OperationLicenseClass::StatutoryCompletion { slot_hint } => match eval_res.mode {
                EntitlementMode::Active | EntitlementMode::GraceFull => {
                    if let Some(slot) = slot_hint {
                        if eval_res.verdict.plane_c.active_slots.contains(slot) {
                            return Ok(());
                        }
                        return check_slot_paid_through_fallback(
                            eval_res,
                            slot,
                            target_period_ym,
                            has_open_close_run,
                        );
                    }
                    ThreePlaneEvaluator::require_slot(&eval_res.verdict.plane_c, "app:accounting")
                }
                EntitlementMode::LegacyStatutoryCompletion => check_statutory_period(
                    eval_res,
                    slot_hint,
                    target_period_ym,
                    has_open_close_run,
                ),
                EntitlementMode::ExpiredReadExportOnly | EntitlementMode::ReadOnlyDeterministic => {
                    Err(read_only_grace_expired(
                        eval_res,
                        "statutory completion window closed; reads & exports remain 200 OK",
                    ))
                }
            },

            OperationLicenseClass::SlotScopedMutation { required_slot } => match eval_res.mode {
                EntitlementMode::Active | EntitlementMode::GraceFull => {
                    ThreePlaneEvaluator::require_slot(&eval_res.verdict.plane_c, required_slot)
                }
                EntitlementMode::LegacyStatutoryCompletion
                | EntitlementMode::ExpiredReadExportOnly
                | EntitlementMode::ReadOnlyDeterministic => {
                    if !eval_res
                        .verdict
                        .plane_c
                        .active_slots
                        .contains(required_slot)
                    {
                        return ThreePlaneEvaluator::require_slot(
                            &eval_res.verdict.plane_c,
                            required_slot,
                        );
                    }
                    Err(read_only_grace_expired(
                        eval_res,
                        "new operational mutations blocked after grace expiration; reads & exports remain 200 OK",
                    ))
                }
            },

            OperationLicenseClass::StandardCommercialMutation => match eval_res.mode {
                EntitlementMode::Active | EntitlementMode::GraceFull => {
                    ThreePlaneEvaluator::require_slot(&eval_res.verdict.plane_c, "app:accounting")
                }
                EntitlementMode::LegacyStatutoryCompletion
                | EntitlementMode::ExpiredReadExportOnly
                | EntitlementMode::ReadOnlyDeterministic => Err(read_only_grace_expired(
                    eval_res,
                    "new primary operational mutations blocked after grace expiration; reads & exports remain 200 OK",
                )),
            },
        }
    }
}

fn check_slot_paid_through_fallback(
    eval_res: &EntitlementEvaluationResult,
    slot: &str,
    target_period_ym: Option<&str>,
    has_open_close_run: bool,
) -> Result<(), ProblemDetails> {
    if has_open_close_run {
        return Ok(());
    }
    if let Some(horizon) = eval_res.verdict.plane_c.slot_paid_through.get(slot)
        && let Some(target) = target_period_ym
    {
        let h_ym = parse_period_ym(horizon)?;
        let t_ym = parse_period_ym(target)?;
        if t_ym <= h_ym {
            return Ok(());
        }
    }
    ThreePlaneEvaluator::require_slot(&eval_res.verdict.plane_c, slot)
}

fn check_statutory_period(
    eval_res: &EntitlementEvaluationResult,
    slot_hint: Option<&'static str>,
    target_period_ym: Option<&str>,
    has_open_close_run: bool,
) -> Result<(), ProblemDetails> {
    if has_open_close_run {
        return Ok(());
    }
    let Some(target) = target_period_ym else {
        return Err(read_only_grace_expired(
            eval_res,
            "LEGACY_STATUTORY_COMPLETION requires an open close_run or target period <= paidThroughPeriod",
        ));
    };
    let t_ym = parse_period_ym(target)?;
    let horizon = if let Some(slot) = slot_hint {
        if eval_res.verdict.plane_c.active_slots.contains(slot) {
            eval_res.verdict.plane_a.paid_through_period.as_deref()
        } else {
            eval_res
                .verdict
                .plane_c
                .slot_paid_through
                .get(slot)
                .map(String::as_str)
        }
    } else {
        eval_res.verdict.plane_a.paid_through_period.as_deref()
    };
    let Some(h_str) = horizon else {
        return Err(read_only_grace_expired(
            eval_res,
            "no paidThroughPeriod horizon available for statutory completion",
        ));
    };
    let h_ym = parse_period_ym(h_str)?;
    if t_ym <= h_ym {
        Ok(())
    } else {
        Err(read_only_grace_expired(
            eval_res,
            &format!(
                "target period `{target}` exceeds paidThroughPeriod `{h_str}`; only periods <= `{h_str}` may complete"
            ),
        ))
    }
}

fn read_only_grace_expired(eval_res: &EntitlementEvaluationResult, msg: &str) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.license.read_only_grace_expired",
        format!(
            "license state `{}` ({}): {msg}",
            eval_res.plane_a_state.as_sql_str(),
            eval_res.reason_code
        ),
    )
    .with_violations(vec![ProblemViolation {
        field: "planeAState".to_owned(),
        code: "read_only_grace_expired".to_owned(),
        message: msg.to_owned(),
    }])
}
