//! Transport validation shared with the stateless dispatcher.
use super::{McpJsonRpcRequest, McpJsonRpcResponse};
use crate::wire::jcs_json_response;
use aifina_core::ProblemDetails;
use axum::{
    body::Body,
    http::{HeaderMap, Response, StatusCode},
};
use serde_json::{Value, json};

pub(crate) const CURRENT: &str = "2026-07-28";
pub(crate) const LEGACY: &str = "2025-11-25";

pub(crate) fn rpc_error(id: Value, code: i32, message: &str) -> Response<Body> {
    jcs_json_response(
        StatusCode::BAD_REQUEST,
        &McpJsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(json!({"code":code,"message":message})),
        },
        &[],
    )
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn origin_allowed(headers: &HeaderMap) -> bool {
    !headers.contains_key("origin")
        || single(headers, "origin").is_some_and(|o| {
            o != "null"
                && !o.is_empty()
                && std::env::var("AIFINA_MCP_ALLOWED_ORIGINS")
                    .is_ok_and(|list| list.split(',').any(|allowed| allowed.trim() == o))
        })
}

pub(crate) fn reject_transport(
    method: &axum::http::Method,
    headers: &HeaderMap,
) -> Option<Response<Body>> {
    if method != axum::http::Method::POST || headers.contains_key("mcp-session-id") {
        return Some(super::mcp_method_not_allowed_response(method.as_str()));
    }
    (!origin_allowed(headers)).then(|| {
        crate::wire::jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "MCP origin is outside the configured origins",
            )
            .with_status(403),
        )
    })
}

pub(crate) fn validate(
    headers: &HeaderMap,
    req: &McpJsonRpcRequest,
    now_secs: i64,
) -> Result<bool, (i32, &'static str)> {
    let legacy = match single(headers, "mcp-protocol-version") {
        Some(CURRENT) => false,
        Some(LEGACY) if now_secs < super::legacy_2025_11_25_shim::SUNSET_EPOCH_SECONDS => true,
        _ => return Err((-32022, "UnsupportedProtocolVersion")),
    };
    let expected = match req.method.as_str() {
        "tools/call" => req.params["name"].as_str(),
        "resources/read" => req.params["uri"].as_str(),
        _ => Some("-"),
    };
    if single(headers, "mcp-method") != Some(&req.method)
        || expected.is_none()
        || single(headers, "mcp-name") != expected
    {
        return Err((-32020, "HeaderMismatch"));
    }
    Ok(legacy)
}

pub(crate) fn capabilities() -> Value {
    json!({"tools":{"listChanged":false},"resources":{"subscribe":false}})
}

pub(crate) fn discover(root: &str, now_secs: i64) -> Value {
    let versions = if now_secs < super::legacy_2025_11_25_shim::SUNSET_EPOCH_SECONDS {
        vec![CURRENT, LEGACY]
    } else {
        vec![CURRENT]
    };
    json!({"protocolVersion":CURRENT,"supportedVersions":versions,
        "serverInfo":{"name":"aifina-mcp","version":"2.0.0"},"agentools":{"specRev":"v1","declaredLevel":"L3"},
        "capabilities":capabilities(),"catalogMerkleRoot":format!("sha256:{root}"),"ttlMs":300000,"cacheScope":"private"})
}
