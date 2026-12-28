//! Stateless Streamable HTTP MCP `POST /mcp/v1` over `rmcp = "=3.12.1"` (0 `chrono`, 0 `auth`),
//! executed strictly AFTER the Authn/Persona/PDP/KillSwitch pipeline.
//!
//! P2.4 enforcement:
//! - Startup-validated [`aifina_authz::McpToolRegistry`] omits all 9 `ai_forbidden` tools from `tools/list`.
//! - Direct `tools/call` for any `ai_forbidden` tool returns `403 aifina.auth.ai_execution_forbidden`
//!   even with fresh `HumanActorProof` (`Access 01 §3`).
//! - Arguments are recursively checked by [`aifina_authz::BoundaryFreePayloadValidator`].
//! - Every tool call is authorized via live PDP against its registered ability, routed strictly
//!   through `state.semantic_query` (enforcing `k >= 3`, sticky fiscal-year rollup, and `Δ1` audit),
//!   and scrubbed via session-local [`aifina_authz::PiiScrubber`] before entering model context.

pub(crate) mod app;
pub mod catalog;
pub mod claim_check;
mod close_findings_guard;
pub mod disclosure;
mod federation;
#[cfg(test)]
mod federation_smoke;
mod hitl;
pub mod legacy_2025_11_25_shim;
pub mod pagination;
pub(crate) mod services;
pub(crate) mod stateless_handler;
mod tool_execution;
#[cfg(test)]
mod tool_execution_tests;
pub use services::McpServices;
pub(crate) use services::dispatch_versioned;

use std::sync::Arc;

use aifina_authz::AbacContext;
use aifina_core::{ActorKind, ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, QueryRequest, SemanticQuery};
use axum::body::Body;
use axum::http::{Response, StatusCode};
use pagination::{JcsBudget, PageError};
use rmcp::model::Implementation;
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
    jcs_problem_response_with_headers(
        &prob.with_hint("Send POST without Mcp-Session-Id."),
        None,
        Some("POST"),
    )
}

pub(in crate::mcp) use tool_execution::is_forbidden_mcp_tool;

fn budget_problem(err: PageError) -> ProblemDetails {
    let code = if matches!(err, PageError::TooLarge(_)) {
        "aifina.http.payload_too_large"
    } else {
        "aifina.validation.invalid_payload"
    };
    ProblemDetails::from_code(code, err.to_string())
}

/// Dispatches a stateless MCP `2026-07-28` request using `rmcp =3.12.1` server descriptors,
/// fail-closed `AuthzRuntime` tool catalog filtering, PDP checks, `SemanticQuery` delegation,
/// and session-local `PiiScrubber` tokenization.
pub async fn dispatch_stateless_mcp(
    state: &ApiState,
    ctx: &TenantCtx,
    req: McpJsonRpcRequest,
    now_secs: i64,
) -> Response<Body> {
    dispatch_scoped_mcp(state, ctx, req, now_secs, false).await
}

/// Dispatch after host admission. Derive `sibling` from the verified launch,
/// never from caller-supplied JSON-RPC parameters.
pub async fn dispatch_scoped_mcp(
    state: &ApiState,
    ctx: &TenantCtx,
    req: McpJsonRpcRequest,
    now_secs: i64,
    sibling: bool,
) -> Response<Body> {
    let legacy = matches!(
        req.method.as_str(),
        "initialize" | "notifications/initialized"
    ) && now_secs < legacy_2025_11_25_shim::SUNSET_EPOCH_SECONDS;
    dispatch_versioned(state, ctx, req, now_secs, sibling, legacy, None).await
}

