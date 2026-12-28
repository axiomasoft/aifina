use super::*;
pub(crate) mod wire;

pub(super) async fn authenticate_and_verify_persona(
    state: &ApiState,
    parts: &mut axum::http::request::Parts,
    path: &str,
    raw_body: &[u8],
    correlation_id: CommandReceiptId,
    now_secs: i64,
) -> Result<
    (
        TenantCtx,
        Option<crate::partner_runtime::ActivePartnerContext>,
        Option<(aifina_store_pg::EpochPair, aifina_store_pg::EpochPair)>,
    ),
    ProblemDetails,
> {
    if path.starts_with("/api/v1/metadata/commands/")
        && let Ok(Path(key)) = Path::<String>::from_request_parts(parts, state).await
    {
        aifina_store_sqlite::adapters::sibling::admit_unsigned_command(&key)?;
    }
    // Read-only KS-2 financial result lookup (`C68c`) uses Sibling / Bearer / BFF auth
    // (never `wire_seam:{kid}` service context, so `doc.primary.read` and `policy_epoch` apply).
    let is_construction_ks_lookup =
        parts.method == Method::GET && path == crate::routes::construction::KS_PACKAGE_LOOKUP_PATH;
    if path.starts_with("/api/v1/seams/") && !is_construction_ks_lookup {
        let ctx =
            wire::authenticate(state, parts, path, raw_body, correlation_id, now_secs).await?;
        return Ok((ctx, None, None));
    }
    let headers = &parts.headers;
    // Federated `X-Axioma-Sibling-Token` (or transitional `X-Sibling-Token`) Ed25519 JWS (`<= 45s`, `±5s`, JTI replay 60s, per-org `aifina_policy_epoch`).
    if wire::extract_sibling_token_header(headers)?.is_some() {
        let is_federated_read_post =
            crate::routes::federated_reads::is_read_only_federated_post(&parts.method, path);
        if path != "/mcp/v1"
            && !is_federated_read_post
            && !matches!(parts.method, Method::GET | Method::HEAD)
        {
            return Err(
                aifina_bridges::sibling::denied().with_hint("Use the registered Sibling seam for writes.")
            );
        }
        let ctx = wire::sibling(state, parts, path, raw_body, correlation_id).await?;
        return Ok((ctx, None, None));
    }

    let (session, distributed_epochs, bearer_token_for_partner) =
        crate::router::bff_auth::resolve_auth(state, headers, &parts.method, now_secs).await?;

    // Barrier 4: PersonaContext (`|active_persona| == 1`, live grant check, policy_epoch, staff_epoch).
    let resolved_persona =
        persona_and_entitlement::resolve_persona_and_sensitivity(state, &session, now_secs)?;
    if let Some((pol, stf)) = distributed_epochs {
        let ep = &state.auth_epochs;
        ep.verify_epoch("policy", session.org_id.as_str(), pol)
            .await?;
        ep.verify_epoch("staff", session.actor_id.as_str(), stf)
            .await?;
    }
    let active_policy_epoch = state.current_policy_epoch(&session.org_id);
    if distributed_epochs.is_none() && session.policy_epoch != active_policy_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            format!(
                "session policy_epoch {} != active {}",
                session.policy_epoch, active_policy_epoch
            ),
        ));
    }
    let active_staff_epoch = state.current_staff_epoch(&session.actor_id);
    if distributed_epochs.is_none() && session.staff_epoch < active_staff_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.partner_staff_revoked",
            format!(
                "session staff_epoch {} < active {}",
                session.staff_epoch, active_staff_epoch
            ),
        ));
    }

    // Live Control Plane partner epoch check (`staff_epoch`, `assignment_epoch`, `engagement_epoch`)
    // + ConveyorRole lane isolation + transitive CP delegations (`M11`, `P2.7`).
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0i64, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let mut effective_read_sensitive = resolved_persona.read_sensitive;
    let mut active_partner_ctx: Option<crate::partner_runtime::ActivePartnerContext> = None;

    if let Some(assertion_hdr) = headers
        .get("X-Partner-Assertion")
        .and_then(|h| h.to_str().ok())
    {
        let signed: aifina_partners::assertion::SignedPartnerAssertion =
            serde_json::from_str(assertion_hdr).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.auth.unauthenticated",
                    format!("malformed X-Partner-Assertion JSON: {e}"),
                )
            })?;
        let verifier = state.partner_assertion_verifier.read().await;
        let payload = verifier
            .verify(&signed, now_secs)
            .map_err(|e| e.to_problem_details())?;
        if payload.target_org_id != session.org_id.as_str()
            || payload.staff_identity_id != session.actor_id.as_str()
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                "partner assertion target_org_id or staff_identity_id mismatch",
            ));
        }
        let Some(ref epoch_repo) = state.partner_epoch_repo else {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "partner epoch repository unavailable",
            )
            .with_status(503));
        };
        let cache_verdict = state.partner_epoch_cache.check_cached_fresh(
            &payload.partner_firm_id,
            &payload.staff_identity_id,
            &payload.target_org_id,
            payload.staff_epoch,
            payload.assignment_epoch,
            payload.engagement_epoch,
            Some(payload.lane_role),
            now_ms,
        );
        match cache_verdict {
            Some(Err(e)) => return Err(e.to_problem_details()),
            Some(Ok(())) => {}
            None => {
                use aifina_partners::staff_epoch_revoker::PartnerEpochRepository as _;
                let live = epoch_repo
                    .get_live_epochs(
                        &payload.partner_firm_id,
                        &payload.staff_identity_id,
                        &payload.target_org_id,
                    )
                    .await
                    .map_err(|e| e.to_problem_details())?
                    .ok_or_else(|| {
                        aifina_partners::PartnerError::Revoked(
                            "no active partner firm/staff/grant/pool binding".to_owned(),
                        )
                        .to_problem_details()
                    })?;
                live.validate_against(
                    payload.staff_epoch,
                    payload.assignment_epoch,
                    payload.engagement_epoch,
                    Some(payload.lane_role),
                )
                .map_err(|e| e.to_problem_details())?;
                state
                    .partner_epoch_cache
                    .record_live_observation(&live, now_ms);
            }
        }
        effective_read_sensitive =
            effective_read_sensitive && payload.lane_role.can_read_sensitive_payroll();
        active_partner_ctx = Some(crate::partner_runtime::ActivePartnerContext {
            partner_firm_id: payload.partner_firm_id.clone(),
            staff_id: Some(payload.staff_id.clone()),
            staff_identity_id: payload.staff_identity_id.clone(),
            org_id: payload.target_org_id.clone(),
            staff_epoch: payload.staff_epoch,
            assignment_epoch: payload.assignment_epoch,
            engagement_epoch: payload.engagement_epoch,
            lane_role: Some(payload.lane_role),
            assertion_expires_at_secs: Some(payload.expires_at),
        });
    } else if let Some(binding) =
        bearer_token_for_partner.and_then(|tok| state.lookup_partner_session_binding(tok))
    {
        if state.partner_epoch_repo.is_none() && state.placement_router.is_none() {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "fail-closed: partner Control Plane verification backend unavailable",
            )
            .with_status(503));
        }
        let sess_staff_i64 = i64::try_from(session.staff_epoch).unwrap_or(i64::MAX);
        let mut resolved_lane = binding.lane_role;
        match state.partner_epoch_cache.check_cached_fresh(
            &binding.partner_firm_id,
            session.actor_id.as_str(),
            session.org_id.as_str(),
            sess_staff_i64,
            binding.assignment_epoch,
            binding.engagement_epoch,
            binding.lane_role,
            now_ms,
        ) {
            Some(Err(e)) => return Err(e.to_problem_details()),
            Some(Ok(())) => {}
            None => {
                if let Some(ref epoch_repo) = state.partner_epoch_repo {
                    use aifina_partners::staff_epoch_revoker::PartnerEpochRepository as _;
                    let live = epoch_repo
                        .get_live_epochs(
                            &binding.partner_firm_id,
                            session.actor_id.as_str(),
                            session.org_id.as_str(),
                        )
                        .await
                        .map_err(|e| e.to_problem_details())?
                        .ok_or_else(|| {
                            aifina_partners::PartnerError::Revoked(
                                "no active partner firm/staff/grant/pool binding".to_owned(),
                            )
                            .to_problem_details()
                        })?;
                    live.validate_against(
                        sess_staff_i64,
                        binding.assignment_epoch,
                        binding.engagement_epoch,
                        binding.lane_role,
                    )
                    .map_err(|e| e.to_problem_details())?;
                    resolved_lane = resolved_lane.or(live.active_lane_role);
                    state
                        .partner_epoch_cache
                        .record_live_observation(&live, now_ms);
                } else if let Some(ref router) = state.placement_router {
                    router
                        .validate_partner_session_epochs(
                            &binding.partner_firm_id,
                            session.actor_id.as_str(),
                            session.org_id.as_str(),
                            sess_staff_i64,
                            binding.assignment_epoch,
                            binding.engagement_epoch,
                            binding
                                .lane_role
                                .map(aifina_partners::conveyor::ConveyorRole::as_str),
                        )
                        .await
                        .map_err(|e| e.to_problem_details())?;
                }
            }
        }
        if let Some(lane) = resolved_lane {
            effective_read_sensitive =
                effective_read_sensitive && lane.can_read_sensitive_payroll();
        }
        active_partner_ctx = Some(crate::partner_runtime::ActivePartnerContext {
            partner_firm_id: binding.partner_firm_id,
            staff_id: None,
            staff_identity_id: session.actor_id.to_string(),
            org_id: session.org_id.to_string(),
            staff_epoch: sess_staff_i64,
            assignment_epoch: binding.assignment_epoch,
            engagement_epoch: binding.engagement_epoch,
            lane_role: resolved_lane,
            assertion_expires_at_secs: None,
        });
    }

    // Transitive Control-Plane delegation verification (survives cold restarts with empty local caches).
    if let Some(ref epoch_repo) = state.partner_epoch_repo {
        epoch_repo
            .validate_cp_delegations_for_actor(session.org_id.as_str(), session.actor_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
    }

    Ok((
        TenantCtx {
            tenant_id: session.tenant_id,
            org_id: session.org_id,
            actor_id: session.actor_id,
            actor_kind: session.actor_kind,
            session_id: session.session_id,
            active_role_id: resolved_persona.active_persona,
            policy_epoch: session.policy_epoch,
            staff_epoch: session.staff_epoch,
            correlation_id,
            visible_direction_ids: session.visible_direction_ids,
            read_sensitive: effective_read_sensitive,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        },
        active_partner_ctx,
        distributed_epochs,
    ))
}

#[cfg(test)]
mod tests;
