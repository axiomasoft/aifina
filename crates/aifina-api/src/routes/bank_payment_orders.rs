//! Tenant-scoped payment form commands and projections.
#[path = "bank_payment_orders_handoff.rs"]
pub(crate) mod handoff;
#[path = "bank_payment_orders_status.rs"]
pub(crate) mod status;

use super::personas::query_response;
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
};
use aifina_core::PaymentId;
use aifina_treasury::adapters::bank::payment_orders;
use axum::{
    Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use serde_json::json;
use std::sync::Arc;

pub(crate) const ORDERS: &str = "/api/v1/bank/payment-orders";
pub(crate) const ORDER: &str = "/api/v1/bank/payment-orders/{orderId}";
pub(crate) const RECONCILE_STATUS: &str = "/api/v1/bank/payment-orders/{orderId}/reconcile-status";
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(ORDERS, post(create))
        .route(ORDER, get(get_order))
        .route(RECONCILE_STATUS, post(reconcile_status))
}
#[utoipa::path(post,path="/api/v1/bank/payment-orders", operation_id="bank_payment_order_create",tag="bank",params(("Idempotency-Key"=String,Header)),request_body(content=Object,description="accountId, payeePartyId and form with 58n requisites"),responses((status=201,description="Local draft saved")))]
pub(crate) async fn create(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
) -> Response {
    dispatch_idempotent_command(
        s,
        c,
        payment_orders::CREATE,
        StatusCode::CREATED,
        |body| json!({"aggregateId":body["form"]["orderId"],"status":"DRAFT"}),
    )
    .await
}
pub(crate) async fn hydrate_handoff_state(
    s: &ApiState,
    ctx: &aifina_core::TenantCtx,
) -> Result<(), aifina_core::ProblemDetails> {
    let already_loaded = s
        .draft_handoffs
        .lock()
        .map(|g| g.is_org_loaded(&ctx.org_id))
        .unwrap_or(false);
    if already_loaded {
        return Ok(());
    }
    let Some(runtime) = &s.bank else {
        return Ok(());
    };
    let persisted = runtime.store.load_handoff_state(ctx).await?;
    let mut guard = s.draft_handoffs.lock().map_err(|_| {
        aifina_core::ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "draft handoff coordinator lock poisoned",
        )
        .with_status(503)
    })?;
    if !guard.is_org_loaded(&ctx.org_id) {
        if let Some(jcs) = persisted {
            guard.import_org_state(&ctx.org_id, &jcs)?;
        } else {
            guard.mark_org_loaded(&ctx.org_id);
        }
    }
    Ok(())
}

pub(crate) async fn persist_handoff_state(
    s: &ApiState,
    ctx: &aifina_core::TenantCtx,
) -> Result<(), aifina_core::ProblemDetails> {
    let Some(runtime) = &s.bank else {
        return Ok(());
    };
    let jcs = {
        let guard = s.draft_handoffs.lock().map_err(|_| {
            aifina_core::ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)
        })?;
        guard.export_org_state(&ctx.org_id)?
    };
    runtime.store.save_handoff_state(ctx, &jcs).await
}

