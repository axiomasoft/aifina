use super::*;

use aifina_bridges::sibling::saga::Subject;

async fn authenticate_sibling_token(
    state: &ApiState,
    headers: &axum::http::HeaderMap,
    correlation_id: CommandReceiptId,
) -> Result<(TenantCtx, Subject), ProblemDetails> {
    let sibling_hv = headers.get("X-Sibling-Token").ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "missing mandatory X-Sibling-Token header for Sibling seam",
        )
    })?;
    let token = sibling_hv.to_str().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid UTF-8 in X-Sibling-Token",
        )
    })?;
    use aifina_bridges::sibling::{SiblingAdmission, verify};
    let now_ms = state.clock_override_epoch_secs().map_or_else(
        || jiff::Timestamp::now().as_millisecond(),
        |s| s.saturating_mul(1000),
    );
    let launch = verify(
        token,
        &state.sibling_verifying_keys,
        &state.sibling.policy,
        now_ms.div_euclid(1000),
    )?;
    let (mut ctx, subject) = state.admit(launch, now_ms, correlation_id).await?;
    ctx.visible_direction_ids = state
        .authz
        .compile_snapshot_for_ctx(&ctx, now_ms.div_euclid(1000))?
        .direction_scope
        .join(",");
    Ok((ctx, subject))
}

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
    ),
    ProblemDetails,
> {
    if path.starts_with("/api/v1/metadata/commands/")
        && let Ok(Path(key)) = Path::<String>::from_request_parts(parts, state).await
    {
        aifina_store_sqlite::adapters::sibling::admit_unsigned_command(&key)?;
    }
    let headers = &parts.headers;
    // Path A: Ecosystem seams enforce their MANDATORY cryptographic scheme (ZERO fallback to Bearer!).
    if path.starts_with("/api/v1/seams/") {
        let catering = path.starts_with(crate::routes::catering::PREFIX);
        let procurement = parts.method == Method::POST && path == crate::routes::procurement::PATH;
        if procurement
            || catering
            || (parts.method == Method::POST && path == crate::routes::attendance::PATH)
        {
            let host = if procurement {
                &state.sibling.procurement.bindings
            } else if catering {
                &state.sibling.catering.bindings
            } else {
                &state.sibling.attendance
            };
            let kid = verify_axioma_wire_signature(
                headers,
                parts.method.as_str(),
                parts.uri.path_and_query().map_or(path, |q| q.as_str()),
                raw_body,
                &host.keys,
                &state.jti_replay_store,
                now_secs,
            )?;
            let (ctx, system) = host.context(state, &kid, correlation_id, now_secs)?;
            if procurement {
                parts.extensions.insert(crate::routes::procurement::admit(
                    state, &ctx, &kid, system, raw_body, now_secs,
                )?);
                return Ok((ctx, None));
            }
            if catering {
                parts.extensions.insert(
                    crate::production::catering::admit(state, &ctx, kid, path, raw_body, now_secs)
                        .await?,
                );
                return Ok((ctx, None));
            }
            parts.extensions.insert(
                aifina_store_sqlite::adapters::sibling::attendance::Admission::signed(
                    &ctx, system, raw_body,
                )?,
            );
            return Ok((ctx, None));
        }
        if path.starts_with("/api/v1/seams/sibling/") {
            let (ctx, subject) = authenticate_sibling_token(state, headers, correlation_id).await?;
            parts.extensions.insert(subject);
            return Ok((ctx, None));
        }
        // FinBridge and all other wire seams strictly require `X-Axioma-Wire-Signature` over JCS!
        let target = parts
            .uri
            .query()
            .map_or_else(|| path.to_owned(), |q| format!("{path}?{q}"));
        let kid = verify_axioma_wire_signature(
            headers,
            parts.method.as_str(),
            &target,
            raw_body,
            &state.wire_verifying_keys,
            &state.jti_replay_store,
            now_secs,
        )?;
        if path == crate::workers::finbridge::PATH {
            let ctx = crate::workers::finbridge::authenticate(
                state,
                parts,
                raw_body,
                &kid,
                correlation_id,
            )?;
            return Ok((ctx, None));
        }
        let Some(binding) = state.wire_key_bindings.get(&kid) else {
            return Err(ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "wire signature kid is not bound to an organization",
            ));
        };
        let tenant_id = binding.tenant_id.clone();
        let org_id = binding.org_id.clone();
        return Ok((
            TenantCtx {
                tenant_id,
                org_id: org_id.clone(),
                actor_id: aifina_core::ActorId::from_parts(1_700_000_000_000, 0, 99),
                actor_kind: ActorKind::Service,
                session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 99),
                active_role_id: format!("wire_seam:{kid}"),
                policy_epoch: state.current_policy_epoch(&org_id),
                staff_epoch: 1,
                correlation_id,
                visible_direction_ids: String::new(),
                read_sensitive: false,
            },
            None,
        ));
    }

    // Path B: Federated `X-Sibling-Token` Ed25519 JWS (`<= 45s`, `±5s`, JTI replay 60s, per-org `aifina_policy_epoch`).
    if headers.contains_key("X-Sibling-Token") {
        if path != "/mcp/v1" && !matches!(parts.method, Method::GET | Method::HEAD) {
            return Err(aifina_bridges::sibling::denied()
                .with_hint("Use the registered Sibling seam for writes."));
        }
        let (ctx, subject) = authenticate_sibling_token(state, headers, correlation_id).await?;
        parts.extensions.insert(subject);
        return Ok((ctx, None));
    }

    // Path C: OAuth 2.1 Bearer session token.
    let auth_header = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "missing Authorization Bearer, X-Sibling-Token, or X-Axioma-Wire-Signature",
            )
        })?;
    let token = super::strip_bearer_scheme(auth_header).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "Authorization header must use Bearer scheme",
        )
    })?;
    let session = state.lookup_bearer_session(token).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "Bearer token is unknown or expired",
        )
    })?;

    // Barrier 4: PersonaContext (`|active_persona| == 1`, live grant check, policy_epoch, staff_epoch).
    let resolved_persona =
        persona_and_entitlement::resolve_persona_and_sensitivity(state, &session, now_secs)?;
    let active_policy_epoch = state.current_policy_epoch(&session.org_id);
    if session.policy_epoch != active_policy_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            format!(
                "session policy_epoch {} != active {}",
                session.policy_epoch, active_policy_epoch
            ),
        ));
    }
    let active_staff_epoch = state.current_staff_epoch(&session.actor_id);
    if session.staff_epoch < active_staff_epoch {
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
    } else if let Some(binding) = state.lookup_partner_session_binding(token) {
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
        },
        active_partner_ctx,
    ))
}

