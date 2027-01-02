mod human_proof;
use super::*;
use crate::routes::sdk_extensions::WASM_PLUGIN_PATH;
use aifina_bridges::sibling::saga::Subject;
use aifina_store_sqlite::adapters::sibling::with_system;

pub(super) async fn execute_barriers_2_to_9(
    state: Arc<ApiState>,
    req: Request,
    next: Next,
    correlation_id: CommandReceiptId,
    traceparent: String,
) -> Response<Body> {
    let request_start = std::time::Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let route_template = req
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| path.clone(), |mp| mp.as_str().to_owned());

    // Public endpoints (`/healthz`, `/readyz`, `/ws/v1/intents`) bypass auth/idempotency barriers.
    if is_public_route(&path) {
        return next.run(req).await;
    }

    if matches!(path.as_str(), "/mcp/v1" | "/api/v1/ai/mcp")
        && let Some(response) =
            crate::mcp::stateless_handler::reject_transport(&method, req.headers())
    {
        return response;
    }

    if let Err(prob) =
        crate::routes::action_results::check_admission_client_version(req.headers(), &method, &path)
    {
        return jcs_problem_response(
            &prob
                .with_instance(path)
                .with_correlation_id(correlation_id.to_string()),
        );
    }

    let (mut parts, body) = req.into_parts();
    let preserved_fenced_claim = parts
        .extensions
        .remove::<PreservedFencedClaim>()
        .map(|p| p.0);

    // --- BARRIER 2: DeadlineAndSizeLayer (strict streaming <= 4 MiB, chunked-safe) ---
    let body_bytes = match read_body_bounded_streaming(body, state.config.max_body_bytes).await {
        Ok(b) => b,
        Err(prob) => {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    };

    let now_secs = current_epoch_secs(&state);

    if let Some(response) = crate::routes::sibling_revocation::handle_if_revocation_route(
        &state,
        &method,
        &path,
        &parts.headers,
        &body_bytes,
        &correlation_id,
        now_secs,
    ) {
        return response;
    }

    // --- BARRIER 3 & 4: AuthnContextLayer + PersonaContextLayer ---
    let (tenant_ctx, partner_context, distributed_epochs) = match authenticate_and_verify_persona(
        &state,
        &mut parts,
        &path,
        &body_bytes,
        correlation_id.clone(),
        now_secs,
    )
    .await
    {
        Ok(res) => res,
        Err(prob) => {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    };

    if method == Method::POST
        && (route_template.trim_end_matches('/') == WASM_PLUGIN_PATH
            || path.trim_end_matches('/') == WASM_PLUGIN_PATH)
        && !state.sdk_runtime.dev_wasm_policy().enabled
    {
        return jcs_problem_response(
            &crate::wasm_policy::dev_profile_required_error()
                .with_instance(path)
                .with_correlation_id(correlation_id.to_string()),
        );
    }

    // --- BARRIER 5: PdpAndRlsPrologueLayer ---
    // 5a. Lexical JSON scan (exempt binary CAS chunk PATCH uploads).
    let is_cas_binary_patch = method == Method::PATCH && path.starts_with("/api/v1/cas/uploads/");
    let mut parsed_body = if is_cas_binary_patch {
        Value::Null
    } else {
        match parse_json_body_strict(&body_bytes) {
            Ok(v) => v,
            Err(prob) => {
                return jcs_problem_response(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string()),
                );
            }
        }
    };

    // 5b. Recursive Boundary-Free Payload Law (body + query).
    if !is_boundary_exempt_route(method.as_str(), &path) {
        if let Err(prob) = check_boundary_free_query(parts.uri.query()) {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
        if let Err(prob) = check_boundary_free_json(&parsed_body, "") {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    }

    let f1_read = parts
        .extensions
        .get::<crate::middleware::authentication::wire::VerifiedF1Read>();
    let admission = crate::routes::treasury::admit(
        &state,
        &tenant_ctx,
        method.as_str(),
        &route_template,
        &path,
        &mut parsed_body,
        now_secs,
        f1_read,
    );
    let admission = match parts.extensions.get::<Subject>() {
        Some(s) => with_system(s.external_system.clone(), admission).await,
        None => admission.await,
    };
    if let Err(e) = admission {
        return jcs_problem_response(&e);
    }
    let bank_notice =
        if method == Method::POST && route_template == crate::routes::bank_connections::WEBHOOK {
            match crate::routes::bank_connections::verify(
                &state,
                &tenant_ctx,
                path.rsplit('/').next().unwrap_or_default(),
                &mut parts.headers,
                &mut parsed_body,
            ) {
                Ok(verified) => Some(verified),
                Err(e) => return jcs_problem_response(&e),
            }
        } else {
            None
        };
    if method == Method::POST
        && path == crate::routes::tax_regcontent::PATH
        && let Err(problem) =
            crate::routes::tax_regcontent::authorize(&state, &tenant_ctx, now_secs)
    {
        return jcs_problem_response(&problem);
    }
    if method == Method::POST
        && path == crate::routes::tax_returns::GENERATE_PATH
        && let Err(problem) =
            crate::routes::tax_returns::authorize_compile(&state, &tenant_ctx, now_secs)
    {
        return jcs_problem_response(&problem);
    }
    // Completed receipts can be returned by Barrier 6 without re-entering the command bus.
    if method == Method::POST && route_template == "/api/v1/metadata/commands/{key}" {
        let key = match Path::<String>::from_request_parts(&mut parts, &state).await {
            Ok(Path(key)) => key,
            Err(e) => {
                return jcs_problem_response(
                    &ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                        .with_status(400),
                );
            }
        };
        if let Err(error) =
            aifina_store_sqlite::adapters::finbridge::service::authorize(&tenant_ctx, &key)
        {
            return jcs_problem_response(&error);
        }
        if key == "coa.profile.bootstrap"
            && let Err(error) = aifina_store_sqlite::adapters::tax::authorize(
                &tenant_ctx,
                Some("ledger.coa.manage"),
                false,
            )
        {
            return jcs_problem_response(&error);
        }
        if let Err(problem) =
            crate::routes::studio::admit(&state, &tenant_ctx, &key, &parsed_body, now_secs)
        {
            return jcs_problem_response(&problem);
        }
        if key == aifina_store_pg::adapters::ru_tks::submission_orchestrator::SUBMIT {
            return jcs_problem_response(&aifina_store_pg::adapters::ru_tks::approval::forbidden());
        }
        if let Some(ability) = aifina_docs::adapters::legal_evidence::command_ability(&key) {
            match state.authz.evaluate_and_record_trace(
                &tenant_ctx,
                ability,
                &Default::default(),
                now_secs,
            ) {
                Ok((_, None)) => {}
                Ok((_, Some(problem))) | Err(problem) => return jcs_problem_response(&problem),
            }
        }
        if key == crate::routes::tax_regcontent::COMMAND
            && let Err(problem) =
                crate::routes::tax_regcontent::authorize(&state, &tenant_ctx, now_secs)
        {
            return jcs_problem_response(&problem);
        }
        if key == crate::routes::tax_returns::COMPILE_COMMAND
            && let Err(problem) =
                crate::routes::tax_returns::authorize_compile(&state, &tenant_ctx, now_secs)
        {
            return jcs_problem_response(&problem);
        }
        if let Err(problem) =
            aifina_config_payroll::adapters::authorize_server_egress(&tenant_ctx, &key)
        {
            return jcs_problem_response(
                &problem
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    }

    // 5c. Strip the proof token before downstream request fingerprinting.
    let human_actor_proof = match human_proof::extract(
        &state,
        &tenant_ctx,
        &mut parsed_body,
        human_proof::ProofRequest {
            method: &method,
            path: &path,
            headers: &parts.headers,
            correlation_id: &correlation_id,
            now_secs,
        },
    )
    .await
    {
        Ok(proof) => proof,
        Err(problem) => return jcs_problem_response(&problem),
    };

    // 5d. Art. 86 NK RF Tax Hygiene Barrier (`SOD-08` cross-INN ban + `ClientDirectEgressPolicy` +
    //     live Control Plane `L0` MChD 003 gateway enforcement) strictly inside Barrier 5.
    if let Err(prob) = pdp_and_rls_prologue::enforce_tax_hygiene_art86_barrier(
        &state,
        &method,
        &path,
        &tenant_ctx,
        &parsed_body,
    )
    .await
    {
        return jcs_problem_response(
            &prob
                .with_instance(path)
                .with_correlation_id(correlation_id.to_string()),
        );
    }

    // 5e. PlacementRouter + PerOrgTokenBucket Admission (resolves authoritative placement_epoch,
    //     rejects override headers fail-closed, and bounds Shared-Pod DB concurrency <= 4 across
    //     Barriers 6, 8, and 9).
    let (_shared_pod_permit, resolved_pod_id, placement_epoch) =
        match placement_and_rate_limit::admit_placement_since(
            &state,
            &parts.headers,
            tenant_ctx.org_id.as_str(),
            request_start,
        )
        .await
        {
            Ok(res) => res,
            Err((prob, retry_after)) => {
                let is_fenced =
                    aifina_core::is_problem_code(&prob.code, "aifina.sys.placement_fenced");
                let mut resp = jcs_problem_response_with_headers(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string()),
                    retry_after,
                    None,
                );
                if is_fenced {
                    resp.extensions_mut().insert(FencedRetryableHint {
                        org_id: tenant_ctx.org_id.to_string(),
                        tenant_ctx: Some(tenant_ctx),
                        preserved_claim: preserved_fenced_claim,
                        held_shared_pod_permit: false,
                    });
                }
                return resp;
            }
        };
    let held_shared_pod_permit = _shared_pod_permit.is_some();

    // Logout and F1 read-only POST seams never mutate pod state, even while pod writes are fenced.
    if !matches!(method, Method::GET | Method::HEAD)
        && !is_f1_read_only_post_route(&method, &path)
        && path != "/api/v1/authority/claim-dr-writer"
        && !(method == Method::POST && route_template == "/api/v1/auth/bff/logout")
    {
        if state
            .is_org_authority_fenced(tenant_ctx.org_id.as_str())
            .await
        {
            let prob = ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                format!(
                    "organization `{}` is fenced for reconciliation; invoke ClaimDisasterRecoveryWriterCommand",
                    tenant_ctx.org_id
                ),
            )
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return jcs_problem_response(&prob);
        }
        // Blocker 5 defense-in-depth: never admit mutations on an unchecked (org, pod, epoch)
        // when authority enforcement is active (even if local DB claims CLEAN after an unchecked restore!).
        if state.is_authority_enforcement_enabled()
            && !state.is_org_boot_verified(
                tenant_ctx.org_id.as_str(),
                &resolved_pod_id,
                placement_epoch,
            )
        {
            let now_ms = current_epoch_secs(&state).saturating_mul(1000);
            if let Err(prob) = state
                .verify_authority_boot_admission(&tenant_ctx, placement_epoch, None, now_ms)
                .await
            {
                return jcs_problem_response(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string()),
                );
            }
        }
    }

    // 5f. Build and validate all 8 canonical `axioma.*` GUCs from verified authz + placement context,
    //     then scope `axioma.sandbox` around ALL subsequent DB barriers (Barriers 6, 7, 8, AND 9)
    //     so verified sandbox sessions can NEVER probe or claim production receipts!
    let sandbox_mode = state.is_session_sandbox(&tenant_ctx.session_id);
    let rls_prologue = match pdp_and_rls_prologue::build_validated_8guc_prologue(
        &tenant_ctx,
        sandbox_mode,
        placement_epoch,
    ) {
        Ok(p) => p,
        Err(prob) => {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    };

    let mut request = Request::from_parts(parts, Body::from(body_bytes.clone()));
    if is_cas_binary_patch {
        request
            .extensions_mut()
            .insert(RawCasChunkBytes(body_bytes));
    }
    let sandbox = rls_prologue.sandbox;
    let ctx = PipelineRequestContext {
        tenant_ctx,
        rls_prologue,
        parsed_body,
        traceparent,
        idempotency_claim: None,
        human_actor_proof,
        held_shared_pod_permit,
        partner_binding: None,
        partner_context,
        distributed_epochs,
    };
    // Boxed: the command future is large, and this function would otherwise hold it in both
    // match arms below, which overflowed 2 MiB stacks in debug builds.
    let f = authorized::dispatch(
        state,
        request,
        next,
        ctx,
        route_template,
        preserved_fenced_claim,
        now_secs,
    );
    let dispatch = Box::pin(aifina_store_pg::with_pg_sandbox_mode(
        sandbox,
        placement_guard::with_expected_placement_epoch(placement_epoch, f),
    ));
    match bank_notice {
        Some(v) => v.run(dispatch).await,
        None => dispatch.await,
    }
}
