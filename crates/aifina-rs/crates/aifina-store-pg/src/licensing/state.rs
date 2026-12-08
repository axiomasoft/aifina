//! PG pod licensing state evaluation, paired `(lic_clock_anchor, lic_state)` tamper checks,
//! and HTTP Barrier-7 / in-TX CommandBus enforcement.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_licensing::{
    ClockAnchorCheckInput, EntitlementEvaluationInput, EntitlementEvaluationResult,
    EntitlementStateMachine, OperationLicenseClass, PlaneAState, classify_command_operation,
    classify_http_operation, parse_and_verify_axlic,
};
use aifina_ports::EntitlementEnvelope;
use sqlx::PgPool;

use super::PgEntitlementStore;
use super::diagnostics::{PgEntitlementDiagnostics, unverified_diag};
use super::period_lookup::{
    AuthoritativePeriodTarget, has_open_close_run_for_target, resolve_authoritative_period_in_tx,
};
use super::state_cp::record_cp_tamper;
use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, TenantTxPrologue, map_sqlx_error};

#[derive(Debug)]
pub(crate) struct LoadedScopeState {
    pub scope_key: String,
    pub account_id: String,
    pub over_quota_demoted: bool,
    pub envelope_seq: i64,
    pub payload_sha256: String,
    pub signed_envelope_jcs: String,
    pub scope_plane_a_state: String,
    pub clock_hwm_epoch: i64,
    pub tamper_detected: bool,
    pub tamper_reason: Option<String>,
}

pub(crate) enum TamperOrProblem {
    Tamper {
        account_id: String,
        scope_key: String,
        hwm: i64,
        reason: String,
        problem: ProblemDetails,
    },
    Problem(ProblemDetails),
}

impl PgEntitlementStore {
    /// Resolves canonical [`EntitlementEnvelope`] for `ctx.org_id`.
    pub async fn resolve_port_envelope_for_org(
        &self,
        ctx: &TenantCtx,
    ) -> Result<EntitlementEnvelope, ProblemDetails> {
        let diag = self.diagnose_for_org(ctx, Self::now_epoch_secs()).await?;
        diag.into_port_envelope(ctx.org_id.clone())
    }