#[cfg(test)]
mod tests {
    use super::authenticate_and_verify_persona;
    use crate::wire::WireSignatureInput;
    use crate::{ApiConfig, ApiState};
    use aifina_core::{CommandReceiptId, OrgId, TenantId};
    use ed25519_dalek::SigningKey;

    const NOW: i64 = 1_800_000_000;
    const PATH: &str = "/api/v1/seams/construction/ks-packages";

    fn signed_parts(kid: &str, nonce: &str, key: &SigningKey) -> axum::http::request::Parts {
        let header = WireSignatureInput {
            method: "POST",
            target: PATH,
            timestamp_secs: NOW,
            nonce,
            jcs_body: b"null",
        }
        .header_value(kid, key);
        axum::http::Request::builder()
            .method("POST")
            .uri(PATH)
            .header("X-Axioma-Wire-Signature", header)
            .body(())
            .expect("wire request")
            .into_parts()
            .0
    }

    #[tokio::test]
    async fn wire_kid_authenticates_only_its_bound_org() {
        let bound_tenant = TenantId::from_parts(1_700_000_000_000, 0, 9);
        let bound_org = OrgId::from_parts(1_700_000_000_000, 0, 9);
        let mut state = ApiState::new(ApiConfig::default(), Default::default());
        assert_ne!(bound_org, state.default_org_id);
        assert_ne!(bound_tenant, state.default_tenant_id);
        let bound_key = SigningKey::from_bytes(&[0x41; 32]);
        state.bind_wire_key(
            "kid-bound",
            bound_key.verifying_key(),
            bound_tenant.clone(),
            bound_org.clone(),
        );
        state.set_policy_epoch(&bound_org, 9);
        let unbound_key = SigningKey::from_bytes(&[0x42; 32]);
        state
            .wire_verifying_keys
            .insert("kid-unbound".to_owned(), unbound_key.verifying_key());

        let mut parts = signed_parts("kid-bound", "bound-org-nonce-0001", &bound_key);
        let (ctx, partner) = authenticate_and_verify_persona(
            &state,
            &mut parts,
            PATH,
            b"",
            CommandReceiptId::generate(),
            NOW,
        )
        .await
        .expect("bound kid");
        assert!(partner.is_none());
        assert_eq!(ctx.tenant_id, bound_tenant);
        assert_eq!(ctx.org_id, bound_org);
        assert_ne!(ctx.org_id, state.default_org_id);
        assert_eq!(ctx.policy_epoch, 9);
        assert_ne!(
            ctx.policy_epoch,
            state.current_policy_epoch(&state.default_org_id)
        );

        let mut parts = signed_parts("kid-unbound", "unbound-key-nonce-001", &unbound_key);
        let err = authenticate_and_verify_persona(
            &state,
            &mut parts,
            PATH,
            b"",
            CommandReceiptId::generate(),
            NOW,
        )
        .await
        .expect_err("unbound kid");
        assert_eq!(err.status, 401);
        assert_eq!(err.code, "aifina.auth.unauthenticated");
        assert!(
            err.detail.contains("not bound"),
            "crypto succeeded but the kid must not become the default org: {}",
            err.detail
        );
    }
}