impl ApiState {
    /// Register an execution-limit guard for draft handoffs in production or integration hosts.
    pub fn register_draft_handoff_guard(
        &self,
        guard_key: impl Into<String>,
        guard: aifina_treasury::execution_limit_guard::ExecutionLimitGuard,
    ) -> Result<(), aifina_core::ProblemDetails> {
        let mut h = self.draft_handoffs.lock().map_err(|_| {
            aifina_core::ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)
        })?;
        h.register_guard(guard_key, guard);
        Ok(())
    }

    /// Inspect execution/request budget balances for `guard_key`.
    pub fn draft_handoff_guard_balances(
        &self,
        guard_key: &str,
    ) -> Option<(
        aifina_core::Money,
        aifina_core::Money,
        aifina_core::Money,
        aifina_core::Money,
        aifina_core::Money,
    )> {
        self.draft_handoffs
            .lock()
            .ok()?
            .guard(guard_key)
            .map(aifina_treasury::execution_limit_guard::ExecutionLimitGuard::balances)
    }

    /// Bind an approved payment order version to an execution-limit guard.
    pub fn bind_draft_handoff_approval(
        &self,
        guard_key: impl Into<String>,
        org_id: &aifina_core::OrgId,
        order_id: &PaymentId,
        approval: handoff::ApprovedOrderVersion,
    ) -> Result<(), aifina_core::ProblemDetails> {
        let mut h = self.draft_handoffs.lock().map_err(|_| {
            aifina_core::ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)
        })?;
        h.bind_order_approval(guard_key, org_id, order_id, approval);
        Ok(())
    }

    /// Confirm cancellation of an approved payment order, releasing its request reserve once.
    pub fn cancel_draft_handoff_order(
        &self,
        org_id: &aifina_core::OrgId,
        order_id: &PaymentId,
        superseded_by: Option<PaymentId>,
    ) -> Result<(), aifina_core::ProblemDetails> {
        let mut h = self.draft_handoffs.lock().map_err(|_| {
            aifina_core::ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)
        })?;
        h.mark_order_cancelled(org_id, order_id, superseded_by)
    }

    /// Attempt to cancel an execution reservation before queue handoff; blocked while unknown/queued.
    pub fn cancel_draft_handoff_attempt(
        &self,
        org_id: &aifina_core::OrgId,
        order_id: &PaymentId,
        attempt_key: &str,
        reason: &str,
    ) -> Result<aifina_treasury::execution_limit_guard::HandoffRecord, aifina_core::ProblemDetails>
    {
        let mut h = self.draft_handoffs.lock().map_err(|_| {
            aifina_core::ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)
        })?;
        h.cancel_handoff(org_id, order_id, attempt_key, reason)
    }

    /// Record a verified terminal bank rejection, releasing the execution reserve once.
    pub fn record_draft_handoff_terminal_rejection(
        &self,
        org_id: &aifina_core::OrgId,
        order_id: &PaymentId,
        attempt_key: &str,
        reason: &str,
    ) -> Result<aifina_treasury::execution_limit_guard::HandoffRecord, aifina_core::ProblemDetails>
    {
        let mut h = self.draft_handoffs.lock().map_err(|_| {
            aifina_core::ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)
        })?;
        h.record_terminal_bank_rejection(org_id, order_id, attempt_key, reason)
    }

    /// Settle a confirmed B31 bank debit against both request and execution reserves.
    pub fn settle_draft_handoff_debit(
        &self,
        org_id: &aifina_core::OrgId,
        order_id: &PaymentId,
        attempt_key: &str,
        statement_row_id: &aifina_core::PrefixedUlid,
        status: aifina_ports::BankStatementEntryStatus,
        amount: aifina_core::Money,
    ) -> Result<
        aifina_treasury::execution_limit_guard::SettlementReceipt,
        aifina_core::ProblemDetails,
    > {
        let mut h = self.draft_handoffs.lock().map_err(|_| {
            aifina_core::ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503)
        })?;
        h.settle_confirmed_debit(
            org_id,
            order_id,
            attempt_key,
            statement_row_id,
            status,
            amount,
        )
    }
}

