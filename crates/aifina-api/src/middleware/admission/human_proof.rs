use super::*;
use axum::http::HeaderMap;

pub(super) struct ProofRequest<'a> {
    pub method: &'a Method,
    pub path: &'a str,
    pub headers: &'a HeaderMap,
    pub correlation_id: &'a CommandReceiptId,
    pub now_secs: i64,
}

pub(super) async fn extract(
    state: &ApiState,
    tenant_ctx: &TenantCtx,
    parsed_body: &mut Value,
    request: ProofRequest<'_>,
) -> Result<Option<HumanActorProof>, ProblemDetails> {
    let ProofRequest {
        method,
        path,
        headers,
        correlation_id,
        now_secs,
    } = request;
    // 5c. ai_forbidden barrier: ONLY interactive `ActorKind::Human` (not AI-delegated) with a
    //     fresh, bound `HumanActorProof` (`<= 300s`) may invoke external legal/banking actions.
    //     Also extract optional proof headers/fields when provided on SoD / Break-Glass routes.
    let extracted_proof_token = headers
        .get("X-Human-Actor-Proof")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            parsed_body
                .get("humanProofToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned);

    if let Some(fields) = parsed_body.as_object_mut() {
        fields.remove("humanProofToken");
    }
    let human_actor_proof = if is_ai_forbidden_route(method, path) {
        let delegated_by_ai = state
            .authz
            .with_lock(|st| {
                Ok(st
                    .ai_delegated_sessions
                    .contains(tenant_ctx.session_id.as_str()))
            })
            .unwrap_or(true);
        if tenant_ctx.actor_kind != ActorKind::Human || delegated_by_ai {
            let prob = ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!(
                    "route `{method} {path}` has ai_forbidden=true; actor_kind `{:?}` (delegated_by_ai={delegated_by_ai}) is forbidden, interactive HumanActorProof required",
                    tenant_ctx.actor_kind
                ),
            )
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return Err(prob);
        }
        let Some(ref token) = extracted_proof_token else {
            let prob = ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!(
                    "route `{method} {path}` requires a fresh HumanActorProof (X-Human-Actor-Proof or humanProofToken)"
                ),
            )
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return Err(prob);
        };
        let ability = route_ability_for_human_proof(path);
        if token.matches('.').count() == 2 {
            let action_cmd = ability.unwrap_or(path);
            let verified = crate::router::bff_auth::verify_and_consume_stepup_jws(
                state,
                tenant_ctx,
                action_cmd,
                parsed_body,
                token,
                now_secs,
            )
            .await
            .map_err(|p| {
                p.with_instance(path)
                    .with_correlation_id(correlation_id.to_string())
            })?;
            return Ok(Some(verified));
        }
        let Some(proof) = crate::routes::bank_payment_orders::lookup_proof(
            state,
            tenant_ctx,
            path,
            token,
            now_secs,
            parsed_body,
        ) else {
            let prob = ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof token is unknown or unverified",
            )
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return Err(prob);
        };
        let trusted_ev = state
            .authz
            .with_lock(|st| Ok(st.trusted_mfa.get(token.as_str()).cloned()))
            .ok()
            .flatten();
        if path.starts_with("/api/v1/tax/returns/")
            && path.ends_with("/submit")
            && trusted_ev
                .as_ref()
                .and_then(|e| e.bound_operation.as_deref())
                != Some(aifina_store_pg::adapters::ru_tks::approval::ABILITY)
        {
            return Err(aifina_store_pg::adapters::ru_tks::approval::forbidden());
        }
        if ability == Some("bank.draft.push_unsigned") {
            crate::routes::bank_payment_orders::bind_saved(
                state,
                tenant_ctx,
                path,
                parsed_body,
                trusted_ev.as_ref(),
            )
            .await?;
        }
        let binding = ability.map(|ability_key| {
            aifina_authz::OperationProofBinding::from_payload(
                ability_key,
                &tenant_ctx.org_id,
                parsed_body,
            )
        });
        if let Err(prob) = aifina_authz::HumanActorProofVerifier::verify(
            Some(&proof),
            trusted_ev.as_ref(),
            &tenant_ctx.actor_id,
            &tenant_ctx.session_id,
            binding.as_ref(),
            now_secs,
        ) {
            return Err(prob
                .with_instance(path)
                .with_correlation_id(correlation_id.to_string()));
        }
        Some(proof)
    } else if let Some(ref token) = extracted_proof_token {
        state.lookup_human_actor_proof(token)
    } else {
        None
    };

    Ok(human_actor_proof)
}
