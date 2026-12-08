use super::*;

impl EntitlementStateMachine {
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
