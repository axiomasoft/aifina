//! Direct `CommandBus` / TX2 partner + delegator verification, CP `FOR SHARE` commit lock guard,
//! `Pdp::verify_prepared_at_commit`, live CP dual-control epochs, and background `run_as` revalidation.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_authz::{
    BackgroundJobStatus, BackgroundRunAsStep, DecisionEffect, Pdp, PreparedAuthzCommand,
    revalidate_background_step,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_partners::staff_epoch_revoker::PartnerEpochRepository as _;
use aifina_store_pg::{
    ActiveCpDelegation, PgPartnerEpochRepository, PgPool, PgPreCommitGuard, PgStoreError,
    PlacementRouter, acquire_cp_partner_shared_lock,
};

use super::{ActivePartnerContext, current_active_partner_ctx};
use crate::authz_runtime::AuthzRuntime;

/// Resolves the caller's active partner context (task-local -> `AuthzRuntime` session registry ->
/// live CP partner staff lookup for non-owner partner staff), enforces lane & live CP epochs +
/// transitive delegations, and returns `(Option<PgPreCommitGuard>, Option<i64> /* authz_valid_until_ms */)`.
#[allow(clippy::too_many_arguments)]
pub async fn verify_and_build_partner_commit_guard(
    authz: &AuthzRuntime,
    router: Option<&PlacementRouter>,
    ctx: &TenantCtx,
    command_key: &str,
    prepared: Option<PreparedAuthzCommand>,
    clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Result<(Option<PgPreCommitGuard>, Option<i64>), ProblemDetails> {
    let now_secs = (clock_fn)();
    let cp_pool = router.and_then(|r| r.cp_pool().cloned());
    let mut partner_ctx = current_active_partner_ctx()
        .or_else(|| authz.lookup_partner_session(ctx.session_id.as_str()));

    if partner_ctx.is_none()
        && let Some(ref cp) = cp_pool
    {
        let repo = PgPartnerEpochRepository::new(cp.clone());
        if let Some(status) = repo
            .get_live_actor_partner_status(ctx.org_id.as_str(), ctx.actor_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?
            && !status.is_direct_org_owner
        {
            let ctx_staff_ep = i64::try_from(ctx.staff_epoch).unwrap_or(i64::MAX);
            if status.firm_status != "ACTIVE"
                || status.staff_status != "ACTIVE"
                || status.grant_status != "ACTIVE"
                || !status.pool_assignment_active
                || ctx_staff_ep != status.staff_epoch
            {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.partner_staff_revoked",
                    format!(
                        "direct dispatch rejected: partner staff `{}` revoked or stale (status={}/{}/{}, pool={}, epoch {} != {})",
                        ctx.actor_id,
                        status.firm_status,
                        status.staff_status,
                        status.grant_status,
                        status.pool_assignment_active,
                        ctx_staff_ep,
                        status.staff_epoch
                    ),
                ));
            }
            partner_ctx = Some(ActivePartnerContext {
                partner_firm_id: status.partner_firm_id,
                staff_id: None,
                staff_identity_id: ctx.actor_id.to_string(),
                org_id: ctx.org_id.to_string(),
                staff_epoch: ctx_staff_ep,
                assignment_epoch: status.assignment_epoch,
                engagement_epoch: status.engagement_epoch,
                lane_role: status.active_lane_role,
                assertion_expires_at_secs: None,
            });
        }
    }

    if let Some(ref pctx) = partner_ctx {
        if let Some(exp) = pctx.assertion_expires_at_secs
            && now_secs >= exp
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "partner assertion expired prior to command dispatch",
            )
            .with_status(401));
        }
        if let Some(lane) = pctx.lane_role {
            lane.authorize_ability(command_key)
                .map_err(|e| e.to_problem_details())?;
            if let Some(ref prep) = prepared {
                lane.authorize_ability(&prep.ability_key)
                    .map_err(|e| e.to_problem_details())?;
            }
        }
        if let Some(ref cp) = cp_pool {
            let repo = PgPartnerEpochRepository::new(cp.clone());
            let live = repo
                .get_live_epochs(&pctx.partner_firm_id, &pctx.staff_identity_id, &pctx.org_id)
                .await
                .map_err(|e| e.to_problem_details())?
                .ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.auth.partner_staff_revoked",
                        "no active partner binding in CP during CommandBus dispatch",
                    )
                })?;
            live.validate_against(
                pctx.staff_epoch,
                pctx.assignment_epoch,
                pctx.engagement_epoch,
                pctx.lane_role,
            )
            .map_err(|e| e.to_problem_details())?;
        } else {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "fail-closed: Control Plane unavailable to verify partner engagement epoch before command dispatch",
            )
            .with_status(503));
        }
    }

    // Always validate transitive CP partner delegations (even after cold restart).
    let active_delegations: Vec<ActiveCpDelegation> = if let Some(ref cp) = cp_pool {
        let repo = PgPartnerEpochRepository::new(cp.clone());
        repo.validate_cp_delegations_for_actor(ctx.org_id.as_str(), ctx.actor_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?
    } else {
        Vec::new()
    };

    let valid_until_ms = partner_ctx
        .as_ref()
        .and_then(|p| p.assertion_expires_at_secs)
        .map(|s| s.saturating_mul(1000));

    let needs_guard = partner_ctx.is_some() || !active_delegations.is_empty() || prepared.is_some();
    if !needs_guard {
        return Ok((None, valid_until_ms));
    }

    let authz_clone = authz.clone();
    let ctx_clone = ctx.clone();
    let cp_for_guard = cp_pool;
    let pctx_for_guard = partner_ctx;
    let dels_for_guard = active_delegations;
    let prep_for_guard = prepared;
    let clock_for_guard = clock_fn;

    let guard: PgPreCommitGuard = Arc::new(move || {
        let authz_inner = authz_clone.clone();
        let ctx_inner = ctx_clone.clone();
        let cp_inner = cp_for_guard.clone();
        let pctx_inner = pctx_for_guard.clone();
        let dels_inner = dels_for_guard.clone();
        let prep_inner = prep_for_guard.clone();
        let clock_inner = Arc::clone(&clock_for_guard);
        Box::pin(async move {
            let mut locks = Vec::new();
            let commit_now_secs = (clock_inner)();

            if let Some(ref pctx) = pctx_inner {
                if let Some(exp) = pctx.assertion_expires_at_secs
                    && commit_now_secs >= exp
                {
                    return Err(PgStoreError::PartnerSessionRevoked(
                        "partner assertion expired before TX2 commit".to_owned(),
                    ));
                }
                if let Some(ref cp) = cp_inner {
                    let lock_tx = acquire_cp_partner_shared_lock(
                        cp,
                        &pctx.partner_firm_id,
                        &pctx.staff_identity_id,
                        &pctx.org_id,
                        pctx.staff_epoch,
                        pctx.assignment_epoch,
                        pctx.engagement_epoch,
                        pctx.lane_role,
                    )
                    .await
                    .map_err(|e| PgStoreError::PartnerSessionRevoked(e.to_string()))?;
                    locks.push(lock_tx);
                }
            }

            if let Some(ref cp) = cp_inner {
                for del in &dels_inner {
                    let del_lock = acquire_cp_partner_shared_lock(
                        cp,
                        &del.partner_firm_id,
                        &del.from_identity_id,
                        &del.org_id,
                        del.delegator_staff_epoch,
                        del.delegator_assignment_epoch,
                        del.delegator_engagement_epoch,
                        None,
                    )
                    .await
                    .map_err(|e| {
                        PgStoreError::PartnerSessionRevoked(format!(
                            "delegator `{}` revoked before TX2 commit: {e}",
                            del.from_identity_id
                        ))
                    })?;
                    locks.push(del_lock);
                }
            }

            if let Some(ref prep) = prep_inner {
                let verify_res = authz_inner.with_lock(|st| {
                    let fresh_snap = crate::authz_runtime::compile_snapshot_locked(
                        st,
                        &ctx_inner,
                        commit_now_secs,
                    )?;
                    let live_rv = st.registry.rules_version(&ctx_inner.org_id);
                    let dec = Pdp.verify_prepared_at_commit(prep, &fresh_snap, live_rv);
                    if dec.effect == DecisionEffect::Allow {
                        Ok(())
                    } else {
                        Err(dec.denial.unwrap_or_else(|| {
                            ProblemDetails::from_code(
                                "aifina.auth.permission_denied",
                                "Pdp::verify_prepared_at_commit denied at TX2 commit",
                            )
                        }))
                    }
                });
                if let Err(prob) = verify_res {
                    for ltx in locks {
                        let _ = ltx.rollback().await;
                    }
                    return Err(PgStoreError::PartnerSessionRevoked(format!(
                        "{}: {}",
                        prob.code, prob.detail
                    )));
                }
            }

            Ok(locks)
        })
    });

    Ok((Some(guard), valid_until_ms))
}

