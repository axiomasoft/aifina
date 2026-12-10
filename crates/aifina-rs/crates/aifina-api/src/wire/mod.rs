//! Canonical RFC 8785 JCS HTTP wire responses, RFC 9457 Problem Details, lexical JSON scanner,
//! recursive Boundary-Free Payload Law, `X-Flex-Sibling-Token` (Ed25519 JWS 45s + JTI replay),
//! and `X-Axioma-Wire-Signature` (Ed25519 over method, target, timestamp, nonce and JCS body).

mod signatures;
pub use signatures::JtiReplayStore;
pub use signatures::SiblingJwsClaims;
pub use signatures::SiblingJwsHeader;
pub use signatures::VerifiedSiblingIdentity;
pub use signatures::WIRE_SIGNATURE_MAX_SKEW_SECS;
pub use signatures::WireSignatureInput;
pub use signatures::verify_axioma_wire_signature;
pub use signatures::verify_flex_sibling_token;

use std::collections::HashMap;
use std::sync::Mutex;

use aifina_authz::BoundaryFreePayloadValidator;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, LexicalJsonError, OrgId, ProblemDetails, TenantId,
    canonicalize_jcs_bytes, scan_json_strict,
};
use axum::body::Body;
use axum::http::header::{ALLOW, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical JSON media type (`application/json; charset=utf-8`).
pub const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";
/// Canonical RFC 9457 media type (`application/problem+json; charset=utf-8`).
pub const PROBLEM_JSON_CONTENT_TYPE: &str = "application/problem+json; charset=utf-8";

/// Metadata envelope emitted on every successful REST response (`S03.01 §3.2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseMeta {
    /// Per-request correlation ULID (`cmd_...`).
    pub request_id: String,
    /// Optional command receipt ULID (`cmd_...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd_receipt_id: Option<String>,
    /// `true` when response was replayed from an already-completed `cmd_receipt`.
    pub idempotency_replayed: bool,
    /// Active RBAC/ABAC policy epoch.
    pub policy_epoch: u64,
    /// Optional keyset pagination cursor.
    pub next_cursor: Option<String>,
}

/// Canonical REST success response envelope (`data + meta`, strictly RFC 8785 JCS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuccessEnvelope<T: Serialize> {
    /// Operation payload.
    pub data: T,
    /// Deterministic response metadata.
    pub meta: ResponseMeta,
}

const STATIC_JCS_PROBLEM_500: &[u8] = br#"{"category":"infra","code":"aifina.infra.upstream_unavailable","detail":"JCS serialization failed","retryable":false,"status":500,"title":"JCS Serialization Error","type":"urn:aifina:problem:infra:upstream-unavailable"}"#;

fn build_static_500_problem_response(body_bytes: Vec<u8>) -> Response<Body> {
    let mut resp = Response::new(Body::from(body_bytes));
    *resp.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static(PROBLEM_JSON_CONTENT_TYPE),
    );
    resp
}

fn jcs_serialization_error_response(err_detail: &str) -> Response<Body> {
    let problem = ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        format!("JCS response serialization failed: {err_detail}"),
    )
    .with_status(500);
    let bytes =
        canonicalize_jcs_bytes(&problem).unwrap_or_else(|_| STATIC_JCS_PROBLEM_500.to_vec());
    build_static_500_problem_response(bytes)
}

