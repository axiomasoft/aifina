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
        // Only the CRM summary is available to the authenticated standalone owner.
        let crm = req.method == "tools/call"
            && req.params["name"] == "aifina_federation_check_counterparty_compliance_54_1";
        let response = super::dispatch(self, ctx, req, now, crm, false, None).await;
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

    super::dispatch(
        &McpServices {
            authz: &state.authz,
            semantic_query: state.semantic_query.as_ref(),
            command_bus: state.command_bus.as_ref(),
            custody: state.custody.as_ref(),
        },
        ctx,
        req,
        now_secs,
        sibling,
        legacy,
        key,
    )
    .await
}
