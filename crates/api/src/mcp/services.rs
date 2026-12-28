//! Verified host bindings shared by HTTP and the native loopback.
use super::McpJsonRpcRequest;
use crate::authz_runtime::AuthzRuntime;
use crate::{router::ApiState, wire::jcs_problem_response_with_headers};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, FileCustodyPort, SemanticQuery};
use axum::{body::Body, http::Response};
use http_body_util::BodyExt;

/// Production ports and the active authorization runtime for one invocation.
pub struct McpServices<'a> {
    /// Role assignments, live PDP and session PII scrubber.
    pub authz: &'a AuthzRuntime,
    /// Secret provider for durable session dictionaries.
    pub session_keys: std::sync::Arc<dyn aifina_ports::ExternalRetentionKeyringPort>,
    /// Configured inference transport.
    pub assistant: Option<&'a crate::copilots::assistant_provider::AssistantHost>,
    /// Authorized domain queries.
    pub semantic_query: &'a dyn SemanticQuery,
    /// Receipt-bearing command bus.
    pub command_bus: &'a dyn CommandBus,
    /// Organization-scoped immutable artifact storage.
    pub custody: &'a dyn FileCustodyPort,
}

impl McpServices<'_> {
    /// Invoke MCP in process with a context derived by the unlocked native host.
    pub async fn loopback(
        &self,
        ctx: &TenantCtx,
        raw: &str,
        now: i64,
    ) -> Result<String, ProblemDetails> {
        let invalid = |e: String| ProblemDetails::from_code("aifina.validation.invalid_payload", e);
        if raw.len() > 4 * 1024 * 1024 {
            return Err(invalid("MCP envelope exceeds 4 MiB".into()).with_status(413));
        }
        aifina_core::scan_json_strict(raw.as_bytes()).map_err(|e| invalid(e.to_string()))?;
        let req: McpJsonRpcRequest =
            serde_json::from_str(raw).map_err(|e| invalid(e.to_string()))?;
        if req.method == "tools/call"
            && req.params["name"] == "aifina.query"
            && !matches!(
                req.params["arguments"]["viewKey"].as_str(),
                None | Some("org.current" | "personas.effective_abilities")
            )
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "native projection has no MCP binding",
            )
            .with_status(403));
        }
        // Only these two read facades are available to the standalone owner.
        let sibling = req.method == "tools/call"
            && matches!(
                req.params["name"].as_str(),
                Some(
                    "aifina_federation_get_deal_settlement_status"
                        | "aifina_federation_check_counterparty_compliance_54_1"
                )
            );
        let response = if !sibling && super::app::matches(&req) {
            super::app::dispatch(self, None, ctx, req, now).await
        } else {
            super::dispatch(self, ctx, req, now, sibling, false, None, None, None).await
        };
        let body = response
            .into_body()
            .collect()
            .await
            .map_err(|e| invalid(e.to_string()))?
            .to_bytes();
        String::from_utf8(body.to_vec()).map_err(|e| invalid(e.to_string()))
    }
}