#[utoipa::path(get,path="/api/v1/bank/payment-orders/{orderId}",tag="bank",params(("orderId"=String,Path)),responses((status=200,description="Saved form, draft status and sign-off receipt")))]
pub(crate) async fn get_order(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    let query = aifina_ports::QueryRequest {
        view_key: payment_orders::VIEW.into(),
        filters: json!({"orderId": id}),
        cursor: None,
        limit: 100,
    };
    let mut result = s.semantic_query.execute(&c.tenant_ctx, query).await;
    if let Ok(page) = &mut result {
        let _ = hydrate_handoff_state(&s, &c.tenant_ctx).await;
        if let Ok(mut guard) = s.draft_handoffs.lock() {
            if let Some(ext_ref) = page.data.get("externalDraftId").and_then(|v| v.as_str()) {
                guard.sync_external_ref(&c.tenant_ctx.org_id, &id, ext_ref);
            }
            if let Some(handoff) = guard.lookup_by_order(&c.tenant_ctx.org_id, &id)
                && let Some(obj) = page.data.as_object_mut()
                && let Ok(val) = serde_json::to_value(handoff)
            {
                obj.insert("handoff".into(), val);
            }
            if let Some(balances) = guard.budget_balances_for_order(&c.tenant_ctx.org_id, &id)
                && let Some(obj) = page.data.as_object_mut()
                && let Ok(val) = serde_json::to_value(balances)
            {
                obj.insert("budgetBalances".into(), val);
            }
        }
    }
    query_response(&c, result)
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReconcileStatusRequest {}

/// Query the connected bank source for `draft.status` without ever re-uploading the draft.
async fn poll_bank_draft_status(
    s: &ApiState,
    ctx: &aifina_core::TenantCtx,
    order_id: &PaymentId,
    active_job_id: &str,
    active_attempt_key: &str,
    active_order_version: i64,
) -> status::SourceDraftStatusEnvelope {
    let Some(runtime) = &s.bank else {
        return status::SourceDraftStatusEnvelope {
            job_id: active_job_id.to_owned(),
            attempt_key: active_attempt_key.to_owned(),
            order_version: active_order_version,
            poll: status::BankStatusPollResult::Unavailable {
                reason: "bank_source_unavailable".to_owned(),
            },
        };
    };
    let payload = json!({
        "operation": "draft.status",
        "data": {
            "orgId": ctx.org_id,
            "orderId": order_id,
            "jobId": active_job_id,
            "attemptKey": active_attempt_key,
            "orderVersion": active_order_version,
        }
    });
    let Ok(body_bytes) = aifina_core::canonicalize_jcs_bytes(&payload) else {
        return status::SourceDraftStatusEnvelope {
            job_id: active_job_id.to_owned(),
            attempt_key: active_attempt_key.to_owned(),
            order_version: active_order_version,
            poll: status::BankStatusPollResult::Unavailable {
                reason: "bank_status_request_encode_failed".to_owned(),
            },
        };
    };
    let req = aifina_ports::EgressRequest {
        org_id: ctx.org_id.clone(),
        connector_key: "bank-status".to_owned(),
        method: aifina_ports::EgressHttpMethod::Post,
        target_uri: runtime.transport.endpoint.clone(),
        headers: [("Idempotency-Key".into(), format!("{active_job_id}-status"))].into(),
        body_bytes: Some(body_bytes),
        enforce_draft_only_payload_guard: false,
        tls_pin_sha256: Some(runtime.transport.pin.clone()),
    };
    let egress = runtime
        .transport
        .egress
        .send_signed_or_pinned_request(&req)
        .await;
    status::decode_source_draft_status(
        &ctx.org_id,
        active_job_id,
        active_attempt_key,
        active_order_version,
        egress,
    )
}

/// Propagate a confirmed B31 settlement (`treasury.payment_request.settle`) into the persisted
/// draft-handoff coordinator state so balances and paid status survive restarts.
pub(crate) async fn sync_b31_settlement(
    s: &ApiState,
    ctx: &aifina_core::TenantCtx,
    order_id: &PaymentId,
    statement_id: &aifina_core::PrefixedUlid,
    cumulative_paid: aifina_core::Money,
) -> Result<
    Option<aifina_treasury::execution_limit_guard::SettlementReceipt>,
    aifina_core::ProblemDetails,
> {
    hydrate_handoff_state(s, ctx).await?;
    let receipt = match s.draft_handoffs.lock() {
        Ok(mut guard) => {
            guard.settle_b31_cumulative(&ctx.org_id, order_id, statement_id, cumulative_paid)?
        }
        Err(_) => {
            return Err(aifina_core::ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "draft handoff coordinator lock poisoned",
            )
            .with_status(503));
        }
    };
    if receipt.is_some() {
        persist_handoff_state(s, ctx).await?;
    }
    Ok(receipt)
}