#[expect(
    clippy::too_many_arguments,
    reason = "MCP JSON-RPC dispatch passes explicit request-scoped security barriers"
)]
async fn dispatch(
    state: &McpServices<'_>,
    ctx: &TenantCtx,
    req: McpJsonRpcRequest,
    now_secs: i64,
    sibling: bool,
    legacy: bool,
    key: Option<&str>,
    reghub_ks: Option<&aifina_reghub::FourBarrierKillSwitchCoordinator>,
    sdk_runtime: Option<&crate::sdk_host::ApiSdkRuntime>,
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

    let catalog = match catalog::ToolCatalog::canonical() {
        Ok(catalog) => catalog,
        Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
    };
    let tool_name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
    let definition = catalog.get(tool_name);
    if federation::overrides_scope(&req.params) {
        return crate::wire::jcs_problem_response(&federation::denied());
    }
    if req.method == "tools/call" && definition.is_some_and(|t| !t.id.in_scope(sibling)) {
        return crate::wire::jcs_problem_response(&federation::denied());
    }
    if req.method == "tools/call"
        && (definition.is_some_and(|t| t.ai_forbidden())
            || is_forbidden_mcp_tool(tool_name)
            || (!sibling && ctx.actor_kind == ActorKind::Ai && tool_name.contains("push_payment")))
    {
        let prob = ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            format!("MCP execution is forbidden for {tool_name}"),
        );
        return jcs_problem_response_with_headers(&prob, None, None);
    }
    if let Err(prob) = catalog::context_keys::validate(&req.params, "") {
        return jcs_problem_response_with_headers(&prob, None, None);
    }

    let result: Result<Value, (i32, String)> = match req.method.as_str() {
        "server/discover" => match state.authz.compile_snapshot_for_ctx(ctx, now_secs) {
            Ok(snapshot) => Ok(stateless_handler::discover(
                &snapshot.catalog_merkle_root,
                now_secs,
            )),
            Err(e) => return crate::wire::jcs_problem_response(&e),
        },
        "initialize" | "notifications/initialized" if legacy => Ok(legacy_2025_11_25_shim::reply()),
        "resources/read" if !sibling => {
            match tool_execution::resource(state, ctx, &req.params, now_secs).await {
                Ok(v) => Ok(v),
                Err(e) => return crate::wire::jcs_problem_response(&e),
            }
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            // B1: Always compile live snapshot (fail closed for unassigned/expired sessions).
            let snap = match state.authz.compile_snapshot_for_ctx(ctx, now_secs) {
                Ok(s) => s,
                Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
            };
            let tools = match state
                .authz
                .with_lock(|st| Ok(st.mcp_registry.tools_list_for_snapshot(&snap)))
            {
                Ok(tools) => tools,
                Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
            };
            match disclosure::list_live_tools(catalog, &tools, &req.params, ctx, &snap, sibling) {
                Ok(mut result) => {
                    // Merge authorized MCP tools contributed by aifina-sdk modules.
                    if !sibling
                        && let Some(sdk_runtime) = sdk_runtime
                        && let Ok(sdk_snap) =
                            erp_sdk_authz::PolicySnapshotProvider::resolve_snapshot(
                                sdk_runtime.policy_resolver.as_ref(),
                                ctx,
                            )
                            .await
                        && let Some(arr) = result.get_mut("tools").and_then(Value::as_array_mut)
                    {
                        for spec in sdk_runtime.host.mcp_tools() {
                            if !sdk_snap.granted_abilities.has(&spec.ability) {
                                continue;
                            }
                            if arr.iter().any(|existing| {
                                existing.get("name").and_then(Value::as_str)
                                    == Some(spec.name.as_str())
                            }) {
                                continue;
                            }
                            arr.push(json!({
                                "name": spec.name,
                                "description": spec.description,
                                "inputSchema": spec.input_schema,
                                "annotations": {
                                    "readOnlyHint": spec.read_only,
                                },
                                "_meta": {
                                    "ability": spec.ability,
                                    "requiresHumanProof": spec.requires_human_proof,
                                    "source": "aifina-sdk",
                                },
                            }));
                        }
                    }
                    if let Some(ks) = reghub_ks {
                        crate::middleware::killswitch_guard::filter_mcp_tools_list(ks, &mut result);
                    }
                    Ok(result)
                }
                Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
            }
        }
        "tools/call" => {
            let ability = if let Some(tool) = definition {
                tool.ability.to_owned()
            } else {
                match state.authz.with_lock(|st| {
                    Ok(st
                        .mcp_registry
                        .get(tool_name)
                        .map(|d| d.ability_key.clone()))
                }) {
                    Ok(Some(_)) if sibling => {
                        return crate::wire::jcs_problem_response(&federation::denied());
                    }
                    Ok(Some(ability)) => ability,
                    Ok(None) => {
                        if !sibling
                            && let Some(sdk_runtime) = sdk_runtime
                            && let Some(spec) = sdk_runtime
                                .host
                                .mcp_tools()
                                .into_iter()
                                .find(|t| t.name == tool_name)
                        {
                            let sdk_snap =
                                match erp_sdk_authz::PolicySnapshotProvider::resolve_snapshot(
                                    sdk_runtime.policy_resolver.as_ref(),
                                    ctx,
                                )
                                .await
                                {
                                    Ok(s) => s,
                                    Err(prob) => {
                                        return jcs_problem_response_with_headers(
                                            &prob, None, None,
                                        );
                                    }
                                };
                            if ctx.policy_epoch != sdk_snap.expected_policy_epoch
                                || ctx.staff_epoch != sdk_snap.expected_staff_epoch
                            {
                                let prob = ProblemDetails::from_code(
                                    "aifina.auth.policy_epoch_stale",
                                    "stale policy or staff epoch for SDK MCP tool",
                                )
                                .with_status(409);
                                return jcs_problem_response_with_headers(&prob, None, None);
                            }
                            if !sdk_snap.granted_abilities.has(&spec.ability) {
                                let prob = ProblemDetails::from_code(
                                    "aifina.auth.permission_denied",
                                    format!(
                                        "missing ability `{}` for SDK MCP tool `{tool_name}`",
                                        spec.ability
                                    ),
                                )
                                .with_status(403);
                                return jcs_problem_response_with_headers(&prob, None, None);
                            }
                            if spec.requires_human_proof && !sdk_snap.human_proof_verified {
                                let prob = ProblemDetails::from_code(
                                    "aifina.auth.human_proof_required",
                                    format!("human confirmation required for `{tool_name}`"),
                                )
                                .with_status(403);
                                return jcs_problem_response_with_headers(&prob, None, None);
                            }
                            let args = req
                                .params
                                .get("arguments")
                                .cloned()
                                .unwrap_or_else(|| json!({}));
                            let outcome = if spec.read_only {
                                sdk_runtime
                                    .host
                                    .query_bus()
                                    .execute(
                                        ctx,
                                        QueryRequest {
                                            view_key: spec.target_key.clone(),
                                            filters: args,
                                            cursor: None,
                                            limit: 50,
                                        },
                                    )
                                    .await
                                    .map(|page| page.data)
                            } else {
                                let env = aifina_ports::CommandEnvelope {
                                    command_key: spec.target_key.clone(),
                                    idempotency_key: key.map(str::to_owned).unwrap_or_else(|| {
                                        format!("mcp:{tool_name}:{}", ctx.correlation_id)
                                    }),
                                    payload: args,
                                };
                                sdk_runtime
                                    .host
                                    .command_bus()
                                    .dispatch(ctx, env)
                                    .await
                                    .and_then(|receipt| {
                                        serde_json::to_value(receipt).map_err(|e| {
                                            ProblemDetails::from_code(
                                                "aifina.infra.upstream_unavailable",
                                                e.to_string(),
                                            )
                                            .with_status(500)
                                        })
                                    })
                            };
                            return match outcome {
                                Ok(v) => jcs_json_response(
                                    StatusCode::OK,
                                    &json!({"jsonrpc":"2.0","id":id,"result":v}),
                                    &[],
                                ),
                                Err(prob) => jcs_problem_response_with_headers(&prob, None, None),
                            };
                        }
                        return jcs_json_response(
                            StatusCode::OK,
                            &McpJsonRpcResponse {
                                jsonrpc: "2.0",
                                id,
                                result: None,
                                error: Some(json!({
                                    "code": -32601,
                                    "message": format!("unknown MCP tool `{tool_name}`"),
                                })),
                            },
                            &[],
                        );
                    }
                    Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
                }
            };

            let mut args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            // B7: Always enforce live PDP against the registered tool's ability before execution!
            let abac = AbacContext {
                resource_direction_id: args
                    .get("directionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                ..AbacContext::default()
            };
            match state
                .authz
                .evaluate_and_record_trace(ctx, &ability, &abac, now_secs)
            {
                Ok((_trace, Some(denial))) => {
                    let denial = if sibling {
                        denial.with_hint(
                            "Choose a tool returned by tools/list for the current employee.",
                        )
                    } else {
                        denial
                    };
                    return jcs_problem_response_with_headers(&denial, None, None);
                }
                Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
                Ok((_trace, None)) => {}
            }

            if let Err(err) = JcsBudget::Arguments.encode(&args) {
                return jcs_problem_response_with_headers(&budget_problem(err), None, None);
            }

            if let Some(tool) = definition
                && let Err(prob) = tool.validate_arguments(&args)
            {
                return jcs_problem_response_with_headers(&prob, None, None);
            }

            if let Err(e) = tool_execution::verify_claims(state, ctx, &args).await {
                return crate::wire::jcs_problem_response(&e);
            }
            if let Some(catalog::ToolId::Federation(n)) = definition.map(|t| t.id) {
                let res = federation::call(state, ctx, n, args, key, now_secs).await;
                return match res.and_then(|v| federation::scrub(state, ctx, &v)) {
                    Ok(v) => jcs_json_response(
                        StatusCode::OK,
                        &json!({"jsonrpc":"2.0","id":id,"result":v}),
                        &[],
                    ),
                    Err(p) => crate::wire::jcs_problem_response(&p),
                };
            }
            let outcome = match (tool_name, definition) {
                ("aifina_bank_post_tx_categorization", _) => {
                    Some(tool_execution::categorize(state, ctx, &req.params, key).await)
                }
                (aifina_docs::adapters::hitl::TOOL, Some(tool)) => {
                    Some(hitl::invoke(state, ctx, tool, &req.params, &id, now_secs).await)
                }
                (
                    tool_execution::CHECKS
                    | tool_execution::PREVIEW
                    | tool_execution::WHATIF
                    | tool_execution::EXPORT,
                    _,
                ) => Some(
                    tool_execution::report(state, ctx, tool_name, &req.params, &id, key, now_secs)
                        .await,
                ),
                _ => None,
            };
            if let Some(outcome) = outcome {
                return match outcome {
                    Ok(result) => jcs_json_response(
                        StatusCode::OK,
                        &json!({"jsonrpc":"2.0","id":id,"result":result}),
                        &[],
                    ),
                    Err(e) => crate::wire::jcs_problem_response(&e),
                };
            }
            // Route EVERY MCP read strictly through `SemanticQuery` with `channel = "mcp_tool"`.
            use aifina_docs::adapters::legal_evidence::{CHECK, SEARCH};
            let evidence_view = definition.and_then(|t| match t.id {
                catalog::ToolId::Business(124) => Some(SEARCH),
                catalog::ToolId::Business(45) => Some(CHECK),
                _ => None,
            });
            let query = match (evidence_view, tool_name) {
                (Some(view), _) => QueryRequest {
                    view_key: view.into(),
                    filters: args,
                    limit: 10,
                    cursor: None,
                },
                (_, "aifina.query") => {
                    let view = args
                        .get("viewKey")
                        .and_then(Value::as_str)
                        .unwrap_or("org.current")
                        .to_owned();
                    use aifina_store_sqlite::adapters::scenario::sibling::{ACTS, SETTLEMENT};
                    if matches!(
                        view.as_str(),
                        SETTLEMENT | ACTS | aifina_docs::adapters::legal_evidence::SUMMARY
                    ) {
                        return crate::wire::jcs_problem_response(&federation::denied());
                    }
                    if let Some(obj) = args.as_object_mut() {
                        obj.insert("channel".to_owned(), Value::String("mcp_tool".to_owned()));
                    }
                    QueryRequest {
                        view_key: view,
                        filters: args,
                        cursor: None,
                        limit: 50,
                    }
                }
                (_, "aifina.payroll.summary") => {
                    let mut filters = serde_json::Map::new();
                    if let Some(dir) = args.get("directionId").and_then(Value::as_str) {
                        filters.insert("directionId".to_owned(), Value::String(dir.to_owned()));
                    }
                    filters.insert("channel".to_owned(), Value::String("mcp_tool".to_owned()));
                    QueryRequest {
                        view_key: "payroll.summary".to_owned(),
                        filters: Value::Object(filters),
                        cursor: None,
                        limit: 50,
                    }
                }
                _ => {
                    return jcs_json_response(
                        StatusCode::OK,
                        &McpJsonRpcResponse {
                            jsonrpc: "2.0",
                            id,
                            result: None,
                            error: Some(json!({
                                "code": -32601,
                                "message": format!("no execution handler registered for MCP tool `{tool_name}`"),
                            })),
                        },
                        &[],
                    );
                }
            };

            match state.semantic_query.execute(ctx, query).await {
                Ok(page) => match federation::scrub(state, ctx, &page.data) {
                    Ok(v) => Ok(v),
                    Err(p) => return crate::wire::jcs_problem_response(&p),
                },
                Err(prob) => return jcs_problem_response_with_headers(&prob, None, None),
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

#[cfg(test)]
mod transport_smoke;
