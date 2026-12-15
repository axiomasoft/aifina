use super::*;

pub(super) async fn handle_revoke_pii_subject(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    AxumPath(subject_id): AxumPath<String>,
) -> Response<Body> {
    let body = pctx.parsed_body.clone();
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();

    if pctx.tenant_ctx.actor_kind == ActorKind::Ai {
        release_claim_best_effort(&state, &pctx).await;
        let prob = ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "pii.subject.shred is ai_forbidden = true (human execution only)",
        )
        .with_correlation_id(corr_id);
        return jcs_problem_response(&prob);
    }

    let authz = build_authz_ctx(&state, &pctx);
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("full_shred");

    // Blocker 7: Resolve registered responsible person's real name, position, and signing key.
    // Fails closed if caller is not registered (NEVER fabricates certificate references!).
    let registered_signer = match state
        .pii_vault
        .resolve_responsible_signer(pctx.tenant_ctx.actor_id.as_str())
    {
        Ok(s) => s,
        Err(e) => {
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&e.to_problem_details().with_correlation_id(corr_id));
        }
    };
    let signers = vec![registered_signer.to_rkn179_signer()];
    let signer_key = registered_signer.signing_key;

    let store = match state.pii_vault.store_for_ctx(&pctx.tenant_ctx) {
        Ok(s) => s,
        Err(e) => {
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&e.to_problem_details().with_correlation_id(corr_id));
        }
    };

    // Blocker 6 invariant: `service_for_signer` attaches the write-ahead external WORM sink
    // directly to `PiiDestructionOrchestrator`, which durably appends & fsyncs external WORM
    // history STRICTLY BEFORE committing Phase 4 DB destruction state!
    let outcome_res = with_pg_custody_context(
        pctx.tenant_ctx.clone(),
        pctx.held_shared_pod_permit,
        async {
            match store {
                ResolvedPiiVaultStore::Sqlite(s) => {
                    match state.pii_vault.service_for_signer(
                        s,
                        Arc::clone(&state.custody),
                        signer_key,
                    ) {
                        Ok(svc) => {
                            if mode == "consent_withdrawal" {
                                svc.withdraw_consent(&authz, &subject_id, signers, &corr_id, None)
                                    .await
                            } else {
                                svc.shred_subject_all_keys(
                                    &authz,
                                    &subject_id,
                                    DestructionReasonCode::ConsentRevoked215,
                                    signers,
                                    &corr_id,
                                    None,
                                )
                                .await
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
                ResolvedPiiVaultStore::Pg(p) => {
                    match state.pii_vault.service_for_signer(
                        p,
                        Arc::clone(&state.custody),
                        signer_key,
                    ) {
                        Ok(svc) => {
                            if mode == "consent_withdrawal" {
                                svc.withdraw_consent(&authz, &subject_id, signers, &corr_id, None)
                                    .await
                            } else {
                                svc.shred_subject_all_keys(
                                    &authz,
                                    &subject_id,
                                    DestructionReasonCode::ConsentRevoked215,
                                    signers,
                                    &corr_id,
                                    None,
                                )
                                .await
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
            }
        },
    )
    .await;

    match outcome_res {
        Ok(outcome) => {
            let env = SuccessEnvelope {
                data: json!({
                    "subjectId": outcome.subject.id,
                    "vaultStatus": outcome.subject.vault_status.as_sql(),
                    "actNumber": outcome.act.act_number,
                    "destroyedSlot": outcome.act.destroyed_slot.as_sql(),
                    "destroyedKeySha256": outcome.act.destroyed_key_sha256,
                    "retainActUntil": outcome.act.retain_act_until,
                    "vaulterPdfaNodeRef": outcome.act.vaulter_pdfa_node_ref,
                    "journalExtractNodeRef": outcome.act.journal_extract_node_ref,
                    "idempotentReplay": outcome.idempotent_replay,
                }),
                meta: ResponseMeta {
                    request_id: corr_id,
                    cmd_receipt_id: None,
                    idempotency_replayed: outcome.idempotent_replay,
                    policy_epoch: pctx.tenant_ctx.policy_epoch,
                    next_cursor: None,
                },
            };
            if let Some(claim) = pctx.idempotency_claim.as_ref()
                && state.placement_router.is_none()
            {
                let cached = canonicalize_jcs_string(&env).unwrap_or_else(|_| "{}".to_owned());
                let _ = state.idempotency.commit_cas(
                    pctx.tenant_ctx.org_id.as_str(),
                    &claim.command_key,
                    &claim.idempotency_key,
                    &claim.lease_token,
                    StoredReceiptOutcome::UnaryJson {
                        status_code: StatusCode::OK.as_u16(),
                        cached_response_jcs: cached,
                    },
                );
            }
            jcs_json_response(StatusCode::OK, &env, &[])
        }
        Err(err) => {
            release_claim_best_effort(&state, &pctx).await;
            jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id))
        }
    }
}

/// Registers and durably persists an Ed25519-signed [`ScheduledRetentionMandate`] issued by an
/// authenticated, MFA-verified, registered responsible human officer (`Major 6`).
pub(super) async fn handle_register_retention_mandate(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();
    let now_secs = current_epoch_secs(&state);
    let authz = build_authz_ctx(&state, &pctx);

    if let Err(err) = authz.verify_shred_actor_and_mfa() {
        release_claim_best_effort(&state, &pctx).await;
        return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
    }

    let registered_signer = match state
        .pii_vault
        .resolve_responsible_signer(pctx.tenant_ctx.actor_id.as_str())
    {
        Ok(s) => s,
        Err(err) => {
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
        }
    };

    let body = &pctx.parsed_body;
    let valid_from_secs = body
        .get("validFromSecs")
        .and_then(Value::as_i64)
        .unwrap_or(now_secs);
    let Some(valid_until_secs) = body.get("validUntilSecs").and_then(Value::as_i64) else {
        release_claim_best_effort(&state, &pctx).await;
        let prob = ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "retention mandate registration requires integer `validUntilSecs`",
        )
        .with_correlation_id(corr_id);
        return jcs_problem_response(&prob);
    };
    let mandate_id = body
        .get("mandateId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            PrefixedUlid::generate("mnd")
                .map_or_else(|_| format!("mnd_{now_secs}"), |u| u.to_string())
        });

    let mandate = if let Some(sig_hex) = body
        .get("signatureHex")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ScheduledRetentionMandate {
            mandate_id,
            org_id: pctx.tenant_ctx.org_id.clone(),
            authorized_by_officer_id: pctx.tenant_ctx.actor_id.clone(),
            valid_from_secs,
            valid_until_secs,
            signature_hex: sig_hex.to_owned(),
        }
    } else {
        match ScheduledRetentionMandate::issue_signed(
            mandate_id,
            pctx.tenant_ctx.org_id.clone(),
            pctx.tenant_ctx.actor_id.clone(),
            valid_from_secs,
            valid_until_secs,
            &registered_signer.signing_key,
        ) {
            Ok(m) => m,
            Err(err) => {
                release_claim_best_effort(&state, &pctx).await;
                return jcs_problem_response(
                    &err.to_problem_details().with_correlation_id(corr_id),
                );
            }
        }
    };

    if let Err(err) = state
        .pii_vault
        .register_retention_mandate(mandate.clone(), now_secs)
    {
        release_claim_best_effort(&state, &pctx).await;
        return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
    }

    let env = SuccessEnvelope {
        data: json!({
            "mandateId": mandate.mandate_id,
            "orgId": mandate.org_id.as_str(),
            "authorizedByOfficerId": mandate.authorized_by_officer_id.as_str(),
            "validFromSecs": mandate.valid_from_secs,
            "validUntilSecs": mandate.valid_until_secs,
            "signatureHex": mandate.signature_hex,
        }),
        meta: ResponseMeta {
            request_id: corr_id,
            cmd_receipt_id: pctx
                .idempotency_claim
                .as_ref()
                .map(|c| c.cmd_receipt_id.to_string()),
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    let cached_jcs = canonicalize_jcs_string(&env).unwrap_or_else(|_| "{}".to_owned());

    if let Some(claim) = pctx.idempotency_claim.as_ref() {
        if let Some(ref router) = state.placement_router {
            let cmd = CommandEnvelope {
                command_key: "org.pii.retention_mandate.register".to_owned(),
                idempotency_key: claim.idempotency_key.clone(),
                payload: json!({
                    "mandateId": mandate.mandate_id,
                    "authorizedByOfficerId": mandate.authorized_by_officer_id.as_str(),
                    "validFromSecs": mandate.valid_from_secs,
                    "validUntilSecs": mandate.valid_until_secs,
                }),
            };
            let bridge = HttpTx2Bridge::new(
                pctx.tenant_ctx.org_id.as_str().to_owned(),
                claim.idempotency_key.clone(),
                claim.lease_token.clone(),
                i32::from(StatusCode::CREATED.as_u16()),
                cached_jcs,
                pctx.held_shared_pod_permit,
                None,
            );
            if let Err(prob) = with_http_tx2_bridge(
                bridge.clone(),
                with_human_proof_ctx(
                    pctx.human_actor_proof.clone(),
                    state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
                ),
            )
            .await
            {
                if !aifina_core::is_problem_code(&prob.code, "aifina.sys.placement_fenced")
                    && bridge.take_committed().is_none()
                {
                    let _ = router
                        .release_idempotency_lease_tx1(
                            &pctx.tenant_ctx,
                            &state.admission_control,
                            pctx.held_shared_pod_permit,
                            &claim.idempotency_key,
                            &claim.lease_token,
                        )
                        .await;
                }
                return jcs_problem_response(&prob);
            }
        } else {
            let _ = state.idempotency.commit_cas(
                pctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
                StoredReceiptOutcome::UnaryJson {
                    status_code: StatusCode::CREATED.as_u16(),
                    cached_response_jcs: cached_jcs,
                },
            );
        }
    }

    jcs_json_response(StatusCode::CREATED, &env, &[])
}
