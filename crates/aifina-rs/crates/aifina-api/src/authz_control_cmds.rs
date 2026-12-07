//! Control-plane `CommandBus` handlers for `personas.activate`, `authz.roles.clone`,
//! `authz.roles.grant`, and `personas.approvals.decide`.
//!
//! Atomicity invariant (M1): every control-plane mutation that writes to PostgreSQL validates on a
//! staged clone first, commits PostgreSQL FIRST (propagating placement/DB errors), and ONLY THEN
//! publishes the change into live in-memory `AuthzRuntime`.

use aifina_authz::{
    AdaptiveSodEngine, ApprovalDecision, PersonaId, RoleAbilityGrant, SodGovernanceMode,
    UserRoleAssignment,
};
use aifina_core::{CommandReceiptId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{CommandEnvelope, CommandReceipt};
use aifina_store_pg::{
    PlacementRouter, TenantPrologueCtx, TenantTx, TenantTxPrologue, bump_authz_rules_version_in_tx,
    persist_last_active_persona_in_tx,
};
use serde_json::{Value, json};

use crate::authz_runtime::AuthzRuntime;

pub(crate) async fn handle_control_plane_command(
    authz: &AuthzRuntime,
    router: Option<&PlacementRouter>,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    now_secs: i64,
) -> Result<Option<CommandReceipt>, ProblemDetails> {
    match cmd.command_key.as_str() {
        "personas.activate" => handle_activate_persona(authz, router, ctx, cmd, now_secs)
            .await
            .map(Some),
        "authz.roles.clone" => handle_clone_role(authz, router, ctx, cmd, now_secs)
            .await
            .map(Some),
        "authz.roles.grant" => handle_grant_role(authz, router, ctx, cmd, now_secs)
            .await
            .map(Some),
        "personas.approvals.decide" => handle_approval_decide(authz, router, ctx, cmd)
            .await
            .map(Some),
        _ => Ok(None),
    }
}

async fn handle_activate_persona(
    authz: &AuthzRuntime,
    router: Option<&PlacementRouter>,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    now_secs: i64,
) -> Result<CommandReceipt, ProblemDetails> {
    let raw_target = cmd
        .payload
        .get("targetPersona")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "missing `targetPersona`",
            )
        })?;
    let target = PersonaId::parse(raw_target).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            format!("unknown persona `{raw_target}`"),
        )
    })?;

    // M1: Serialize control-plane mutations (`stage -> PG commit -> live publish`).
    let _cp_guard = authz.lock_control_plane_write().await;

    // Stage-validate without mutating live in-memory state first.
    let (staged_read_sensitive, inject_pg_fail) = authz.with_lock(|st| {
        let mut staged_reg = st.registry.clone();
        staged_reg.activate_persona(&ctx.org_id, ctx.actor_id.as_str(), target, now_secs)?;
        let delegated_by_ai = st.ai_delegated_sessions.contains(ctx.session_id.as_str());
        let dir_scope = st
            .direction_scopes
            .get(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()))
            .cloned()
            .unwrap_or_else(|| vec!["*".to_owned()]);
        let exec_grants = st
            .executive_grants
            .get(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()))
            .cloned()
            .unwrap_or_default();
        let snap = aifina_authz::SubjectSnapshot::compile(
            &staged_reg,
            &ctx.org_id,
            ctx.actor_id.as_str(),
            ctx.actor_kind,
            delegated_by_ai,
            target,
            dir_scope,
            exec_grants,
            now_secs,
        )?;
        Ok((snap.read_sensitive, st.inject_control_plane_pg_failure))
    })?;

    if inject_pg_fail {
        return Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "injected control-plane PostgreSQL persistence failure",
        ));
    }

    // Commit PostgreSQL FIRST; fail closed if placement resolution or DB write fails.
    if let Some(router) = router {
        let route = router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let mut next_ctx = ctx.clone();
        next_ctx.active_role_id = target.as_str().to_owned();
        next_ctx.read_sensitive = staged_read_sensitive;
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
            &next_ctx,
            route.placement_epoch,
            aifina_store_pg::current_pg_sandbox_mode(),
        )
        .map_err(|e| e.to_problem_details())?;
        let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
            .await
            .map_err(|e| e.to_problem_details())?;
        persist_last_active_persona_in_tx(
            &mut tx,
            ctx.org_id.as_str(),
            ctx.actor_id.as_str(),
            target.as_str(),
        )
        .await
        .map_err(|e| e.to_problem_details())?;
        tx.commit().await.map_err(|e| e.to_problem_details())?;
    }

    // Publish to live in-memory state ONLY after PostgreSQL commit succeeded.
    let data = authz.with_lock(|st| {
        st.registry
            .activate_persona(&ctx.org_id, ctx.actor_id.as_str(), target, now_secs)?;
        let delegated_by_ai = st.ai_delegated_sessions.contains(ctx.session_id.as_str());
        let dir_scope = st
            .direction_scopes
            .get(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()))
            .cloned()
            .unwrap_or_else(|| vec!["*".to_owned()]);
        let exec_grants = st
            .executive_grants
            .get(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string()))
            .cloned()
            .unwrap_or_default();
        let snap = st.cache.get_or_refresh(
            &st.registry,
            &ctx.org_id,
            ctx.actor_id.as_str(),
            ctx.actor_kind,
            delegated_by_ai,
            target,
            &dir_scope,
            &exec_grants,
            now_secs,
        )?;
        let desc = target.spec().to_descriptor(snap.read_sensitive);
        let keys = snap.effective_mask.to_sorted_keys();
        Ok(json!({
            "activePersona": target.as_str(),
            "readSensitive": snap.read_sensitive,
            "catalogMerkleRoot": snap.catalog_merkle_root,
            "authzRulesVersion": snap.rules_version,
            "descriptor": desc,
            "effectiveAbilities": keys,
        }))
    })?;

    Ok(CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data,
        idempotency_replayed: false,
    })
}