/// Serializes any value strictly via RFC 8785 JCS into an HTTP `Response<Body>`.
///
/// On JCS serialization failure (e.g. out-of-range integer or non-canonical value),
/// ALWAYS returns HTTP `500 Internal Server Error` with `application/problem+json; charset=utf-8`
/// and a valid RFC 9457 Problem Details body (never preserves the caller's original status code).
#[must_use]
pub fn jcs_json_response<T: Serialize>(
    status: StatusCode,
    payload: &T,
    extra_headers: &[(&'static str, String)],
) -> Response<Body> {
    let bytes = match canonicalize_jcs_bytes(payload) {
        Ok(b) => b,
        Err(err) => return jcs_serialization_error_response(&err.to_string()),
    };
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, JSON_CONTENT_TYPE);
    for (k, v) in extra_headers {
        if let Ok(hv) = HeaderValue::from_str(v) {
            builder = builder.header(*k, hv);
        }
    }
    builder
        .body(Body::from(bytes))
        .unwrap_or_else(|_| build_static_500_problem_response(STATIC_JCS_PROBLEM_500.to_vec()))
}

/// Serializes a [`ProblemDetails`] strictly via RFC 8785 JCS as `application/problem+json; charset=utf-8`.
#[must_use]
pub fn jcs_problem_response(problem: &ProblemDetails) -> Response<Body> {
    jcs_problem_response_with_headers(problem, None, None)
}

/// Serializes a [`ProblemDetails`] with optional `Retry-After` and/or `Allow` headers.
#[must_use]
pub fn jcs_problem_response_with_headers(
    problem: &ProblemDetails,
    retry_after_secs: Option<u64>,
    allow_header: Option<&str>,
) -> Response<Body> {
    let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    #[derive(serde::Serialize)]
    struct ResponseProblem<'a> {
        #[serde(flatten)]
        problem: &'a ProblemDetails,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'a str>,
    }
    let reason = problem
        .violations
        .iter()
        .find(|v| v.field == "reason")
        .map(|v| v.code.as_str());
    let bytes = match canonicalize_jcs_bytes(&ResponseProblem { problem, reason }) {
        Ok(b) => b,
        Err(err) => return jcs_serialization_error_response(&err.to_string()),
    };
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, PROBLEM_JSON_CONTENT_TYPE);
    if let Some(secs) = retry_after_secs
        && let Ok(hv) = HeaderValue::from_str(&secs.to_string())
    {
        builder = builder.header(RETRY_AFTER, hv);
    }
    if let Some(allow) = allow_header
        && let Ok(hv) = HeaderValue::from_str(allow)
    {
        builder = builder.header(ALLOW, hv);
    }
    builder
        .body(Body::from(bytes))
        .unwrap_or_else(|_| build_static_500_problem_response(STATIC_JCS_PROBLEM_500.to_vec()))
}

/// Runs the strict lexical JSON scanner BEFORE `serde_json` deserialization (`P1.5 §3.4`).
pub fn parse_json_body_strict(raw: &[u8]) -> Result<Value, ProblemDetails> {
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    if let Err(err) = scan_json_strict(raw) {
        return Err(match err {
            LexicalJsonError::UnsafeIntegerLiteral(tok) => ProblemDetails::from_code(
                "aifina.validation.unsafe_integer",
                format!("unquoted integer `{tok}` exceeds I-JSON ±(2^53 - 1)"),
            ),
            other => {
                ProblemDetails::from_code("aifina.validation.invalid_payload", other.to_string())
            }
        });
    }
    serde_json::from_slice(raw).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("malformed JSON payload: {e}"),
        )
    })
}

/// Returns `true` if `path` is exempt from the client Boundary-Free Payload Law.
#[must_use]
pub fn is_boundary_exempt_route(method: &str, path: &str) -> bool {
    BoundaryFreePayloadValidator::is_exempt_route(method, path)
}

/// Recursively checks JSON objects and arrays at arbitrary nesting depth for forbidden boundary
/// arguments (`org_id`, `orgId`, `tenant_id`, `tenantId`, `actor_id`, `actorId`, `company_id`,
/// `placement_epoch`, `policy_epoch`, etc.).
pub fn check_boundary_free_json(value: &Value, path_prefix: &str) -> Result<(), ProblemDetails> {
    BoundaryFreePayloadValidator::validate_json(value, path_prefix)
}

/// Checks URL query parameters for forbidden boundary arguments (`org_id`, `orgId`, etc.).
pub fn check_boundary_free_query(raw_query: Option<&str>) -> Result<(), ProblemDetails> {
    BoundaryFreePayloadValidator::validate_query(raw_query)
}

/// Generates a fresh request correlation ID (`cmd_...`).
#[must_use]
pub fn next_correlation_id() -> CommandReceiptId {
    CommandReceiptId::generate()
}

#[cfg(test)]
mod close_tests {
    use super::*;
    #[tokio::test]
    async fn quarantine_refusal_preserves_reason_and_repair_hint() {
        let p = aifina_ledger::domain::month_close::precheck::SubledgerDebt::Quarantine.refusal();
        let response = jcs_problem_response(&p);
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(response.headers()[CONTENT_TYPE], PROBLEM_JSON_CONTENT_TYPE);
        let b = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["code"], "aifina.ledger.period_closed");
        assert_eq!(v["reason"], "finbridge_quarantine_non_empty");
        assert!(v["hint"].as_str().unwrap().contains("reconcile"));
    }
}