    /// Evaluates diagnostics for `ctx.org_id` at `now_secs` (persisting tamper if newly triggered).
    pub async fn diagnose_for_org(
        &self,
        ctx: &TenantCtx,
        now_secs: i64,
    ) -> Result<PgEntitlementDiagnostics, ProblemDetails> {
        let route = self
            .router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let prologue =
            TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)
                .map_err(|e| e.to_problem_details())?;
        let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::read(prologue))
            .await
            .map_err(|e| e.to_problem_details())?;
        let res = self
            .evaluate_org_in_tx(&mut tx, ctx.org_id.as_str(), now_secs)
            .await;
        let _ = tx.rollback().await;
        match res {
            Ok((diag, eval_opt, scope_opt)) => {
                if let (Some(eval), Some(scope)) = (eval_opt, scope_opt)
                    && eval.plane_a_state == PlaneAState::TamperFailClosed
                    && !scope.tamper_detected
                {
                    self.persist_tamper_on_pools(
                        &route.rw_pool,
                        &scope.account_id,
                        &scope.scope_key,
                        eval.next_clock_hwm_secs,
                        &eval.reason_code,
                        now_secs,
                    )
                    .await;
                }
                Ok(diag)
            }
            Err(e) => Err(e),
        }
    }

    /// Enforces HTTP Barrier 7 operation admission before running handlers.
    /// Resolves any statutory accounting period strictly from authoritative DB state.
    pub async fn enforce_http_admission(
        &self,
        ctx: &TenantCtx,
        method: &str,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<(), ProblemDetails> {
        if path == "/api/v1/partner/radar"
            || path == "/api/v1/partner/assertions/issue"
            || path == "/api/v1/partner/whitelabel/theme"
            || (path.starts_with("/api/v1/partner/staff/") && path.ends_with("/revoke-instant"))
            || (path.starts_with("/api/v1/partner/clients/") && path.ends_with("/handover"))
        {
            return Ok(());
        }
        let op = classify_http_operation(method, path);
        if matches!(
            op,
            OperationLicenseClass::EntitlementDiagnostics
                | OperationLicenseClass::LicenseActivation
                | OperationLicenseClass::ControlPlaneNonCommercial
        ) {
            return Ok(());
        }
        let now_secs = Self::now_epoch_secs();
        let target = AuthoritativePeriodTarget::from_http(path, body);
        let route = self
            .router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let prologue =
            TenantPrologueCtx::from_verified_tenant_ctx(ctx, route.placement_epoch, false)
                .map_err(|e| e.to_problem_details())?;
        let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::read(prologue))
            .await
            .map_err(|e| e.to_problem_details())?;
        let eval_out = self
            .check_operation_in_tx(&mut tx, ctx.org_id.as_str(), op, &target, now_secs)
            .await;
        let _ = tx.rollback().await;

        match eval_out {
            Ok(Some((scope, next_hwm, state))) if next_hwm > scope.clock_hwm_epoch => {
                let _ = sqlx::query(
                    "SELECT axioma.lic_advance_clock_or_tamper($1, $2, $3, FALSE, NULL, $4)",
                )
                .bind(&scope.scope_key)
                .bind(next_hwm)
                .bind(now_secs)
                .bind(state.as_sql_str())
                .execute(&route.rw_pool)
                .await;
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(TamperOrProblem::Tamper {
                account_id,
                scope_key,
                hwm,
                reason,
                problem,
            }) => {
                self.persist_tamper_on_pools(
                    &route.rw_pool,
                    &account_id,
                    &scope_key,
                    hwm,
                    &reason,
                    now_secs,
                )
                .await;
                Err(problem)
            }
            Err(TamperOrProblem::Problem(p)) => Err(p),
        }
    }

    /// Enforces licensing, clock guard, slots & statutory periods INSIDE an open PG write `TenantTx`.
    /// Returns the admitted license envelope sequence (`license_admission_epoch`) when bound.
    pub async fn enforce_command_in_tx(
        &self,
        tx: &mut TenantTx<'_>,
        ctx: &TenantCtx,
        command_key: &str,
        payload: &serde_json::Value,
        now_secs: i64,
    ) -> Result<Option<i64>, PgStoreError> {
        if matches!(
            command_key,
            "partner.client.handover"
                | "partner.staff.revoke_instant"
                | "partner.whitelabel.theme.update"
        ) {
            return Ok(None);
        }
        let op = classify_command_operation(command_key);
        if matches!(
            op,
            OperationLicenseClass::LicenseActivation
                | OperationLicenseClass::ControlPlaneNonCommercial
        ) {
            return Ok(None);
        }
        let target = AuthoritativePeriodTarget::from_command_payload(payload);
        match self
            .check_operation_in_tx(tx, ctx.org_id.as_str(), op, &target, now_secs)
            .await
        {
            Ok(Some((scope, next_hwm, state))) => {
                if next_hwm > scope.clock_hwm_epoch
                    || state.as_sql_str() != scope.scope_plane_a_state
                {
                    sqlx::query(
                        "SELECT axioma.lic_advance_clock_or_tamper($1, $2, $3, FALSE, NULL, $4)",
                    )
                    .bind(&scope.scope_key)
                    .bind(next_hwm)
                    .bind(now_secs)
                    .bind(state.as_sql_str())
                    .execute(tx.conn())
                    .await
                    .map_err(|e| map_sqlx_error(e, ctx.org_id.as_str()))?;
                }
                Ok(Some(scope.envelope_seq))
            }
            Ok(None) => Ok(None),
            Err(TamperOrProblem::Tamper {
                account_id,
                scope_key,
                hwm,
                reason,
                problem,
            }) => Err(PgStoreError::LicenseTamperDetected {
                account_id,
                scope_key,
                hwm,
                reason,
                problem,
            }),
            Err(TamperOrProblem::Problem(p)) => Err(PgStoreError::LicenseProblem(p)),
        }
    }

    /// Persists `TAMPER_FAIL_CLOSED` in its own committed TX after business TX rollback.
    pub async fn persist_tamper_for_org(
        &self,
        org_id: &str,
        account_id: &str,
        scope_key: &str,
        hwm: i64,
        reason: &str,
        now_secs: i64,
    ) {
        if let Ok(route) = self.router.resolve(org_id).await {
            self.persist_tamper_on_pools(
                &route.rw_pool,
                account_id,
                scope_key,
                hwm,
                reason,
                now_secs,
            )
            .await;
        }
    }

    pub(crate) async fn persist_tamper_on_pools(
        &self,
        rw_pool: &PgPool,
        account_id: &str,
        scope_key: &str,
        hwm: i64,
        reason: &str,
        now_secs: i64,
    ) {
        let _ = sqlx::query(
            "SELECT axioma.lic_advance_clock_or_tamper($1, $2, $3, TRUE, $4, 'TAMPER_FAIL_CLOSED')",
        )
        .bind(scope_key)
        .bind(hwm)
        .bind(now_secs)
        .bind(reason)
        .execute(rw_pool)
        .await;
        if let Some(cp) = self.cp_pool.as_ref() {
            let _ = record_cp_tamper(cp, account_id, scope_key, hwm, reason).await;
        }
    }

    async fn evaluate_org_in_tx(
        &self,
        tx: &mut TenantTx<'_>,
        org_id: &str,
        now_secs: i64,
    ) -> Result<
        (
            PgEntitlementDiagnostics,
            Option<EntitlementEvaluationResult>,
            Option<LoadedScopeState>,
        ),
        ProblemDetails,
    > {
        let loaded_opt = match self.load_scope_in_tx(tx, org_id).await {
            Ok(v) => v,
            Err(TamperOrProblem::Tamper { problem, .. }) => return Err(problem),
            Err(TamperOrProblem::Problem(p)) => return Err(p),
        };
        let Some(loaded) = loaded_opt else {
            return Ok((unverified_diag(org_id), None, None));
        };

        let verified = parse_and_verify_axlic(
            &loaded.signed_envelope_jcs,
            &self.config.verifying_keys,
            Some(&self.schema_validator),
        )?;
        let p = &verified.envelope.payload;
        let has_open_close_run: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.lic_close_run_admission WHERE org_id = $1 AND status = 'OPEN')",
        )
        .bind(org_id)
        .fetch_one(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;

        let eval = EntitlementStateMachine::evaluate_state(&EntitlementEvaluationInput {
            payload: p,
            now_secs,
            expected_instance_id: self.config.local_instance_id.as_deref(),
            local_hw_traits: self.config.local_hw_traits.as_ref(),
            clock_input: clock_input(&loaded, p, now_secs),
            persisted_conflict_quarantine: loaded.scope_plane_a_state
                == "ENVELOPE_CONFLICT_QUARANTINE",
            over_quota_demoted: loaded.over_quota_demoted,
            all_paid_periods_closed: !has_open_close_run
                && p.plane_a_instance.paid_through_period.is_none(),
        })?;

        let diag = PgEntitlementDiagnostics {
            org_id: org_id.to_owned(),
            account_id: Some(loaded.account_id.clone()),
            plane_a_state: eval.plane_a_state.as_sql_str().to_owned(),
            mode: eval.mode,
            envelope_seq: loaded.envelope_seq,
            payload_sha256: Some(loaded.payload_sha256.clone()),
            clock_hwm_epoch_secs: eval.next_clock_hwm_secs,
            paid_through_period: p.plane_a_instance.paid_through_period.clone(),
            slot_paid_through: p
                .plane_c_tariffler
                .slot_paid_through
                .clone()
                .unwrap_or_default(),
            active_slots: p.plane_c_tariffler.active_slots.iter().cloned().collect(),
            tariffler_policy_epoch: p.plane_c_tariffler.tariffler_policy_epoch,
            plane_b_updates_until: Some(p.plane_b_regcontent.updates_until.clone()),
            reason_code: if loaded.tamper_detected {
                loaded
                    .tamper_reason
                    .clone()
                    .unwrap_or_else(|| "TAMPER_FAIL_CLOSED".to_owned())
            } else {
                eval.reason_code.clone()
            },
            max_active_orgs: p.plane_c_tariffler.quotas.max_active_orgs,
            monthly_ai_credits_minor: p.plane_c_tariffler.quotas.monthly_ai_credits_minor.clone(),
            verified_payload: Some(p.clone()),
        };
        Ok((diag, Some(eval), Some(loaded)))
    }

    async fn check_operation_in_tx(
        &self,
        tx: &mut TenantTx<'_>,
        org_id: &str,
        op: OperationLicenseClass,
        target: &AuthoritativePeriodTarget,
        now_secs: i64,
    ) -> Result<Option<(LoadedScopeState, i64, PlaneAState)>, TamperOrProblem> {
        let Some(loaded) = self.load_scope_in_tx(tx, org_id).await? else {
            if matches!(op, OperationLicenseClass::ReadOrExport) {
                return Ok(None);
            }
            return Err(TamperOrProblem::Problem(ProblemDetails::from_code(
                "aifina.license.read_only_grace_expired",
                "no verified signed .axlic license envelope is activated for this organization",
            )));
        };

        let verified = match parse_and_verify_axlic(
            &loaded.signed_envelope_jcs,
            &self.config.verifying_keys,
            Some(&self.schema_validator),
        ) {
            Ok(v) => v,
            Err(problem) => {
                return Err(TamperOrProblem::Tamper {
                    account_id: loaded.account_id,
                    scope_key: loaded.scope_key,
                    hwm: loaded.clock_hwm_epoch,
                    reason: "INVALID_STORED_SIGNATURE".to_owned(),
                    problem,
                });
            }
        };

        let p = &verified.envelope.payload;
        let (target_period_ym, has_open_close_run) = if matches!(
            op,
            OperationLicenseClass::StatutoryCompletion { .. }
                | OperationLicenseClass::InstalledPackTaxCalculation
        ) {
            let resolved = resolve_authoritative_period_in_tx(tx, org_id, target)
                .await
                .map_err(TamperOrProblem::Problem)?;
            let has_open = has_open_close_run_for_target(tx, org_id, target, resolved.as_deref())
                .await
                .map_err(TamperOrProblem::Problem)?;
            (resolved, has_open)
        } else {
            (None, false)
        };

        let eval = EntitlementStateMachine::evaluate_state(&EntitlementEvaluationInput {
            payload: p,
            now_secs,
            expected_instance_id: self.config.local_instance_id.as_deref(),
            local_hw_traits: self.config.local_hw_traits.as_ref(),
            clock_input: clock_input(&loaded, p, now_secs),
            persisted_conflict_quarantine: loaded.scope_plane_a_state
                == "ENVELOPE_CONFLICT_QUARANTINE",
            over_quota_demoted: loaded.over_quota_demoted,
            all_paid_periods_closed: false,
        })
        .map_err(TamperOrProblem::Problem)?;

        if eval.plane_a_state == PlaneAState::TamperFailClosed {
            return Err(TamperOrProblem::Tamper {
                account_id: loaded.account_id,
                scope_key: loaded.scope_key,
                hwm: eval.next_clock_hwm_secs,
                reason: eval.reason_code.clone(),
                problem: ProblemDetails::from_code(
                    "aifina.license.clock_rollback_detected",
                    format!(
                        "TAMPER_FAIL_CLOSED ({}): clock/signature integrity check failed",
                        eval.reason_code
                    ),
                ),
            });
        }

        EntitlementStateMachine::check_operation_admission(
            &eval,
            op,
            target_period_ym.as_deref(),
            has_open_close_run,
            None,
            1,
        )
        .map_err(TamperOrProblem::Problem)?;

        let next_hwm = eval.next_clock_hwm_secs;
        let next_state = eval.plane_a_state;
        Ok(Some((loaded, next_hwm, next_state)))
    }
}

fn clock_input(
    loaded: &LoadedScopeState,
    p: &aifina_licensing::EnvelopePayloadV1,
    now_secs: i64,
) -> ClockAnchorCheckInput {
    ClockAnchorCheckInput {
        os_now_epoch_secs: now_secs,
        stored_hwm_epoch_secs: loaded.clock_hwm_epoch,
        signed_receipt_utc_secs: None,
        journal_max_posted_secs: None,
        lic_state_updated_secs: None,
        envelope_clock_anchor_secs: Some(p.plane_a_instance.monotonic_clock_anchor_epoch_sec),
        monotonic_timer_sample: None,
        persisted_tamper_detected: loaded.tamper_detected,
    }
}
