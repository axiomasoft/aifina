use super::*;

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

pub(super) async fn handle_clone_role(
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

pub(super) async fn handle_grant_role(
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