/// Resolves live Control Plane `staff_epoch` overrides (`u64::MAX` when revoked/terminated) for
/// a list of principal identity IDs on `org_id` (used for `REVOKED_BY_STAFF_EPOCH` in dual control).
pub async fn fetch_live_cp_staff_epochs(
    cp_pool: &PgPool,
    org_id: &str,
    principals: &[String],
) -> Result<BTreeMap<String, u64>, ProblemDetails> {
    let repo = PgPartnerEpochRepository::new(cp_pool.clone());
    let mut out = BTreeMap::new();
    for uid in principals {
        if let Some(status) = repo
            .get_live_actor_partner_status(org_id, uid)
            .await
            .map_err(|e| e.to_problem_details())?
        {
            out.insert(uid.clone(), status.effective_approval_staff_epoch());
        }
    }
    Ok(out)
}

/// Live CP + PDP re-validator for background `run_as` jobs (`Access 02 §1.3`, `P2.7 §3.7`).
pub async fn revalidate_background_step_live_cp(
    authz: &AuthzRuntime,
    cp_pool: &PgPool,
    ctx: &TenantCtx,
    step: &BackgroundRunAsStep,
    live_placement_epoch: i64,
    now_secs: i64,
) -> BackgroundJobStatus {
    let repo = PgPartnerEpochRepository::new(cp_pool.clone());
    if repo
        .validate_cp_delegations_for_actor(ctx.org_id.as_str(), ctx.actor_id.as_str())
        .await
        .is_err()
    {
        return BackgroundJobStatus::SuspendedAuthz;
    }
    let live_staff_epoch = match repo
        .get_live_actor_partner_status(ctx.org_id.as_str(), ctx.actor_id.as_str())
        .await
    {
        Ok(Some(st)) => st.effective_approval_staff_epoch(),
        Ok(None) => ctx.staff_epoch,
        Err(_) => return BackgroundJobStatus::SuspendedAuthz,
    };
    let Ok((snap, live_rv)) = authz.with_lock(|st| {
        let snap = crate::authz_runtime::compile_snapshot_locked(st, ctx, now_secs)?;
        let rv = st.registry.rules_version(&ctx.org_id);
        Ok((snap, rv))
    }) else {
        return BackgroundJobStatus::SuspendedAuthz;
    };
    revalidate_background_step(
        &Pdp,
        step,
        &snap,
        live_rv,
        live_staff_epoch,
        live_placement_epoch,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partner_runtime::with_active_partner_ctx;
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};

    #[tokio::test]
    async fn active_partner_context_fails_closed_when_control_plane_missing() {
        let authz = AuthzRuntime::default();
        let ctx = TenantCtx {
            tenant_id: TenantId::parse("ten_01J00000000000000000000010").unwrap(),
            org_id: OrgId::parse("org_01J00000000000000000000010").unwrap(),
            actor_id: ActorId::parse("usr_01J00000000000000000000033").unwrap(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::parse("ses_01J00000000000000000000033").unwrap(),
            active_role_id: "builtin.chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let pctx = ActivePartnerContext {
            partner_firm_id: "prt_01J00000000000000000000030".to_owned(),
            staff_id: Some("pst_01J00000000000000000000032".to_owned()),
            staff_identity_id: "usr_01J00000000000000000000033".to_owned(),
            org_id: "org_01J00000000000000000000010".to_owned(),
            staff_epoch: 1,
            assignment_epoch: 1,
            engagement_epoch: 4,
            lane_role: None,
            assertion_expires_at_secs: Some(1_900_000_000),
        };
        let Err(err) = with_active_partner_ctx(
            Some(pctx),
            verify_and_build_partner_commit_guard(
                &authz,
                None,
                &ctx,
                "ledger.entry.post",
                None,
                Arc::new(|| 1_796_600_000),
            ),
        )
        .await
        else {
            panic!("partner command without CP must fail closed");
        };
        assert_eq!(err.status, 503);
        assert_eq!(err.code, "aifina.infra.upstream_unavailable");
    }
}
