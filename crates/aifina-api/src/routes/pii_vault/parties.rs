use super::*;

struct PreparedPersonPartyWrite {
    party_id: String,
    party_kind: String,
    party_name: String,
    bundle: PreparedSubjectBundle,
    created_at_ms: i64,
}

pub(super) async fn handle_upsert_party(
    State(state): State<Arc<ApiState>>,
    Extension(mut pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let corr_id = pctx.tenant_ctx.correlation_id.to_string();

    // Blocker 2 & Major 7 invariant: MOVE raw `piiPayload` out of `pctx.parsed_body` directly
    // (0 extra plaintext clones!) into a drop-zeroizing guard strictly BEFORE CommandBus dispatch
    // so ZERO plaintext PII EVER enters `CommandBus`, `sys_outbox`, or `cmd_receipt`!
    let raw_pii_guard = ZeroizingJsonValueGuard::new(
        pctx.parsed_body
            .as_object_mut()
            .and_then(|obj| obj.remove("piiPayload")),
    );
    let mut payload = std::mem::replace(&mut pctx.parsed_body, Value::Null);

    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("org")
        .to_owned();
    let party_id = payload
        .get("partyId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            PrefixedUlid::generate("pty").map_or_else(
                |_| "pty_01J00000000000000000000001".to_owned(),
                |u| u.to_string(),
            )
        });

    let now_secs = current_epoch_secs(&state);
    let now_ms = now_secs.saturating_mul(1000);
    let today_utc = utc_date_from_epoch_secs(now_secs);

    let mut persisted_name = format!("Физлицо #{party_id}");
    let mut subject_id_opt = None;
    let prepared_person_write: Option<Arc<PreparedPersonPartyWrite>> = if kind == "person" {
        let subject_id = PrefixedUlid::generate("pii").map_or_else(
            |_| "pii_01J00000000000000000000001".to_owned(),
            |u| u.to_string(),
        );
        // Blocker 3 & Major 7 invariant: serialize raw `piiPayload` directly into a `Zeroizing<Vec<u8>>`
        // buffer, strictly partition statutory `CORE_PII` vs operational contacts (`phone`,
        // `mobilePhone`, `email`, `notes`, etc.) using the zeroizing parser, and immediately drop
        // the guarded raw JSON subtree!
        let raw_pii_bytes: Option<Zeroizing<Vec<u8>>> = match raw_pii_guard.as_ref() {
            Some(v) => {
                let mut buf =
                    Zeroizing::new(Vec::with_capacity(estimate_value_json_bytes(v).max(64)));
                if let Err(e) = serde_json::to_writer(&mut *buf, v) {
                    drop(raw_pii_guard);
                    release_claim_best_effort(&state, &pctx).await;
                    let prob = ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("failed to encode person piiPayload: {e}"),
                    )
                    .with_correlation_id(corr_id);
                    return jcs_problem_response(&prob);
                }
                Some(buf)
            }
            None => None,
        };
        drop(raw_pii_guard);

        let (core_bytes, operational_bytes, blind_fields) =
            match partition_person_pii_payload_bytes(raw_pii_bytes.as_deref().map(Vec::as_slice)) {
                Ok(p) => p,
                Err(err) => {
                    release_claim_best_effort(&state, &pctx).await;
                    return jcs_problem_response(
                        &err.to_problem_details().with_correlation_id(corr_id),
                    );
                }
            };
        drop(raw_pii_bytes);

        let bundle = match state.pii_vault.prepare_person_subject_bundle_for_ctx(
            &pctx.tenant_ctx,
            Arc::clone(&state.custody),
            subject_id.clone(),
            Some(party_id.clone()),
            SubjectCategory::GphContractor,
            RetentionBasis::Fz402Nk5y,
            Some("2032-01-01".to_owned()),
            true,
            false,
            core_bytes,
            operational_bytes,
            blind_fields,
            now_ms,
            today_utc,
        ) {
            Ok(b) => b,
            Err(err) => {
                release_claim_best_effort(&state, &pctx).await;
                return jcs_problem_response(
                    &err.to_problem_details().with_correlation_id(corr_id),
                );
            }
        };

        if let Some(obj) = payload.as_object_mut() {
            // Wipe raw person name from the sanitized command payload before overwriting with surrogate.
            if let Some(mut old_name) = obj.remove("name") {
                zeroize_json_value_strings(&mut old_name);
            }
            obj.insert("partyId".to_owned(), Value::String(party_id.clone()));
            obj.insert("name".to_owned(), Value::String(persisted_name.clone()));
            obj.insert("piiSubjectId".to_owned(), Value::String(subject_id.clone()));
        }
        subject_id_opt = Some(subject_id);
        Some(Arc::new(PreparedPersonPartyWrite {
            party_id: party_id.clone(),
            party_kind: "person".to_owned(),
            party_name: persisted_name.clone(),
            bundle,
            created_at_ms: now_ms,
        }))
    } else {
        drop(raw_pii_guard);
        if let Some(n) = payload.get("name").and_then(Value::as_str) {
            persisted_name = n.to_owned();
        }
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("partyId".to_owned(), Value::String(party_id.clone()));
        }
        None
    };

    let idem_key = pctx.idempotency_claim.as_ref().map_or_else(
        || format!("idem_party_upsert_{party_id}"),
        |c| c.idempotency_key.clone(),
    );

    // Blocker 2 regression fix:
    // - On PostgreSQL: attach a `PgTx2Hook` inserting `party_party` + `pii_vault_*` inside the
    //   EXACT SAME PostgreSQL TX2 transaction as `sys_outbox` + `cmd_receipt` (`201 Created`).
    //   If either party or vault subject creation fails, PG rolls back the entire transaction
    //   and releases the TX1 lease — NEVER caching a broken `201 Created`!
    // - On standalone SQLite: run CommandBus validation, then atomically persist `party_party` +
    //   `pii_vault_*` in ONE `BEGIN IMMEDIATE` transaction, and ONLY commit the `201 Created`
    //   idempotency receipt AFTER the vault subject is durably persisted!
    let cmd = CommandEnvelope {
        command_key: "org.party.upsert".to_owned(),
        idempotency_key: idem_key,
        payload,
    };
    let sanitized_response_preview = SuccessEnvelope {
        data: json!({
            "partyId": party_id,
            "kind": kind,
            "name": persisted_name,
            "piiSubjectId": subject_id_opt,
        }),
        meta: ResponseMeta {
            request_id: corr_id.clone(),
            cmd_receipt_id: pctx
                .idempotency_claim
                .as_ref()
                .map(|c| c.cmd_receipt_id.to_string()),
            idempotency_replayed: false,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    let cached_response_jcs =
        canonicalize_jcs_string(&sanitized_response_preview).unwrap_or_else(|_| "{}".to_owned());

    let pg_tx_hook: Option<PgTx2Hook> = if state.pii_vault.is_pg_backed() {
        prepared_person_write.as_ref().map(|prep| {
            let prep_arc = Arc::clone(prep);
            let hook: PgTx2Hook = Arc::new(move |tx| {
                let p = Arc::clone(&prep_arc);
                Box::pin(async move {
                    insert_person_party_and_subject_bundle_in_tx(
                        tx,
                        &p.party_id,
                        &p.party_kind,
                        &p.party_name,
                        &p.bundle.subject,
                        &p.bundle.keys,
                        &p.bundle.ciphers,
                        &p.bundle.blind_indexes,
                        p.created_at_ms,
                    )
                    .await
                })
            });
            hook
        })
    } else {
        None
    };

    let receipt = if let Some(claim) = pctx.idempotency_claim.as_ref() {
        if state.placement_router.is_some() {
            let bridge = HttpTx2Bridge::new(
                pctx.tenant_ctx.org_id.as_str().to_owned(),
                claim.idempotency_key.clone(),
                claim.lease_token.clone(),
                i32::from(StatusCode::CREATED.as_u16()),
                cached_response_jcs.clone(),
                pctx.held_shared_pod_permit,
                pg_tx_hook,
            );
            match with_http_tx2_bridge(
                bridge.clone(),
                with_human_proof_ctx(
                    pctx.human_actor_proof.clone(),
                    state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
                ),
            )
            .await
            {
                Ok(r) => r,
                Err(prob) => {
                    if !aifina_core::is_problem_code(&prob.code, "aifina.sys.placement_fenced")
                        && bridge.take_committed().is_none()
                    {
                        release_claim_best_effort(&state, &pctx).await;
                    }
                    return jcs_problem_response(&prob.with_correlation_id(corr_id));
                }
            }
        } else {
            match with_human_proof_ctx(
                pctx.human_actor_proof.clone(),
                state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
            )
            .await
            {
                Ok(r) => r,
                Err(prob) => {
                    release_claim_best_effort(&state, &pctx).await;
                    return jcs_problem_response(&prob.with_correlation_id(corr_id));
                }
            }
        }
    } else if let Some(hook) = pg_tx_hook {
        match with_pg_tx_hook(
            hook,
            with_human_proof_ctx(
                pctx.human_actor_proof.clone(),
                state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
            ),
        )
        .await
        {
            Ok(r) => r,
            Err(prob) => return jcs_problem_response(&prob.with_correlation_id(corr_id)),
        }
    } else {
        match with_human_proof_ctx(
            pctx.human_actor_proof.clone(),
            state.command_bus.dispatch(&pctx.tenant_ctx, cmd),
        )
        .await
        {
            Ok(r) => r,
            Err(prob) => return jcs_problem_response(&prob.with_correlation_id(corr_id)),
        }
    };

    // Standalone SQLite path: persist party + vault subject atomically BEFORE committing the
    // in-memory `201 Created` idempotency receipt!
    if !state.pii_vault.is_pg_backed() {
        if let Some(ref prep) = prepared_person_write
            && let Err(err) = state
                .pii_vault
                .insert_sqlite_person_party_and_subject_bundle(
                    &pctx.tenant_ctx,
                    &prep.party_id,
                    &prep.party_kind,
                    &prep.party_name,
                    &prep.bundle,
                    prep.created_at_ms,
                )
        {
            release_claim_best_effort(&state, &pctx).await;
            return jcs_problem_response(&err.to_problem_details().with_correlation_id(corr_id));
        }
        if let Some(claim) = pctx.idempotency_claim.as_ref()
            && state.placement_router.is_none()
        {
            let _ = state.idempotency.commit_cas(
                pctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
                StoredReceiptOutcome::UnaryJson {
                    status_code: StatusCode::CREATED.as_u16(),
                    cached_response_jcs,
                },
            );
        }
    }

    let env = SuccessEnvelope {
        data: json!({
            "partyId": party_id,
            "kind": kind,
            "name": persisted_name,
            "piiSubjectId": subject_id_opt,
        }),
        meta: ResponseMeta {
            request_id: corr_id,
            cmd_receipt_id: Some(receipt.cmd_receipt_id.to_string()),
            idempotency_replayed: receipt.idempotency_replayed,
            policy_epoch: pctx.tenant_ctx.policy_epoch,
            next_cursor: None,
        },
    };
    jcs_json_response(StatusCode::CREATED, &env, &[])
}