fn parse_ability_grants(payload: &Value) -> Result<Option<Vec<RoleAbilityGrant>>, ProblemDetails> {
    let Some(arr) = payload.get("abilities").and_then(Value::as_array) else {
        return Ok(None);
    };
    let mut grants = Vec::with_capacity(arr.len());
    for item in arr {
        let ab_key = item
            .get("abilityKey")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "ability item missing `abilityKey`",
                )
            })?;
        grants.push(RoleAbilityGrant {
            ability_key: ab_key.to_owned(),
            condition_axf: item
                .get("conditionAxf")
                .and_then(Value::as_str)
                .map(str::to_owned),
        });
    }
    Ok(Some(grants))
}

async fn handle_clone_role(
    authz: &AuthzRuntime,
    router: Option<&PlacementRouter>,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    now_secs: i64,
) -> Result<CommandReceipt, ProblemDetails> {
    let source_role = cmd
        .payload
        .get("sourceRoleId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "missing `sourceRoleId`",
            )
        })?;
    let new_key = cmd
        .payload
        .get("newKey")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", "missing `newKey`")
        })?;
    let title = cmd
        .payload
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(new_key);
    let parsed_grants = parse_ability_grants(&cmd.payload)?;

    // M1: Serialize control-plane mutations (`stage -> PG commit -> live publish`) so concurrent
    // role clones/grants never stage the same `authz_rules_version` or diverge from PostgreSQL.
    let _cp_guard = authz.lock_control_plane_write().await;

    // Stage-validate on a cloned registry first (zero live mutation before PG commit!).
    let (staged_ver, inject_pg_fail) = authz.with_lock(|st| {
        let mode = st
            .governance_modes
            .get(ctx.org_id.as_str())
            .copied()
            .unwrap_or(SodGovernanceMode::ControlledMatrix);
        let mut staged = st.registry.clone();
        let role = staged.clone_role(source_role, &ctx.org_id, new_key, title)?;
        if let Some(grants) = parsed_grants.clone() {
            let _ = staged.update_custom_role_abilities(&role.id, &ctx.org_id, grants, |u| {
                AdaptiveSodEngine::check_static_role_union(mode, u).map(|_| ())
            })?;
        }
        Ok((
            staged.rules_version(&ctx.org_id),
            st.inject_control_plane_pg_failure,
        ))
    })?;

    if inject_pg_fail {
        return Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "injected control-plane PostgreSQL persistence failure",
        ));
    }

    // Persist authz_rules_version to PostgreSQL FIRST before publishing in memory!
    bump_rules_ver_in_pg(router, ctx, staged_ver, now_secs, "role_clone").await?;

    let (cloned, rules_ver) = authz.with_lock(|st| {
        let mode = st
            .governance_modes
            .get(ctx.org_id.as_str())
            .copied()
            .unwrap_or(SodGovernanceMode::ControlledMatrix);
        let mut role = st
            .registry
            .clone_role(source_role, &ctx.org_id, new_key, title)?;
        if let Some(grants) = parsed_grants {
            role =
                st.registry
                    .update_custom_role_abilities(&role.id, &ctx.org_id, grants, |u| {
                        AdaptiveSodEngine::check_static_role_union(mode, u).map(|_| ())
                    })?;
        }
        let ver = st.registry.rules_version(&ctx.org_id);
        Ok((role, ver))
    })?;

    Ok(CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 201,
        data: json!({
            "role": cloned,
            "authzRulesVersion": rules_ver,
        }),
        idempotency_replayed: false,
    })
}

