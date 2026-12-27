//! Wire requests use the binding for the verified key and never enter bearer resolution.
use super::*;

pub(in crate::middleware) const TRANSITIONAL_SIBLING_TOKEN_HEADER: &str = "X-Sibling-Token";

/// Extracts the federated sibling token from `X-Axioma-Sibling-Token` (canonical)
/// or transitional `X-Sibling-Token`, failing closed with `401` if headers conflict.
pub(in crate::middleware) fn extract_sibling_token_header(
    headers: &axum::http::HeaderMap,
) -> Result<Option<&str>, ProblemDetails> {
    let mut resolved: Option<&str> = None;
    for header_name in [
        aifina_bridges::sibling::SIBLING_TOKEN_HEADER,
        TRANSITIONAL_SIBLING_TOKEN_HEADER,
    ] {
        for hv in headers.get_all(header_name) {
            let val = hv.to_str().map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.auth.unauthenticated",
                    format!("invalid UTF-8 in {header_name}"),
                )
            })?;
            match resolved {
                None => resolved = Some(val),
                Some(prev) if prev == val => {}
                Some(_) => {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.unauthenticated",
                        "conflicting X-Axioma-Sibling-Token and X-Sibling-Token headers",
                    ));
                }
            }
        }
    }
    Ok(resolved)
}

/// Cryptographically verified F1 delegated-read operation attached to request extensions
/// only after `verify_request_binding` and `SiblingAdmission::admit` succeed.
#[derive(Debug, Clone)]
pub(crate) struct VerifiedF1Read {
    pub operation: &'static str,
    pub binding: aifina_bridges::sibling::DelegatedReadBinding,
    pub account_id: String,
    pub company_id: String,
    pub active_role_id: String,
    pub sibling_policy_epoch: u64,
    pub aifina_policy_epoch: u64,
    pub admitted_staff_epoch: u64,
}

pub(super) async fn sibling(
    state: &ApiState,
    parts: &mut axum::http::request::Parts,
    path: &str,
    raw_body: &[u8],
    correlation_id: CommandReceiptId,
) -> Result<TenantCtx, ProblemDetails> {
    let token = extract_sibling_token_header(&parts.headers)?.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "missing mandatory X-Axioma-Sibling-Token (or X-Sibling-Token) header for Sibling seam",
        )
    })?;
    use aifina_bridges::sibling::{SiblingAdmission, delegated_read_operation, denied, verify};
    let now_ms = state.clock_override_epoch_secs().map_or_else(
        || jiff::Timestamp::now().as_millisecond(),
        |s| s.saturating_mul(1000),
    );
    let keys = state.effective_sibling_verifying_keys();
    let launch = verify(token, &keys, &state.sibling.policy, now_ms.div_euclid(1000))?;
    let target = match parts.uri.query() {
        None => std::borrow::Cow::Borrowed(path),
        Some(query) => std::borrow::Cow::Owned(format!("{path}?{query}")),
    };
    let f1_op = delegated_read_operation(parts.method.as_str(), path);
    if launch.request_binding().is_some()
        && matches!(parts.method, Method::GET | Method::HEAD)
        && !raw_body.is_empty()
    {
        return Err(denied().with_hint("Delegated read GET/HEAD requests must have an empty body."));
    }
    let verified_binding =
        launch.verify_request_binding(parts.method.as_str(), path, &target, raw_body)?;
    if verified_binding.is_none() && f1_op.is_some_and(|op| op != "deals.invoices.list") {
        return Err(denied().with_hint("F1 delegated read seam requires a signed request_binding."));
    }
    let claim_account_id = launch.claims().account_id.clone();
    let claim_company_id = launch.claims().company_id.clone();
    let claim_active_role_id = launch.claims().active_role_id.clone();
    let claim_sibling_policy_epoch = launch.claims().sibling_policy_epoch;
    let verified_f1_pending = verified_binding
        .zip(f1_op)
        .map(|(binding, operation)| (operation, binding.clone()));
    let (mut ctx, subject) = state.admit(launch, now_ms, correlation_id).await?;
    ctx.visible_direction_ids = state
        .authz
        .compile_snapshot_for_ctx(&ctx, now_ms.div_euclid(1000))?
        .direction_scope
        .join(",");
    parts.extensions.insert(subject);
    if let Some((operation, binding)) = verified_f1_pending {
        parts.extensions.insert(VerifiedF1Read {
            operation,
            binding,
            account_id: claim_account_id,
            company_id: claim_company_id,
            active_role_id: claim_active_role_id,
            sibling_policy_epoch: claim_sibling_policy_epoch,
            aifina_policy_epoch: ctx.policy_epoch,
            admitted_staff_epoch: ctx.staff_epoch,
        });
    }
    Ok(ctx)
}

pub(super) async fn authenticate(
    state: &ApiState,
    parts: &mut axum::http::request::Parts,
    path: &str,
    raw_body: &[u8],
    correlation_id: CommandReceiptId,
    now_secs: i64,
) -> Result<TenantCtx, ProblemDetails> {
    let headers = &parts.headers;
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
            return Ok(ctx);
        }
        if catering {
            parts.extensions.insert(
                crate::production::catering::admit(state, &ctx, kid, path, raw_body, now_secs)
                    .await?,
            );
            return Ok(ctx);
        }
        parts.extensions.insert(
            aifina_store_sqlite::adapters::sibling::attendance::Admission::signed(
                &ctx, system, raw_body,
            )?,
        );
        return Ok(ctx);
    }
    if path.starts_with("/api/v1/seams/sibling/") {
        return sibling(state, parts, path, raw_body, correlation_id).await;
    }
    // FinBridge and all other wire seams strictly require `X-Axioma-Wire-Signature` over JCS!
    let target = match parts.uri.query() {
        None => std::borrow::Cow::Borrowed(path),
        Some(query) => std::borrow::Cow::Owned(format!("{path}?{query}")),
    };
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
        let ctx =
            crate::workers::finbridge::authenticate(state, parts, raw_body, &kid, correlation_id)?;
        return Ok(ctx);
    }
    let Some(binding) = state.wire_key_bindings.get(&kid) else {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "wire signature kid is not bound to an organization",
        ));
    };
    Ok(TenantCtx {
        tenant_id: binding.tenant_id.clone(),
        org_id: binding.org_id.clone(),
        actor_id: aifina_core::ActorId::from_parts(1_700_000_000_000, 0, 99),
        actor_kind: ActorKind::Service,
        session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 99),
        active_role_id: format!("wire_seam:{kid}"),
        policy_epoch: state.current_policy_epoch(&binding.org_id),
        staff_epoch: 1,
        correlation_id,
        visible_direction_ids: String::new(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}