/// Reconcile bank draft status by polling the connected bank source for the saved order,
/// ignoring stale/foreign events and never re-uploading.
pub(crate) async fn reconcile_status(
    State(s): State<Arc<ApiState>>,
    Extension(c): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
) -> Response {
    use crate::wire::{jcs_json_response, jcs_problem_response};
    if c.tenant_ctx.actor_kind != aifina_core::ActorKind::Human {
        return jcs_problem_response(
            &aifina_core::ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "Only a human operator may reconcile bank draft status",
            )
            .with_status(403)
            .with_correlation_id(c.tenant_ctx.correlation_id.to_string()),
        );
    }
    let query = aifina_ports::QueryRequest {
        view_key: payment_orders::VIEW.into(),
        filters: json!({"orderId": id}),
        cursor: None,
        limit: 1,
    };
    if let Err(prob) = s.semantic_query.execute(&c.tenant_ctx, query).await {
        return jcs_problem_response(
            &prob.with_correlation_id(c.tenant_ctx.correlation_id.to_string()),
        );
    }
    if !c.parsed_body.is_null() {
        let _: ReconcileStatusRequest = match serde_json::from_value(c.parsed_body.clone()) {
            Ok(v) => v,
            Err(e) => {
                return jcs_problem_response(
                    &aifina_core::ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        format!("invalid reconcile-status payload: {e}"),
                    )
                    .with_status(422)
                    .with_correlation_id(c.tenant_ctx.correlation_id.to_string()),
                );
            }
        };
    }
    if let Err(prob) = hydrate_handoff_state(&s, &c.tenant_ctx).await {
        return jcs_problem_response(
            &prob.with_correlation_id(c.tenant_ctx.correlation_id.to_string()),
        );
    }
    let (active_job_id, active_attempt_key, active_order_version) = match s.draft_handoffs.lock() {
        Ok(guard) => match guard.active_binding(&c.tenant_ctx.org_id, &id) {
            Ok(b) => b,
            Err(prob) => {
                return jcs_problem_response(
                    &prob.with_correlation_id(c.tenant_ctx.correlation_id.to_string()),
                );
            }
        },
        Err(_) => {
            return jcs_problem_response(
                &aifina_core::ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "draft handoff coordinator lock poisoned",
                )
                .with_status(503)
                .with_correlation_id(c.tenant_ctx.correlation_id.to_string()),
            );
        }
    };
    let source = poll_bank_draft_status(
        &s,
        &c.tenant_ctx,
        &id,
        &active_job_id,
        &active_attempt_key,
        active_order_version,
    )
    .await;
    let outcome = match s.draft_handoffs.lock() {
        Ok(mut guard) => guard.apply_bank_status_poll(
            &c.tenant_ctx.org_id,
            &id,
            &source.attempt_key,
            &source.job_id,
            source.order_version,
            source.poll,
        ),
        Err(_) => Err(aifina_core::ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "draft handoff coordinator lock poisoned",
        )
        .with_status(503)),
    };
    match outcome {
        Ok(res) => {
            if let Err(prob) = persist_handoff_state(&s, &c.tenant_ctx).await {
                return jcs_problem_response(
                    &prob.with_correlation_id(c.tenant_ctx.correlation_id.to_string()),
                );
            }
            jcs_json_response(
                StatusCode::OK,
                &json!({
                    "data": res,
                    "meta": { "correlationId": c.tenant_ctx.correlation_id.to_string() }
                }),
                &[],
            )
        }
        Err(prob) => {
            jcs_problem_response(&prob.with_correlation_id(c.tenant_ctx.correlation_id.to_string()))
        }
    }
}

/// Rebuild the PDP amount and account from the same immutable order used by the store.
pub(crate) async fn bind_saved(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    path: &str,
    body: &mut serde_json::Value,
    evidence: Option<&aifina_authz::TrustedMfaEvidence>,
) -> Result<(), aifina_core::ProblemDetails> {
    let forbidden = || {
        aifina_core::ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "payment proof binding mismatch",
        )
    };
    let id = path.split('/').rev().nth(1).ok_or_else(forbidden)?;
    evidence
        .ok_or_else(forbidden)?
        .verify_payment_scope(&ctx.org_id, id)?;
    let q = aifina_ports::QueryRequest {
        view_key: payment_orders::VIEW.into(),
        filters: json!({"orderId":id}),
        cursor: None,
        limit: 1,
    };
    let page = state.semantic_query.execute(ctx, q).await?;
    let order: aifina_ports::ValidatedPaymentOrder58n =
        serde::Deserialize::deserialize(&page.data["form"]).map_err(|_| forbidden())?;
    if order.order_id.as_str() != id {
        return Err(forbidden());
    }
    let fields = body.as_object_mut().ok_or_else(forbidden)?;
    if fields
        .get("payeeAccount20")
        .is_some_and(|v| v.as_str() != Some(&order.payee_account20))
    {
        return Err(forbidden());
    }
    bind_fields(
        fields,
        [
            ("orderId", json!(id)),
            ("amount", json!(order.amount)),
            ("bankAccount", json!(order.payee_account20)),
        ],
        forbidden,
    )
}

pub(super) fn bind_fields<const N: usize>(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    bindings: [(&str, serde_json::Value); N],
    mismatch: impl Fn() -> aifina_core::ProblemDetails,
) -> Result<(), aifina_core::ProblemDetails> {
    use serde_json::map::Entry;
    for (key, value) in bindings {
        match fields.entry(key) {
            Entry::Occupied(entry) if entry.get() != &value => return Err(mismatch()),
            Entry::Occupied(_) => (),
            Entry::Vacant(entry) => {
                entry.insert(value);
            }
        }
    }
    Ok(())
}

