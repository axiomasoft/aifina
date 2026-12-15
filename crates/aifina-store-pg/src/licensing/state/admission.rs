use super::{
    AuthoritativePeriodTarget, OperationLicenseClass, PgEntitlementStore, PgStoreError,
    ProblemDetails, TamperOrProblem, TenantCtx, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    classify_command_operation, classify_http_operation, map_sqlx_error,
};

impl PgEntitlementStore {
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
        // Exact matched export routes were handled by the router. A prefix match
        // in the shared classifier must never exempt another mutation.
        let op = match classify_http_operation(method, path) {
            OperationLicenseClass::ReadOrExport if !matches!(method, "GET" | "HEAD") => {
                OperationLicenseClass::StandardCommercialMutation
            }
            op => op,
        };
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
            .check_operation_in_tx(&mut tx, ctx.org_id.as_str(), op, None, &target, now_secs)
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
        let target = if command_key == "ledger.month_close.run" {
            close_target(payload)
        } else {
            AuthoritativePeriodTarget::from_command_payload(payload)
        };
        match self
            .check_operation_in_tx(
                tx,
                ctx.org_id.as_str(),
                op,
                Some(command_key),
                &target,
                now_secs,
            )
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
}

// Bind the statutory lookup to the exact month consumed by the orchestrator.
fn close_target(payload: &serde_json::Value) -> AuthoritativePeriodTarget {
    AuthoritativePeriodTarget {
        period_lock_id: payload["postingPeriod"].as_str().map(str::to_owned),
        ..Default::default()
    }
}

impl PgEntitlementStore {
    pub(crate) async fn paid_close(
        &self,
        tx: &mut TenantTx<'_>,
        ctx: &TenantCtx,
        payload: &serde_json::Value,
        now: i64,
    ) -> Result<bool, PgStoreError> {
        let target = close_target(payload);
        let org = ctx.org_id.as_str();
        let Some(period) = super::resolve_authoritative_period_in_tx(tx, org, &target)
            .await
            .map_err(PgStoreError::LicenseProblem)?
        else {
            return Ok(false);
        };
        let (diag, _, _) = self
            .evaluate_org_in_tx(tx, org, now)
            .await
            .map_err(PgStoreError::LicenseProblem)?;
        Ok(diag.account_id.as_deref() == Some(ctx.tenant_id.as_str())
            && target.period_lock_id.as_ref() == Some(&period)
            && diag.paid_through_period.is_some_and(|end| period <= end))
    }
}
