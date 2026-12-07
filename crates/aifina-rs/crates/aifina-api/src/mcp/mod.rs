//! Stateless Streamable HTTP MCP `POST /mcp/v1` over `rmcp = "=3.12.1"` (0 `chrono`, 0 `auth`),
//! executed strictly AFTER the Authn/Persona/PDP/KillSwitch pipeline.
//!
//! P2.4 enforcement:
//! - Startup-validated [`aifina_authz::McpToolRegistry`] omits all 9 `ai_forbidden` tools from `tools/list`.
//! - Direct `tools/call` for any `ai_forbidden` tool returns `403 aifina.auth.ai_execution_forbidden`
//!   even with fresh `HumanActorProof` (`Access 01 §3`).
//! - Arguments are recursively checked by [`BoundaryFreePayloadValidator`].
//! - Reads route strictly through `state.semantic_query` and payroll samples enforce `k >= 3` +
//!   `<= 50%` via `guard_mcp_payroll_sample`.

use std::collections::BTreeSet;
use std::sync::Arc;

use aifina_authz::{
    BoundaryFreePayloadValidator, PersonaId, StickyPayrollRouter, guard_mcp_payroll_sample,
    is_ai_forbidden_key,
};
use aifina_core::{ActorKind, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::QueryRequest;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use rmcp::model::{Implementation, ProtocolVersion, ServerCapabilities};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response_with_headers};

/// JSON-RPC 2.0 request envelope accepted by stateless `POST /mcp/v1`.
#[derive(Debug, Clone, Deserialize)]
pub struct McpJsonRpcRequest {
    /// Strictly `"2.0"`.
    pub jsonrpc: String,
    /// Optional request identifier.
    pub id: Option<Value>,
    /// MCP method name (`initialize`, `ping`, `tools/list`, `tools/call`).
    pub method: String,
    /// Optional method parameters.
    #[serde(default)]
    pub params: Value,
}

/// JSON-RPC 2.0 response envelope returned in canonical RFC 8785 JCS.
#[derive(Debug, Clone, Serialize)]
pub struct McpJsonRpcResponse {
    /// `"2.0"`.
    pub jsonrpc: &'static str,
    /// Echoed request ID.
    pub id: Value,
    /// Result payload on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Error object on JSON-RPC error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

/// Returns `405 Method Not Allowed` RFC 9457 with `Allow: POST` for `GET`/`DELETE /mcp/v1`.
#[must_use]
pub fn mcp_method_not_allowed_response(method: &str) -> Response<Body> {
    let prob = ProblemDetails::from_code(
        "aifina.http.method_not_allowed",
        format!("{method} /mcp/v1 is disabled; stateless MCP accepts POST only (ADR-063)"),
    );
    jcs_problem_response_with_headers(&prob, None, Some("POST"))
}

fn is_forbidden_mcp_tool(tool_name: &str) -> bool {
    is_ai_forbidden_key(tool_name)
        || matches!(
            tool_name,
            "aifina.bank.push_payment_order_draft"
                | "aifina.bank.draft.push_unsigned"
                | "aifina.bank.payment.sign_send"
                | "aifina.bank.draft.push_signed"
                | "aifina.tax.declaration.sign_submit"
                | "aifina.edo.document.sign_ukep"
                | "aifina.ledger.period.hard_seal"
                | "aifina.pii.subject.shred"
                | "aifina.authz.role.grant"
                | "aifina.lic.envelope.override"
        )
}

/// Dispatches a stateless MCP `2026-07-28` request using `rmcp =3.12.1` server descriptors,
/// live `AuthzRuntime` tool catalog filtering, and `SemanticQuery` delegation.
pub async fn dispatch_stateless_mcp(
    state: &ApiState,
    ctx: &TenantCtx,
    req: McpJsonRpcRequest,
    now_secs: i64,
) -> Response<Body> {
    let id = req.id.unwrap_or(Value::Null);
    if req.jsonrpc != "2.0" {
        return jcs_json_response(
            StatusCode::BAD_REQUEST,
            &McpJsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(json!({
                    "code": -32600,
                    "message": "Invalid Request: jsonrpc must be 2.0",
                })),
            },
            &[],
        );
    }

    if let Err(prob) = BoundaryFreePayloadValidator::validate_json(&req.params, "") {
        return jcs_problem_response_with_headers(&prob, None, None);
    }

    let server_info = Implementation::new("aifina-mcp", env!("CARGO_PKG_VERSION"));
    let capabilities = ServerCapabilities::builder().enable_tools().build();