#[utoipa::path(post,path="/api/v1/bank/payment-orders/{orderId}/push-unsigned",tag="bank",params(("orderId"=String,Path)),request_body(content=Object,description="Human proof token for the saved payment order"),responses((status=202,description="Unsigned payment order queued"),(status=403,description="Interactive MFA required")))]
pub(crate) async fn push_unsigned(
    s: State<Arc<ApiState>>,
    headers: axum::http::HeaderMap,
    id: Path<String>,
    ctx: Extension<PipelineRequestContext>,
) -> Response {
    crate::router::handle_push_payment_draft(s, headers, id, ctx).await
}

pub(crate) fn lookup_proof(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    path: &str,
    token: &str,
    now: i64,
    body: &mut serde_json::Value,
) -> Option<aifina_ports::HumanActorProof> {
    // TrustedMfaEvidence retains only minor units. Bind the signed currency on
    // every request, including a replay with a previously seen token.
    let proof = if path.ends_with("/push-draft") || path.ends_with("/push-unsigned") {
        issuer_proof(state, ctx, token, now, body)?
    } else {
        state.lookup_human_actor_proof(token)?
    };
    (proof.is_valid_at(now)
        && proof.session_id == ctx.session_id
        && proof.actor_user_id == ctx.actor_id)
        .then_some(proof)
}

/// Admit a canonical payment assertion from a deployment-enrolled MFA issuer.
fn issuer_proof(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    token: &str,
    now: i64,
    body: &mut serde_json::Value,
) -> Option<aifina_ports::HumanActorProof> {
    use aifina_core::{ActorId, Money, OrgId, SessionId, canonicalize_jcs_bytes};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde::{Deserialize, Serialize};
    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Assertion {
        ability: String,
        org_id: OrgId,
        actor_id: ActorId,
        session_id: SessionId,
        order_id: PaymentId,
        amount: Money,
        payee_account20: String,
        issued_at: i64,
        factor: String,
    }
    if token.len() > 4096 {
        return None;
    }
    let (kid, rest) = token.split_once('.')?;
    let (payload, sig) = rest.split_once('.')?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let key = state.bank.as_ref()?.payment_mfa_keys.get(kid)?;
    let signature =
        ed25519_dalek::Signature::from_slice(&URL_SAFE_NO_PAD.decode(sig).ok()?).ok()?;
    key.verify_strict(&bytes, &signature).ok()?;
    let claims: Assertion = serde_json::from_slice(&bytes).ok()?;
    if canonicalize_jcs_bytes(&claims).ok()? != bytes
        || claims.org_id != ctx.org_id
        || claims.actor_id != ctx.actor_id
        || claims.session_id != ctx.session_id
        || claims.ability != "bank.draft.push_unsigned"
        || !matches!(
            claims.factor.as_str(),
            "webauthn_passkey" | "totp" | "gost_ukep" | "bank_dbo"
        )
    {
        return None;
    }
    let proof = aifina_ports::HumanActorProof {
        actor_user_id: claims.actor_id.clone(),
        session_id: claims.session_id.clone(),
        proof_token: token.into(),
        issued_at_epoch_seconds: claims.issued_at,
        max_age_seconds: 300,
    };
    if !proof.is_valid_at(now) {
        return None;
    }
    bind_fields(
        body.as_object_mut()?,
        [
            ("amount", json!(claims.amount)),
            ("bankAccount", json!(claims.payee_account20)),
        ],
        || {
            aifina_core::ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "payment binding mismatch",
            )
        },
    )
    .ok()?;
    state
        .register_payment_proof(
            proof.clone(),
            aifina_authz::TrustedMfaEvidence {
                actor_user_id: claims.actor_id,
                session_id: claims.session_id,
                factor_kind: claims.factor,
                verified: true,
                issued_at_epoch_seconds: claims.issued_at,
                payment_scope: Some((claims.org_id, claims.order_id)),
                bound_operation: Some(claims.ability),
                bound_amount_minor: Some(claims.amount.minor),
                bound_account: Some(claims.payee_account20),
            },
        )
        .ok()?;
    Some(proof)
}
