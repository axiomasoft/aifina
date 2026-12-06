//! Stateless Streamable HTTP MCP `POST /mcp/v1` over `rmcp = "=3.12.1"` (0 `chrono`, 0 `auth`),
//! executed strictly AFTER the Authn/Persona/PDP/KillSwitch pipeline.
//! `GET /mcp/v1` and `DELETE /mcp/v1` return `405 Method Not Allowed` RFC 9457 with `Allow: POST`.

use std::sync::Arc;

use aifina_core::{ActorKind, ProblemDetails, TenantCtx};
use axum::body::Body;
use axum::http::{Response, StatusCode};
use rmcp::model::{Implementation, ProtocolVersion, ServerCapabilities};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

/// Dispatches a stateless MCP `2026-07-28` request using `rmcp =3.12.1` server descriptors.
#[must_use]
pub fn dispatch_stateless_mcp(ctx: &TenantCtx, req: McpJsonRpcRequest) -> Response<Body> {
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

    let server_info = Implementation::new("aifina-mcp", env!("CARGO_PKG_VERSION"));
    let capabilities = ServerCapabilities::builder().enable_tools().build();

    let result = match req.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": ProtocolVersion::LATEST.to_string(),
            "capabilities": capabilities,
            "serverInfo": server_info,
            "stateless": true,
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({
            "tools": [
                {
                    "name": "aifina.query",
                    "description": "Execute read-only SemanticQuery within server-derived org context",
                    "aiForbidden": false,
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "viewKey": { "type": "string" }
                        },
                        "required": ["viewKey"]
                    }
                },
                {
                    "name": "aifina.bank.push_payment_order_draft",
                    "description": "Push unsigned payment order draft to bank (requires HumanActorProof; ai_forbidden=true)",
                    "aiForbidden": true,
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "orderId": { "type": "string" }
                        },
                        "required": ["orderId"]
                    }
                }
            ]
        })),
        "tools/call" => {
            let tool_name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
            if tool_name == "aifina.bank.push_payment_order_draft"
                && ctx.actor_kind == ActorKind::Ai
            {
                let prob = ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    "MCP tool `aifina.bank.push_payment_order_draft` has ai_forbidden=true",
                );
                return jcs_problem_response_with_headers(&prob, None, None);
            }
            if tool_name == "aifina.query" {
                let view = req
                    .params
                    .get("arguments")
                    .and_then(|a| a.get("viewKey"))
                    .and_then(Value::as_str)
                    .unwrap_or("org.current");
                Ok(json!({
                    "content": [{
                        "type": "text",
                        "text": format!("ok: view={view} org={} role={}", ctx.org_id, ctx.active_role_id)
                    }],
                    "isError": false
                }))
            } else {
                Err((-32601, format!("unknown MCP tool `{tool_name}`")))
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