async fn handle_grant_role(
    authz: &AuthzRuntime,
    router: Option<&PlacementRouter>,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    now_secs: i64,
) -> Result<CommandReceipt, ProblemDetails> {
    let target_user = cmd
        .payload
        .get("userId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", "missing `userId`")
        })?;
    let role_id = cmd
        .payload
        .get("roleId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", "missing `roleId`")
        })?;
    let valid_to = cmd.payload.get("validToSecs").and_then(Value::as_i64);
    let reason = cmd
        .payload
        .get("grantReason")
        .and_then(Value::as_str)
        .unwrap_or("role_grant")
        .to_owned();

    let assignment_id = PrefixedUlid::generate("asn").map_or_else(
        |_| format!("asn_{target_user}_{now_secs}"),
        |u| u.to_string(),
    );
    let assignment = UserRoleAssignment {
        id: assignment_id,
        org_id: ctx.org_id.clone(),
        user_id: target_user.to_owned(),
        role_id: role_id.to_owned(),
        valid_from_secs: now_secs - 1,
        valid_to_secs: valid_to,
        granted_by: ctx.actor_id.to_string(),
        grant_reason: reason,
    };

    // M1: Serialize `stage -> PG monotonic CAS commit -> live publish` so concurrent grants never
    // stage the same `authz_rules_version` or diverge from PostgreSQL persisted rules version!
    let _cp_guard = authz.lock_control_plane_write().await;

    // Stage-validate on cloned registry first so a failed PG write leaves ZERO published grant.
    let (staged_ver, inject_pg_fail) = authz.with_lock(|st| {
        let mode = st
            .governance_modes
            .get(ctx.org_id.as_str())
            .copied()
            .unwrap_or(SodGovernanceMode::ControlledMatrix);
        let mut staged = st.registry.clone();
        let ver = staged.grant_role_to_user(assignment.clone(), |u| {
            AdaptiveSodEngine::check_static_role_union(mode, u).map(|_| ())
        })?;
        Ok((ver, st.inject_control_plane_pg_failure))
    })?;

    if inject_pg_fail {
        return Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "injected control-plane PostgreSQL persistence failure",
        ));
    }

    // Commit PostgreSQL authz_rules_version FIRST!
    bump_rules_ver_in_pg(router, ctx, staged_ver, now_secs, "role_grant").await?;

    // Publish grant into live in-memory registry ONLY after PostgreSQL commit succeeded.
    let new_ver = authz.with_lock(|st| {
        let mode = st
            .governance_modes
            .get(ctx.org_id.as_str())
            .copied()
            .unwrap_or(SodGovernanceMode::ControlledMatrix);
        st.registry.grant_role_to_user(assignment, |u| {
            AdaptiveSodEngine::check_static_role_union(mode, u).map(|_| ())
        })
    })?;

    Ok(CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 201,
        data: json!({
            "granted": true,
            "userId": target_user,
            "roleId": role_id,
            "authzRulesVersion": new_ver,
        }),
        idempotency_replayed: false,
    })
}