pub(crate) async fn dispatch_versioned(
    state: &ApiState,
    ctx: &TenantCtx,
    req: McpJsonRpcRequest,
    now_secs: i64,
    sibling: bool,
    legacy: bool,
    key: Option<&str>,
) -> Response<Body> {
    // Enforce live CP partner & transitive delegator epochs for MCP transport as well (`P2.7 §3.7`).
    if let Some(ref epoch_repo) = state.partner_epoch_repo {
        use aifina_partners::staff_epoch_revoker::PartnerEpochRepository as _;
        if let Err(e) = epoch_repo
            .validate_cp_delegations_for_actor(ctx.org_id.as_str(), ctx.actor_id.as_str())
            .await
        {
            return jcs_problem_response_with_headers(&e.to_problem_details(), None, None);
        }
        if let Some(pctx) = crate::partner_runtime::current_active_partner_ctx()
            .or_else(|| state.authz.lookup_partner_session(ctx.session_id.as_str()))
        {
            match epoch_repo
                .get_live_epochs(&pctx.partner_firm_id, &pctx.staff_identity_id, &pctx.org_id)
                .await
            {
                Ok(Some(live)) => {
                    if let Err(e) = live.validate_against(
                        pctx.staff_epoch,
                        pctx.assignment_epoch,
                        pctx.engagement_epoch,
                        pctx.lane_role,
                    ) {
                        return jcs_problem_response_with_headers(
                            &e.to_problem_details(),
                            None,
                            None,
                        );
                    }
                }
                Ok(None) => {
                    let prob = ProblemDetails::from_code(
                        "aifina.auth.partner_staff_revoked",
                        "no active partner binding for MCP session",
                    );
                    return jcs_problem_response_with_headers(&prob, None, None);
                }
                Err(e) => {
                    return jcs_problem_response_with_headers(&e.to_problem_details(), None, None);
                }
            }
        }
    }

    if !sibling && super::app::matches(&req) {
        return super::app::dispatch(
            &McpServices::from_state(state),
            Some(state),
            ctx,
            req,
            now_secs,
        )
        .await;
    }
    let ks = state.reghub_killswitch.load();
    super::dispatch(
        &McpServices::from_state(state),
        ctx,
        req,
        now_secs,
        sibling,
        legacy,
        key,
        Some(&ks),
        Some(state.sdk_runtime.as_ref()),
    )
    .await
}

impl<'a> McpServices<'a> {
    /// Borrow the active host bindings for in-process MCP calls.
    pub fn from_state(state: &'a ApiState) -> Self {
        Self {
            authz: &state.authz,
            assistant: state.assistant.as_deref(),
            session_keys: state.pii_vault.keyring(),
            semantic_query: state.semantic_query.as_ref(),
            command_bus: state.command_bus.as_ref(),
            custody: state.custody.as_ref(),
        }
    }
}

/// Invoke an authorized report tool through the direct report API.
#[utoipa::path(post,path="/api/v1/assistant/report",tag="assistant",params(("Idempotency-Key"=String,Header,description="Stable invocation key")),request_body(content=Object,description="Report tool name, arguments and optional _meta.assistant provider"),responses((status=200,description="Committed report result"),(status=403,description="Denied report or provider"),(status=402,description="Credit limit exhausted"),(status=409,description="Invocation fingerprint conflict")))]
pub(crate) async fn direct_report(
    axum::extract::State(state): axum::extract::State<std::sync::Arc<ApiState>>,
    axum::Extension(pctx): axum::Extension<crate::middleware::PipelineRequestContext>,
    headers: axum::http::HeaderMap,
) -> Response<Body> {
    let raw = headers.get("idempotency-key").and_then(|v| v.to_str().ok());
    let key = match crate::idempotency::validate_idempotency_key(raw) {
        Ok(key) => key,
        Err(p) => return crate::wire::jcs_problem_response(&p),
    };
    use super::tool_execution::{CHECKS, EXPORT, PREVIEW, WHATIF};
    if !matches!(
        pctx.parsed_body["name"].as_str(),
        Some(CHECKS | EXPORT | WHATIF | PREVIEW)
    ) {
        return crate::wire::jcs_problem_response(
            &ProblemDetails::from_code("aifina.auth.permission_denied", "Unknown assistant report")
                .with_status(403),
        );
    }
    let req = McpJsonRpcRequest {
        jsonrpc: "2.0".into(),
        method: "tools/call".into(),
        id: Some(serde_json::json!(key)),
        params: pctx.parsed_body,
    };
    let ctx = &pctx.tenant_ctx;
    let now = crate::middleware::current_epoch_secs(&state);
    let response = dispatch_versioned(&state, ctx, req, now, false, false, Some(key));
    aifina_store_pg::with_pg_custody_context(ctx.clone(), pctx.held_shared_pod_permit, response)
        .await
}