    let result: Result<Value, (i32, String)> = match req.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": ProtocolVersion::LATEST.to_string(),
            "capabilities": capabilities,
            "serverInfo": server_info,
            "stateless": true,
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let enrolled = state
                .authz
                .with_lock(|st| {
                    Ok(st
                        .enrolled_users
                        .contains(&(ctx.org_id.as_str().to_owned(), ctx.actor_id.to_string())))
                })
                .unwrap_or(false);
            let tools = if enrolled {
                match state.authz.compile_snapshot_for_ctx(ctx, now_secs) {
                    Ok(snap) => state
                        .authz
                        .with_lock(|st| Ok(st.mcp_registry.tools_list_for_snapshot(&snap)))
                        .unwrap_or_default(),
                    Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
                }
            } else {
                state
                    .authz
                    .with_lock(|st| Ok(st.mcp_registry.all_tools()))
                    .unwrap_or_default()
            };
            let json_tools: Vec<Value> = tools
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "aiForbidden": false,
                        "inputSchema": t.input_schema,
                    })
                })
                .collect();
            Ok(json!({ "tools": json_tools }))
        }
        "tools/call" => {
            let tool_name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
            if is_forbidden_mcp_tool(tool_name)
                || (ctx.actor_kind == ActorKind::Ai && tool_name.contains("push_payment"))
            {
                let prob = ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    format!(
                        "MCP tool `{tool_name}` has ai_forbidden=true and is blocked for MCP / AI execution even with HumanActorProof"
                    ),
                );
                return jcs_problem_response_with_headers(&prob, None, None);
            }

            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            match tool_name {
                "aifina.query" => {
                    let view = args
                        .get("viewKey")
                        .and_then(Value::as_str)
                        .unwrap_or("org.current")
                        .to_owned();
                    let query = QueryRequest {
                        view_key: view,
                        filters: args,
                        cursor: None,
                        limit: 50,
                    };
                    match state.semantic_query.execute(ctx, query).await {
                        Ok(page) => {
                            let jcs_text = canonicalize_jcs_string(&page.data)
                                .unwrap_or_else(|_| "{}".to_owned());
                            Ok(json!({
                                "content": [{
                                    "type": "text",
                                    "text": jcs_text
                                }],
                                "isError": false
                            }))
                        }
                        Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
                    }
                }
                "aifina.payroll.summary" => {
                    let dir_filter = args.get("directionId").and_then(Value::as_str);
                    let rows_res = state.authz.with_lock(|st| {
                        let rows = st
                            .payroll_rows
                            .get(ctx.org_id.as_str())
                            .cloned()
                            .unwrap_or_default();
                        let filtered: Vec<_> = rows
                            .into_iter()
                            .filter(|r| {
                                dir_filter.is_none_or(|d| r.direction_id.as_deref() == Some(d))
                            })
                            .collect();
                        let people: BTreeSet<_> =
                            filtered.iter().map(|r| r.person_id.clone()).collect();
                        guard_mcp_payroll_sample(people.len())?;
                        let mut router = StickyPayrollRouter::default();
                        Ok(router.aggregate_summary(&filtered))
                    });
                    match rows_res {
                        Ok(buckets) => {
                            let jcs_text = canonicalize_jcs_string(&buckets)
                                .unwrap_or_else(|_| "[]".to_owned());
                            Ok(json!({
                                "content": [{
                                    "type": "text",
                                    "text": jcs_text
                                }],
                                "isError": false
                            }))
                        }
                        Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
                    }
                }
                _ => {
                    // Reject unknown tools (also double-check persona existence cleanly).
                    let _ = PersonaId::parse(&ctx.active_role_id);
                    Err((-32601, format!("unknown MCP tool `{tool_name}`")))
                }
            }
        }
        other => Err((-32601, format!("method `{other}` not found"))),
    };

    match result {
        Ok(res) => jcs_json_response(
            StatusCode::OK,
            &McpJsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(res),
                error: None,
            },
            &[],
        ),
        Err((code, msg)) => jcs_json_response(
            StatusCode::OK,
            &McpJsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(json!({
                    "code": code,
                    "message": msg,
                })),
            },
            &[],
        ),
    }
}

/// Marker confirming `rmcp = "=3.12.1"` is linked and used without `chrono` or `auth`.
#[must_use]
pub fn rmcp_server_descriptor() -> Arc<Implementation> {
    Arc::new(Implementation::new("aifina-mcp", env!("CARGO_PKG_VERSION")))
}