async fn handle_approval_decide(
    authz: &AuthzRuntime,
    router: Option<&PlacementRouter>,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
) -> Result<CommandReceipt, ProblemDetails> {
    let approval_id = cmd
        .payload
        .get("approvalId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", "missing `approvalId`")
        })?;
    let op_digest = cmd
        .payload
        .get("operationDigest")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "missing `operationDigest`",
            )
        })?;
    let decision = match cmd.payload.get("decision").and_then(Value::as_str) {
        Some("approve") => ApprovalDecision::Approve,
        Some("reject") => ApprovalDecision::Reject,
        _ => {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "`decision` must be `approve` or `reject`",
            ));
        }
    };

    // Fetch live authoritative Control Plane partner staff_epochs for BOTH first_approver
    // and deciding principal BEFORE executing `DualControlStore::decide` (`OPUS-Z7-08`).
    let (principal_preview, first_approver_opt) = authz.with_lock(|st| {
        let principal = st.resolve_verified_principal(ctx);
        let first = st
            .sod
            .approvals
            .list_for_org(&ctx.org_id)
            .into_iter()
            .find(|a| a.approval_id == approval_id)
            .map(|a| a.first_approver_id);
        Ok((principal, first))
    })?;
    let mut cp_live_epochs = std::collections::BTreeMap::new();
    if let Some(cp_pool) = router.and_then(|r| r.cp_pool()) {
        let mut principals = vec![principal_preview.clone()];
        if let Some(first_id) = first_approver_opt {
            principals.push(first_id);
        }
        cp_live_epochs = crate::partner_runtime::fetch_live_cp_staff_epochs(
            cp_pool,
            ctx.org_id.as_str(),
            &principals,
        )
        .await?;
        if let Some(&live_second) = cp_live_epochs.get(&principal_preview)
            && live_second == u64::MAX
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                format!(
                    "REVOKED_BY_STAFF_EPOCH: deciding principal `{principal_preview}` was revoked in Control Plane"
                ),
            ));
        }
    }

    let outcome = authz.with_lock(|st| {
        // B2: Principal is derived STRICTLY from verified TenantCtx / server session attribution,
        // NEVER from client payload fields (`onBehalfOf`, `initiatorUserId`).
        let principal = st.resolve_verified_principal(ctx);
        let mut epochs = st.staff_epochs.clone();
        epochs
            .entry(ctx.actor_id.to_string())
            .or_insert(ctx.staff_epoch);
        for (uid, ep) in &cp_live_epochs {
            epochs.insert(uid.clone(), *ep);
        }
        st.sod.approvals.decide(
            approval_id,
            &ctx.org_id,
            &principal,
            op_digest,
            decision,
            |uid| epochs.get(uid).copied().unwrap_or(1),
        )
    })?;

    Ok(CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        status_code: 200,
        data: serde_json::to_value(&outcome).unwrap_or(Value::Null),
        idempotency_replayed: false,
    })
}

async fn bump_rules_ver_in_pg(
    router: Option<&PlacementRouter>,
    ctx: &TenantCtx,
    rules_ver: u64,
    now_secs: i64,
    reason: &str,
) -> Result<(), ProblemDetails> {
    if let Some(router) = router {
        let route = router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            aifina_store_pg::current_pg_sandbox_mode(),
        )
        .map_err(|e| e.to_problem_details())?;
        let mut tx = TenantTx::begin(&route.rw_pool, TenantTxPrologue::write(prologue))
            .await
            .map_err(|e| e.to_problem_details())?;
        bump_authz_rules_version_in_tx(
            &mut tx,
            ctx.org_id.as_str(),
            None,
            i64::try_from(rules_ver).unwrap_or(i64::MAX),
            now_secs * 1000,
            reason,
        )
        .await
        .map_err(|e| e.to_problem_details())?;
        tx.commit().await.map_err(|e| e.to_problem_details())?;
    }
    Ok(())
}
