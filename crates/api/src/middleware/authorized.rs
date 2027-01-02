use super::*;

/// Run receipt replay, licensing, write admission and the handler under the verified sandbox.
pub(super) async fn dispatch(
    state: Arc<ApiState>,
    mut request: Request,
    next: Next,
    mut ctx: PipelineRequestContext,
    route_template: String,
    preserved_fenced_claim: Option<ActiveIdempotencyClaim>,
    now_secs: i64,
) -> Response<Body> {
    let tenant_ctx = &ctx.tenant_ctx;
    if !ctx.rls_prologue.sandbox && ctx.partner_context.is_none() {
        crate::routes::bank_runtime::activate(&state, tenant_ctx);
    }
    let held_shared_pod_permit = ctx.held_shared_pod_permit;
    let method = request.method();
    let path = request.uri().path();
    // --- BARRIER 6: IdempotencyReplayProbeLayer (STRICTLY BEFORE Barrier 7!) ---
    let reconcile = |status_u16, idemp_key: &str| {
        if status_u16 == 202
            && route_ability_for_human_proof(path) == Some("bank.draft.push_unsigned")
        {
            crate::routes::bank_runtime::reconcile_replay(&state, tenant_ctx, idemp_key);
        }
    };
    let mutating = is_mutating_idempotent_route(method, path);
    let mut local_receipt = None;
    let mut idemp_tuple_info: Option<(String, String, String)> = None;
    let mut matching_preserved_claim: Option<ActiveIdempotencyClaim> = None;

    use crate::routes::sibling_saga;
    let sibling = request
        .extensions()
        .get::<aifina_bridges::sibling::saga::Subject>()
        .cloned()
        .filter(|_| {
            path == "/mcp/v1"
                || route_template == crate::routes::sibling_deals::PATH
                || route_template == crate::routes::sibling_deals::DETAIL_PATH
                || route_template == crate::routes::sibling_deals::SNAPSHOT_V2_PATH
                || route_template == crate::routes::sibling_deals::BATCH_SNAPSHOT_V2_PATH
                || route_template == crate::routes::sibling_deals::SUBSCRIPTION_SNAPSHOT_V1_PATH
                || route_template == crate::routes::sibling_deals::SUBSCRIPTION_CHANGES_V1_PATH
                || route_template == crate::routes::sibling_deals::HISTORY_V2_PATH
                || route_template == crate::routes::sibling_deals::ATTEMPT_PATH
                || route_template == crate::routes::sibling_deals::SCREENS_INVOICE_PATH
                || route_template == crate::routes::sibling_deals::GRID_WINDOW_PATH
                || route_template == crate::routes::sibling_deals::FORM_PREVIEW_PATH
                || sibling_saga::command(path).is_some()
        });
    if let Some(signed) = request
        .extensions()
        .get::<aifina_store_sqlite::adapters::sibling::attendance::Admission>()
    {
        if let Err(e) = crate::routes::attendance::check(&state, tenant_ctx, signed, now_secs).await
        {
            return jcs_problem_response(&e);
        }
    } else if let Some(cmd) = sibling_saga::command(path) {
        if let Err(e) = sibling_saga::check(
            &state,
            tenant_ctx,
            &ctx.parsed_body,
            request.headers(),
            cmd,
            now_secs,
        ) {
            return jcs_problem_response(&e);
        }
    } else if mutating
        && !inv_bill2_bypass::seat_route(&route_template)
        && path != crate::routes::procurement::PATH
    {
        let idemp_key = match required_key(request.headers()) {
            Ok(k) => k.to_owned(),
            Err(prob) => {
                return jcs_problem_response(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(tenant_ctx.correlation_id.to_string()),
                );
            }
        };

        let command_key = if ctx.rls_prologue.sandbox
            && let Some(key) = path.strip_prefix("/api/v1/metadata/commands/")
            && key.starts_with("studio.")
        {
            aifina_studio::application::overlay_sandbox::effect_topic(key, true).into_owned()
        } else {
            format!("{} {}", method.as_str(), route_template)
        };
        let mut route_params = extract_route_params(&route_template, path);
        if let Err(problem) = crate::routes::ukep::device::admit(
            &state,
            &ctx,
            &route_template,
            request.headers(),
            &mut route_params,
        ) {
            return jcs_problem_response(&problem);
        }
        if let Some(subject) = &sibling {
            route_params.insert("externalSystem".into(), subject.external_system.clone());
        }
        if path.starts_with("/api/v1/sdk/") {
            route_params.extend([
                ("actor".into(), tenant_ctx.actor_id.to_string()),
                ("role".into(), tenant_ctx.active_role_id.clone()),
                ("policy".into(), tenant_ctx.policy_epoch.to_string()),
                ("staff".into(), tenant_ctx.staff_epoch.to_string()),
                (
                    "directions".into(),
                    tenant_ctx.visible_direction_ids.clone(),
                ),
                ("sensitive".into(), tenant_ctx.read_sensitive.to_string()),
            ]);
        }
        if path == crate::workers::finbridge::PATH {
            route_params.extend([
                ("actor".into(), tenant_ctx.actor_id.to_string()),
                ("role".into(), tenant_ctx.active_role_id.clone()),
                ("policy".into(), tenant_ctx.policy_epoch.to_string()),
            ]);
        }
        if is_export_route(path) && ctx.parsed_body.get("viewKey").is_some() {
            let scoped =
                match crate::authz_queries::report_context(&state.authz, tenant_ctx, now_secs) {
                    Ok(scoped) => scoped,
                    Err(e) => return jcs_problem_response(&e),
                };
            // Bind immutable financial artifacts to the same verified disclosure scope on replay.
            route_params.extend([
                ("actor".into(), tenant_ctx.actor_id.to_string()),
                ("role".into(), tenant_ctx.active_role_id.clone()),
                ("policy".into(), tenant_ctx.policy_epoch.to_string()),
                ("directions".into(), scoped.visible_direction_ids),
                ("sensitive".into(), scoped.read_sensitive.to_string()),
                ("staff".into(), tenant_ctx.staff_epoch.to_string()),
            ]);
        }
        let query_map = canonicalize_query_map(request.uri().query());
        let is_sibling_deal_create = route_template == crate::routes::sibling_deals::PATH;
        let is_sibling_v2 = is_sibling_deal_create
            && ctx.parsed_body.get("schemaVersion").and_then(Value::as_str)
                == Some(crate::routes::sibling_deals::v2::RECEIPT_SCHEMA_V2);
        let fp_body_v2;
        let fp_body = if is_sibling_v2 {
            fp_body_v2 = crate::routes::sibling_deals::v2::fingerprint_body_v2(&ctx.parsed_body);
            &fp_body_v2
        } else {
            &ctx.parsed_body
        };
        let tuple = RequestTupleFingerprint {
            b: fp_body,
            m: method.as_str(),
            o: tenant_ctx.org_id.as_str(),
            p: &route_template,
            q: query_map,
            r: route_params,
        };
        let fingerprint = match compute_request_fingerprint(&tuple) {
            Ok(fp) => fp,
            Err(prob) => {
                return jcs_problem_response(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(tenant_ctx.correlation_id.to_string()),
                );
            }
        };

        if let Some(router) = &state.placement_router {
            match router
                .probe_idempotency_receipt(tenant_ctx, &idemp_key, &fingerprint)
                .await
            {
                Err(PgStoreError::IdempotencyPayloadMismatch) => {
                    let mut prob = ProblemDetails::from_code(
                        "aifina.idempotency.fingerprint_mismatch",
                        "Idempotency-Key reused with different {b,m,o,p,q,r} request tuple",
                    )
                    .with_instance(path)
                    .with_correlation_id(tenant_ctx.correlation_id.to_string());
                    if is_sibling_v2 {
                        prob = prob.with_status(409);
                    }
                    return jcs_problem_response(&prob);
                }
                Ok(Some(rec)) if rec.status == "COMPLETED" => {
                    let status_u16 = u16::try_from(rec.status_code.unwrap_or(200)).unwrap_or(200);
                    let mut stored_str = rec.result_json.unwrap_or_else(|| "{}".to_owned());
                    if is_sibling_deal_create {
                        stored_str =
                            match crate::routes::sibling_deals::v2::normalize_http_receipt_jcs_if_v2(
                                tenant_ctx,
                                status_u16,
                                &stored_str,
                                true,
                            ) {
                                Ok(rewritten) => rewritten,
                                Err(prob) => {
                                    return jcs_problem_response(
                                        &prob.with_instance(path).with_correlation_id(
                                            tenant_ctx.correlation_id.to_string(),
                                        ),
                                    );
                                }
                            };
                    }
                    let outcome = parse_pg_stored_receipt_outcome(status_u16, stored_str);
                    reconcile(status_u16, &idemp_key);
                    return build_replayed_response(
                        &state,
                        tenant_ctx,
                        held_shared_pod_permit,
                        request.headers(),
                        outcome,
                        rec.commit_wal_lsn.as_deref(),
                    )
                    .await;
                }
                Ok(Some(rec)) => {
                    if let Some(ref prev) = preserved_fenced_claim
                        && rec.status == "IN_PROGRESS"
                        && rec.lease_token.as_deref() == Some(prev.lease_token.as_str())
                    {
                        matching_preserved_claim = Some(prev.clone());
                    }
                    idemp_tuple_info = Some((command_key, idemp_key, fingerprint));
                }
                Ok(None) => {
                    idemp_tuple_info = Some((command_key, idemp_key, fingerprint));
                }
                Err(err) => {
                    let is_fenced = matches!(err, PgStoreError::PlacementFenced(_));
                    let prob = err
                        .to_problem_details()
                        .with_instance(path)
                        .with_correlation_id(tenant_ctx.correlation_id.to_string());
                    let mut resp = jcs_problem_response(&prob);
                    if is_fenced {
                        resp.extensions_mut().insert(FencedRetryableHint {
                            org_id: tenant_ctx.org_id.to_string(),
                            tenant_ctx: Some(tenant_ctx.clone()),
                            preserved_claim: preserved_fenced_claim,
                            held_shared_pod_permit,
                        });
                    }
                    return resp;
                }
            }
        } else if is_sibling_deal_create && let Some(host) = state.sibling.sqlite.as_deref() {
            let store = aifina_store_sqlite::adapters::sibling::deals::LocalDeals(
                host,
                now_secs.saturating_mul(1000),
            );
            match store.replay(tenant_ctx, &idemp_key, &fingerprint).await {
                Ok(Some(receipt)) => {
                    return crate::routes::sibling_deals::receipt_response(tenant_ctx, receipt);
                }
                Err(p) => return jcs_problem_response(&p),
                Ok(None) => {}
            }
            local_receipt = Some(crate::routes::sibling_deals::LocalReceipt {
                key: idemp_key,
                fingerprint,
            });
        } else {
            match state.idempotency.probe_replay(
                tenant_ctx.org_id.as_str(),
                &command_key,
                &idemp_key,
                &fingerprint,
            ) {
                Ok(ReplayProbeResult::FingerprintMismatch) => {
                    let mut prob = ProblemDetails::from_code(
                        "aifina.idempotency.fingerprint_mismatch",
                        "Idempotency-Key reused with different {b,m,o,p,q,r} request tuple",
                    )
                    .with_instance(path)
                    .with_correlation_id(tenant_ctx.correlation_id.to_string());
                    if is_sibling_v2 {
                        prob = prob.with_status(409);
                    }
                    return jcs_problem_response(&prob);
                }
                Ok(ReplayProbeResult::CompletedReplay {
                    cmd_receipt_id: _,
                    mut outcome,
                }) => {
                    if is_sibling_deal_create
                        && let StoredReceiptOutcome::UnaryJson {
                            status_code,
                            ref mut cached_response_jcs,
                        } = outcome
                    {
                        match crate::routes::sibling_deals::v2::normalize_http_receipt_jcs_if_v2(
                            tenant_ctx,
                            status_code,
                            cached_response_jcs,
                            true,
                        ) {
                            Ok(normalized) => *cached_response_jcs = normalized,
                            Err(prob) => {
                                return jcs_problem_response(
                                    &prob
                                        .with_instance(path)
                                        .with_correlation_id(tenant_ctx.correlation_id.to_string()),
                                );
                            }
                        }
                    }
                    // Immediate verbatim replay BEFORE Barrier 7 KillSwitch/LicenseGate!
                    return build_replayed_response(
                        &state,
                        tenant_ctx,
                        held_shared_pod_permit,
                        request.headers(),
                        outcome,
                        None,
                    )
                    .await;
                }
                Ok(ReplayProbeResult::MissOrInProgress) => {
                    idemp_tuple_info = Some((command_key, idemp_key, fingerprint));
                }
                Err(prob) => {
                    return jcs_problem_response(
                        &prob
                            .with_instance(path)
                            .with_correlation_id(tenant_ctx.correlation_id.to_string()),
                    );
                }
            }
        }
    }

    // --- BARRIER 7: KillSwitchAndLicenseGateLayer ---
    let _ks = match super::killswitch_guard::check_barrier_7(&state, &request, mutating, tenant_ctx)
    {
        Ok(g) => g,
        Err(r) => return r,
    };

    if !inv_bill2_bypass::exempt(&request) {
        if let Some(ref lic_store) = state.entitlement_store {
            if let Err(prob) = lic_store
                .enforce_http_admission(tenant_ctx, method.as_str(), path, &ctx.parsed_body)
                .await
            {
                return jcs_problem_response(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(tenant_ctx.correlation_id.to_string()),
                );
            }
        } else {
            let license_mode = state.entitlement_mode_for(&tenant_ctx.org_id);
            if mutating {
                match license_mode {
                    EntitlementMode::Active | EntitlementMode::GraceFull => {}
                    EntitlementMode::LegacyStatutoryCompletion
                    | EntitlementMode::ExpiredReadExportOnly
                    | EntitlementMode::ReadOnlyDeterministic => {
                        let prob = ProblemDetails::from_code(
                            "aifina.license.read_only_grace_expired",
                            format!(
                                "organization `{}` license state is {license_mode:?}",
                                tenant_ctx.org_id
                            ),
                        )
                        .with_instance(path)
                        .with_correlation_id(tenant_ctx.correlation_id.to_string());
                        return jcs_problem_response(&prob);
                    }
                }
            }
        }
    }
    // --- BARRIER 8: IdempotencyClaimLayer (TX1 claim / expired lease takeover) ---
    let idempotency_claim = if let Some(prev_claim) = matching_preserved_claim {
        Some(prev_claim)
    } else if let Some((command_key, idemp_key, fingerprint)) = idemp_tuple_info {
        let lease_ttl = state
            .config
            .lease_ttl_secs
            .unwrap_or(DEFAULT_LEASE_TTL_SECONDS);
        if let Some(router) = &state.placement_router {
            match router
                .claim_idempotency_lease_tx1(
                    tenant_ctx,
                    &state.admission_control,
                    held_shared_pod_permit,
                    &command_key,
                    &idemp_key,
                    &fingerprint,
                    now_secs,
                    lease_ttl,
                )
                .await
            {
                Ok(
                    IdempotentClaimOutcome::ClaimedFresh {
                        cmd_receipt_id,
                        lease_token,
                    }
                    | IdempotentClaimOutcome::StolenExpired {
                        cmd_receipt_id,
                        lease_token,
                    },
                ) => {
                    let parsed_id = CommandReceiptId::parse(&cmd_receipt_id)
                        .unwrap_or_else(|_| CommandReceiptId::generate());
                    Some(ActiveIdempotencyClaim {
                        command_key,
                        idempotency_key: idemp_key,
                        cmd_receipt_id: parsed_id,
                        lease_token,
                    })
                }
                Ok(IdempotentClaimOutcome::AlreadyCompleted {
                    cmd_receipt_id: _,
                    status_code,
                    mut cached_response_jcs,
                    commit_wal_lsn,
                }) => {
                    let status_u16 = u16::try_from(status_code).unwrap_or(200);
                    if route_template == crate::routes::sibling_deals::PATH {
                        cached_response_jcs =
                            match crate::routes::sibling_deals::v2::normalize_http_receipt_jcs_if_v2(
                                tenant_ctx,
                                status_u16,
                                &cached_response_jcs,
                                true,
                            ) {
                                Ok(rewritten) => rewritten,
                                Err(prob) => {
                                    return jcs_problem_response(
                                        &prob.with_instance(path).with_correlation_id(
                                            tenant_ctx.correlation_id.to_string(),
                                        ),
                                    );
                                }
                            };
                    }
                    let outcome = parse_pg_stored_receipt_outcome(status_u16, cached_response_jcs);
                    reconcile(status_u16, &idemp_key);
                    return build_replayed_response(
                        &state,
                        tenant_ctx,
                        held_shared_pod_permit,
                        request.headers(),
                        outcome,
                        commit_wal_lsn.as_deref(),
                    )
                    .await;
                }
                Ok(IdempotentClaimOutcome::AlreadyInProgress) => {
                    let prob = ProblemDetails::from_code(
                        "aifina.idempotency.command_in_progress",
                        "concurrent request with identical Idempotency-Key is in progress",
                    )
                    .with_instance(path)
                    .with_correlation_id(tenant_ctx.correlation_id.to_string());
                    return jcs_problem_response_with_headers(
                        &prob,
                        Some(IN_PROGRESS_RETRY_AFTER_SECONDS),
                        None,
                    );
                }
                Err(PgStoreError::IdempotencyPayloadMismatch) => {
                    let mut prob = ProblemDetails::from_code(
                        "aifina.idempotency.fingerprint_mismatch",
                        "Idempotency-Key reused with different {b,m,o,p,q,r} request tuple",
                    )
                    .with_instance(path)
                    .with_correlation_id(tenant_ctx.correlation_id.to_string());
                    if route_template == crate::routes::sibling_deals::PATH
                        && ctx.parsed_body.get("schemaVersion").and_then(Value::as_str)
                            == Some(crate::routes::sibling_deals::v2::RECEIPT_SCHEMA_V2)
                    {
                        prob = prob.with_status(409);
                    }
                    return jcs_problem_response(&prob);
                }
                Err(PgStoreError::OrgRateLimited) => {
                    let prob = PgStoreError::OrgRateLimited
                        .to_problem_details()
                        .with_instance(path)
                        .with_correlation_id(tenant_ctx.correlation_id.to_string());
                    return jcs_problem_response_with_headers(&prob, Some(1), None);
                }
                Err(err) => {
                    let is_fenced = matches!(err, PgStoreError::PlacementFenced(_));
                    let prob = err
                        .to_problem_details()
                        .with_instance(path)
                        .with_correlation_id(tenant_ctx.correlation_id.to_string());
                    let mut resp = jcs_problem_response(&prob);
                    if is_fenced {
                        resp.extensions_mut().insert(FencedRetryableHint {
                            org_id: tenant_ctx.org_id.to_string(),
                            tenant_ctx: Some(tenant_ctx.clone()),
                            preserved_claim: preserved_fenced_claim,
                            held_shared_pod_permit,
                        });
                    }
                    return resp;
                }
            }
        } else {
            match state.idempotency.claim_lease(
                tenant_ctx.org_id.as_str(),
                &command_key,
                &idemp_key,
                &fingerprint,
                now_secs,
                lease_ttl,
            ) {
                Ok(claimed) => Some(ActiveIdempotencyClaim {
                    command_key,
                    idempotency_key: idemp_key,
                    cmd_receipt_id: claimed.cmd_receipt_id,
                    lease_token: claimed.lease_token,
                }),
                Err(prob) => {
                    let retry_after = if prob.status == 409 {
                        Some(IN_PROGRESS_RETRY_AFTER_SECONDS)
                    } else {
                        None
                    };
                    return jcs_problem_response_with_headers(
                        &prob
                            .with_instance(path)
                            .with_correlation_id(tenant_ctx.correlation_id.to_string()),
                        retry_after,
                        None,
                    );
                }
            }
        }
    } else {
        None
    };

    ctx.idempotency_claim = idempotency_claim;
    ctx.partner_binding = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(super::strip_bearer_scheme)
        .and_then(|tok| state.lookup_partner_session_binding(tok));
    let partner_context = ctx.partner_context.clone();
    let valid_until_ms = partner_context
        .as_ref()
        .and_then(|p| p.assertion_expires_at_secs)
        .map(|s| s.saturating_mul(1000));
    if let Some(receipt) = local_receipt {
        request.extensions_mut().insert(receipt);
    }
    let f1_delivery_check = request
        .extensions()
        .get::<crate::middleware::authentication::wire::VerifiedF1Read>()
        .cloned();
    let delivery_tenant_ctx = f1_delivery_check.as_ref().map(|_| ctx.tenant_ctx.clone());
    let delivery_path = f1_delivery_check
        .as_ref()
        .map(|_| request.uri().path().to_owned());
    let span = ctx.dispatch_span();
    request.extensions_mut().insert(ctx);
    let wall_now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0i64, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let grant = crate::routes::licensing_seats::active_grant(
        inv_bill2_bypass::grant(&request),
        wall_now_secs,
    );
    let delivery_seat_grant = f1_delivery_check.as_ref().and_then(|_| grant.clone());
    let host = state.sibling.sqlite.clone();
    let dispatch = crate::partner_runtime::with_active_partner_ctx(partner_context, async move {
        if valid_until_ms.is_some() {
            aifina_store_pg::with_authz_valid_until_ms(valid_until_ms, next.run(request)).await
        } else {
            next.run(request).await
        }
    });
    let traced = tracing::Instrument::instrument(dispatch, span);
    let dispatch = aifina_store_pg::licensing::seat_lease_repo::with_seat_grant(grant, traced);
    let response = match sibling {
        Some(subject) => sibling_saga::scope(subject, host, dispatch).await,
        None => dispatch.await,
    };
    if let (Some(f1), Some(delivery_ctx)) =
        (f1_delivery_check.as_ref(), delivery_tenant_ctx.as_ref())
        && let Err(prob) = state
            .reverify_f1_delivery(delivery_ctx, f1, delivery_seat_grant.as_ref())
            .await
    {
        return jcs_problem_response(
            &prob
                .with_instance(delivery_path.unwrap_or_default())
                .with_correlation_id(delivery_ctx.correlation_id.to_string()),
        );
    }
    response
}
